//! The wrapper with the launcher of a Pod itself, and a core that this test stands in for.

use std::fs;
use std::io::{BufRead as _, BufReader, IoSlice, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread::JoinHandle;
use std::time::Duration;

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{Cluster, Server};
use prost::Message as _;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use tokio::sync::oneshot;

use crate::pod::Pod;

const PATIENCE: Duration = Duration::from_secs(20);

struct Launcher {
    stop: oneshot::Sender<()>,
    served: JoinHandle<()>,
}

impl Launcher {
    fn start(pod: &Pod) -> Self {
        let (wrappers, body) = (pod.path("w"), pod.path("body"));
        let _ = fs::create_dir(&body);
        // What a launcher before this one left is not what this one listens at.
        let core = body.join("launcher.sock");
        let _ = fs::remove_file(&core);
        let (stop, stopped) = oneshot::channel();
        let served = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async {
                let (cluster, events) = Cluster::open(&wrappers).await.expect("a cluster");
                let server = Server::listen_cluster(&body).expect("listen");
                let stopped = async {
                    let _ = stopped.await;
                };
                server.serve_cluster(cluster, events, stopped).await;
            });
        });
        Self { stop, served }
    }

    fn end(self) {
        let _ = self.stop.send(());
        self.served.join().expect("the launcher");
    }
}

struct Core {
    stream: UnixStream,
    asked: u64,
}

impl Core {
    fn connect(pod: &Pod) -> Self {
        let socket = pod.path("body").join("launcher.sock");
        let until = std::time::Instant::now() + PATIENCE;
        let stream = loop {
            match UnixStream::connect(&socket) {
                Ok(stream) => break stream,
                Err(error) => assert!(std::time::Instant::now() < until, "{error}"),
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        stream.set_read_timeout(Some(PATIENCE)).expect("a socket");
        Self { stream, asked: 0 }
    }

    fn ask(&mut self, request: wire::core_to_launcher::Request, files: &[BorrowedFd<'_>]) {
        self.asked += 1;
        let message = wire::CoreToLauncher {
            id: self.asked,
            request: Some(request),
        };
        let body = message.encode_to_vec();
        let mut frame = u32::try_from(body.len())
            .expect("small")
            .to_be_bytes()
            .to_vec();
        frame.extend(body);
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !files.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(files)));
        }
        let sent = sendmsg(
            &self.stream,
            &[IoSlice::new(&frame)],
            &mut control,
            SendFlags::empty(),
        )
        .expect("send");
        self.stream
            .write_all(frame.get(sent..).unwrap_or_default())
            .expect("send");
    }

    fn came(&mut self) -> wire::launcher_to_core::Message {
        let mut length = [0; 4];
        self.stream.read_exact(&mut length).expect("a message");
        let mut frame = vec![0; u32::from_be_bytes(length) as usize];
        self.stream.read_exact(&mut frame).expect("a message");
        let message = wire::LauncherToCore::decode(frame.as_slice()).expect("a message");
        message.message.expect("a message")
    }

    fn runs(&mut self) -> Vec<String> {
        let list = wire::core_to_launcher::Request::List(Default::default());
        self.ask(list, &[]);
        let wire::launcher_to_core::Message::Listing(listing) = self.came() else {
            panic!("not a listing");
        };
        listing.plugins.into_iter().map(|p| p.instance).collect()
    }

    fn end(&mut self, instance: &str) -> core::process_end::How {
        let end = wire::EndPlugin {
            plugin: "hands".to_owned(),
            instance: instance.to_owned(),
            grace_ms: 0,
        };
        self.ask(wire::core_to_launcher::Request::EndPlugin(end), &[]);
        self.ended(instance)
    }

    fn ended(&mut self, instance: &str) -> core::process_end::How {
        let wire::launcher_to_core::Message::PluginEnded(ended) = self.came() else {
            panic!("not an end");
        };
        assert_eq!(ended.instance, instance);
        ended.end.and_then(|end| end.how).expect("how")
    }

    /// Starts the plugin that `order` says, and returns what it says.
    fn start(&mut self, order: wire::StartPlugin) -> BufReader<UnixStream> {
        let (ours, main) = UnixStream::pair().expect("sockets");
        let (_urgent_ours, urgent) = UnixStream::pair().expect("sockets");
        let request = wire::core_to_launcher::Request::StartPlugin(order);
        self.ask(request, &[main.as_fd(), urgent.as_fd()]);
        match self.came() {
            wire::launcher_to_core::Message::PluginStarted(_) => {}
            other => panic!("it did not start: {other:?}"),
        }
        ours.set_read_timeout(Some(PATIENCE)).expect("a socket");
        BufReader::new(ours)
    }
}

fn up(plugin: &mut BufReader<UnixStream>) {
    let mut line = String::new();
    plugin.read_line(&mut line).expect("a line of the plugin");
    assert_eq!(line, "up\n");
}

pub fn runs_a_plugin() {
    let mut pod = Pod::new();
    assert!(Path::new(&pod.path("w/hands")).is_dir());
    let launcher = Launcher::start(&pod);
    pod.start_container();
    let mut core = Core::connect(&pod);
    let order = pod.order(&["stay"]);
    up(&mut core.start(order));
    assert_eq!(core.runs(), ["start-1"]);

    // The next launcher takes up what runs.
    launcher.end();
    let launcher = Launcher::start(&pod);
    let mut core = Core::connect(&pod);
    let until = std::time::Instant::now() + PATIENCE;
    while core.runs() != ["start-1"] {
        assert!(std::time::Instant::now() < until, "it is not taken up");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(core.end("start-1"), core::process_end::How::Signal(9));

    // A plugin of a container that died is lost.
    let order = pod.order(&["stay"]);
    up(&mut core.start(order));
    pod.kill_container();
    assert_eq!(
        core.ended("start-2"),
        core::process_end::How::Lost(core::Lost {})
    );
    launcher.end();
}
