//! The wrapper with the launcher of a Pod itself, and a core that this test stands in for.

use std::fs;
use std::thread::{JoinHandle, sleep};
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_launcher::{Cluster, Server};
use tokio::sync::oneshot;

use crate::core::{Core, PATIENCE};
use crate::pod::Pod;

struct Launcher {
    stop: oneshot::Sender<()>,
    served: JoinHandle<()>,
}

impl Launcher {
    fn start(pod: &Pod) -> Self {
        let (wrappers, body) = (pod.path("w"), pod.path("body"));
        let _ = fs::create_dir(&body);
        // What a launcher before this one left is not what this one listens at.
        let _ = fs::remove_file(body.join("launcher.sock"));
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

fn core_of(pod: &Pod) -> Core {
    Core::connect(&pod.path("body").join("launcher.sock"))
}

pub fn runs_a_plugin() {
    let mut pod = Pod::new();
    let launcher = Launcher::start(&pod);
    pod.start_container();
    let mut core = core_of(&pod);
    let order = pod.order(&["stay"]);
    assert_eq!(core.try_start(order).expect("it starts").line(), "up");
    assert_eq!(core.runs(), ["start-1"]);

    // The next launcher takes up what runs.
    launcher.end();
    let launcher = Launcher::start(&pod);
    let mut core = core_of(&pod);
    let until = Instant::now() + PATIENCE;
    while core.runs() != ["start-1"] {
        assert!(Instant::now() < until, "it is not taken up");
        sleep(Duration::from_millis(20));
    }
    assert_eq!(
        core.end("hands", "start-1", 0),
        core::process_end::How::Signal(9)
    );

    // A plugin of a container that died is lost.
    let order = pod.order(&["stay"]);
    assert_eq!(core.try_start(order).expect("it starts").line(), "up");
    pod.kill_container();
    assert_eq!(
        core.ended("start-2"),
        core::process_end::How::Lost(core::Lost {})
    );
    launcher.end();
}
