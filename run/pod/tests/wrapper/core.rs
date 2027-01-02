//! A core that a test stands in for, and what it orders.

use std::io::{BufRead as _, BufReader, IoSlice, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::thread::sleep;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_contract::start::v1alpha1::Start;
use prost::Message as _;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

/// How long anything here may take.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// A start of the plugin `hands` that runs a probe, with all that a box may have.
pub fn order(program: &str, instance: &str, probe: &[&str]) -> wire::StartPlugin {
    let mut arguments = vec!["probe".to_owned()];
    arguments.extend(probe.iter().map(|word| (*word).to_owned()));
    let folder = |target: &str, writable| core::Folder {
        source: String::new(),
        target: target.to_owned(),
        writable,
    };
    wire::StartPlugin {
        plugin: "hands".to_owned(),
        instance: instance.to_owned(),
        program: Some(core::Program {
            path: program.to_owned(),
            digest: Default::default(),
            arguments,
        }),
        start: Some(Start {
            name: "hands".to_owned(),
            ..Start::default()
        }),
        r#box: Some(core::Box {
            folders: vec![
                folder(crate::probe::READ, false),
                folder(crate::probe::WORK, true),
            ],
            sockets: vec![core::LocalSocket {
                name: "node".to_owned(),
                ..core::LocalSocket::default()
            }],
            hosts: vec!["example.com".to_owned()],
            ..core::Box::default()
        }),
        key: String::new(),
        command_box: None,
    }
}

pub struct Core {
    stream: UnixStream,
    asked: u64,
}

impl Core {
    pub fn connect(socket: &Path) -> Self {
        let until = Instant::now() + PATIENCE;
        let stream = loop {
            match UnixStream::connect(socket) {
                Ok(stream) => break stream,
                Err(error) => assert!(Instant::now() < until, "{error}"),
            }
            sleep(Duration::from_millis(10));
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

    pub fn runs(&mut self) -> Vec<String> {
        let list = wire::core_to_launcher::Request::List(Default::default());
        self.ask(list, &[]);
        let wire::launcher_to_core::Message::Listing(listing) = self.came() else {
            panic!("not a listing");
        };
        listing.plugins.into_iter().map(|p| p.instance).collect()
    }

    pub fn end(&mut self, plugin: &str, instance: &str, grace_ms: u32) -> core::process_end::How {
        let end = wire::EndPlugin {
            plugin: plugin.to_owned(),
            instance: instance.to_owned(),
            grace_ms,
        };
        self.ask(wire::core_to_launcher::Request::EndPlugin(end), &[]);
        self.ended(instance)
    }

    pub fn ended(&mut self, instance: &str) -> core::process_end::How {
        let wire::launcher_to_core::Message::PluginEnded(ended) = self.came() else {
            panic!("not an end");
        };
        assert_eq!(ended.instance, instance);
        ended.end.and_then(|end| end.how).expect("how")
    }

    /// Starts the plugin that `order` says. The error is why it does not run.
    pub fn try_start(&mut self, order: wire::StartPlugin) -> Result<Said, String> {
        let (ours, main) = UnixStream::pair().expect("sockets");
        let (_urgent_ours, urgent) = UnixStream::pair().expect("sockets");
        let request = wire::core_to_launcher::Request::StartPlugin(order);
        self.ask(request, &[main.as_fd(), urgent.as_fd()]);
        match self.came() {
            wire::launcher_to_core::Message::PluginStarted(_) => {}
            wire::launcher_to_core::Message::PluginNotStarted(not) => return Err(not.reason),
            other => panic!("not an answer to a start: {other:?}"),
        }
        ours.set_read_timeout(Some(PATIENCE)).expect("a socket");
        Ok(Said(BufReader::new(ours)))
    }
}

/// What the plugin has its main socket on.
pub struct Said(pub BufReader<UnixStream>);

impl Said {
    /// The next line that the plugin says.
    pub fn line(&mut self) -> String {
        let mut line = String::new();
        self.0.read_line(&mut line).expect("a line of the plugin");
        line.trim_end().to_owned()
    }

    /// All that it says until nobody of it holds its socket.
    pub fn rest(&mut self) -> Vec<String> {
        let mut all = String::new();
        self.0.read_to_string(&mut all).expect("the plugin ends");
        all.lines().map(str::to_owned).collect()
    }
}
