//! The launcher of a Pod, with a core and wrappers that this test stands in for.

#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails by panicking"
)]

use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{Cluster, SOCKET_NAME, Server, TOKEN_NAME, frames};
use prost::Message as _;
use tokio::net::UnixStream;

/// How long anything here may take.
const PATIENCE: Duration = Duration::from_secs(20);

struct Pod {
    folder: tempfile::TempDir,
}

impl Pod {
    fn new(plugins: &[&str]) -> Self {
        let folder = tempfile::Builder::new()
            .prefix("cl")
            .tempdir()
            .expect("a folder");
        fs::create_dir(folder.path().join("body")).expect("a folder");
        fs::create_dir(folder.path().join("w")).expect("a folder");
        for plugin in plugins {
            fs::create_dir(folder.path().join("w").join(plugin)).expect("a folder");
        }
        Self { folder }
    }

    fn wrappers(&self) -> PathBuf {
        self.folder.path().join("w")
    }

    fn file(&self, plugin: &str, name: &str) -> PathBuf {
        self.wrappers().join(plugin).join(name)
    }

    /// Serves this Pod for as long as `test` takes.
    async fn serve<T>(&self, test: impl Future<Output = T>) -> T {
        let (cluster, events) = Cluster::open(&self.wrappers()).await.expect("a cluster");
        let server = Server::listen_cluster(&self.folder.path().join("body")).expect("listen");
        tokio::select! {
            _ = server.serve_cluster(cluster, events, std::future::pending()) => {
                panic!("it serves no more")
            }
            done = test => done,
        }
    }

    /// Serves, with a wrapper that says hello as soon as it can.
    async fn met<T>(&self, running: Option<&str>, test: impl AsyncFnOnce(Wrapper, Core) -> T) -> T {
        // The wrapper comes while the launcher waits for it.
        let wrapper = async {
            let token = self.file("hands", TOKEN_NAME);
            let socket = self.file("hands", SOCKET_NAME);
            until(|| token.exists() && socket.exists()).await;
            self.wrapper("hands", running).await
        };
        let wrapper = tokio::task::unconstrained(wrapper);
        let open = async {
            let (cluster, events) = Cluster::open(&self.wrappers()).await.expect("a cluster");
            let server = Server::listen_cluster(&self.folder.path().join("body")).expect("listen");
            (server, cluster, events)
        };
        let ((server, cluster, events), mut wrapper) = tokio::join!(open, wrapper);
        tokio::select! {
            _ = server.serve_cluster(cluster, events, std::future::pending()) => {
                panic!("it serves no more")
            }
            done = async {
                wrapper.welcomed().await;
                test(wrapper, self.core().await).await
            } => done,
        }
    }

    async fn core(&self) -> Core {
        let socket = self.folder.path().join("body/launcher.sock");
        Core(UnixStream::connect(socket).await.expect("the launcher"))
    }

    /// Connects as the wrapper of `plugin` does, with what is in `token`.
    async fn connect(
        &self,
        plugin: &str,
        name: &str,
        token: &str,
        running: Option<&str>,
    ) -> Wrapper {
        let socket = self.file(plugin, SOCKET_NAME);
        let stream = UnixStream::connect(socket).await.expect("the launcher");
        let mut wrapper = Wrapper(stream);
        let hello = wire::WrapperHello {
            plugin: name.to_owned(),
            running: running.map(|instance| wire::RunningPlugin {
                plugin: name.to_owned(),
                instance: instance.to_owned(),
            }),
            token: token.to_owned(),
        };
        wrapper
            .say(0, wire::wrapper_to_launcher::Message::Hello(hello))
            .await;
        wrapper
    }

    async fn wrapper(&self, plugin: &str, running: Option<&str>) -> Wrapper {
        let token = fs::read_to_string(self.file(plugin, TOKEN_NAME)).expect("the token");
        self.connect(plugin, plugin, &token, running).await
    }
}

async fn until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + PATIENCE;
    while !done() {
        assert!(Instant::now() < end, "it does not come");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn next(stream: &UnixStream) -> Option<(Vec<u8>, Vec<OwnedFd>)> {
    tokio::time::timeout(PATIENCE, frames::read(stream))
        .await
        .expect("in time")
        .unwrap_or_default()
}

async fn send(stream: &UnixStream, message: &impl prost::Message, files: &[OwnedFd]) {
    let mut frame = u32::try_from(message.encoded_len())
        .expect("small")
        .to_be_bytes()
        .to_vec();
    frame.extend(message.encode_to_vec());
    // A launcher that closed the connection takes nothing any more.
    let _ = frames::write(stream, &frame, files).await;
}

struct Wrapper(UnixStream);

impl Wrapper {
    async fn say(&mut self, id: u64, message: wire::wrapper_to_launcher::Message) {
        let message = wire::WrapperToLauncher {
            id,
            message: Some(message),
        };
        send(&self.0, &message, &[]).await;
    }

    async fn asked(&mut self) -> (wire::launcher_to_wrapper::Request, Vec<OwnedFd>) {
        let (frame, files) = next(&self.0).await.expect("the launcher is there");
        let message = wire::LauncherToWrapper::decode(frame.as_slice()).expect("a message");
        (message.request.expect("a request"), files)
    }

    async fn welcomed(&mut self) {
        let (request, _) = self.asked().await;
        assert!(matches!(
            request,
            wire::launcher_to_wrapper::Request::Welcome(_)
        ));
    }

    /// Takes a start, and returns its name.
    async fn takes_start(&mut self) -> String {
        let (request, files) = self.asked().await;
        let wire::launcher_to_wrapper::Request::StartPlugin(start) = request else {
            panic!("not a start: {request:?}");
        };
        assert_eq!(files.len(), 2);
        start.instance
    }

    async fn takes_end(&mut self) -> String {
        let (request, _) = self.asked().await;
        let wire::launcher_to_wrapper::Request::EndPlugin(end) = request else {
            panic!("not an end: {request:?}");
        };
        end.instance
    }

    async fn started(&mut self, instance: &str) {
        let started = wire::PluginStarted {
            plugin: "hands".to_owned(),
            instance: instance.to_owned(),
        };
        self.say(
            1,
            wire::wrapper_to_launcher::Message::PluginStarted(started),
        )
        .await;
    }

    async fn ended(&mut self, instance: &str, status: i32) {
        let ended = ended(instance, core::process_end::How::ExitStatus(status));
        self.say(0, wire::wrapper_to_launcher::Message::PluginEnded(ended))
            .await;
    }

    /// Whether the launcher closed the connection.
    async fn closed(&mut self) -> bool {
        next(&self.0).await.is_none()
    }
}

fn ended(instance: &str, how: core::process_end::How) -> wire::PluginEnded {
    wire::PluginEnded {
        plugin: "hands".to_owned(),
        instance: instance.to_owned(),
        end: Some(core::ProcessEnd { how: Some(how) }),
    }
}

fn lost(instance: &str) -> wire::PluginEnded {
    ended(instance, core::process_end::How::Lost(core::Lost {}))
}

struct Core(UnixStream);

impl Core {
    async fn ask(&mut self, id: u64, request: wire::core_to_launcher::Request, files: &[OwnedFd]) {
        let message = wire::CoreToLauncher {
            id,
            request: Some(request),
        };
        send(&self.0, &message, files).await;
    }

    async fn start(&mut self, id: u64, instance: &str) {
        let (main, _) = std::os::unix::net::UnixStream::pair().expect("sockets");
        let (urgent, _) = std::os::unix::net::UnixStream::pair().expect("sockets");
        let start = wire::StartPlugin {
            plugin: "hands".to_owned(),
            instance: instance.to_owned(),
            ..wire::StartPlugin::default()
        };
        let request = wire::core_to_launcher::Request::StartPlugin(start);
        self.ask(id, request, &[main.into(), urgent.into()]).await;
    }

    async fn end(&mut self, id: u64, instance: &str) {
        let end = wire::EndPlugin {
            plugin: "hands".to_owned(),
            instance: instance.to_owned(),
            grace_ms: 10,
        };
        self.ask(id, wire::core_to_launcher::Request::EndPlugin(end), &[])
            .await;
    }

    async fn came(&mut self) -> (u64, wire::launcher_to_core::Message) {
        let (frame, _) = next(&self.0).await.expect("the launcher is there");
        let message = wire::LauncherToCore::decode(frame.as_slice()).expect("a message");
        (message.id, message.message.expect("a message"))
    }

    async fn runs(&mut self) -> Vec<String> {
        let list = wire::core_to_launcher::Request::List(Default::default());
        self.ask(90, list, &[]).await;
        let (90, wire::launcher_to_core::Message::Listing(listing)) = self.came().await else {
            panic!("not a listing");
        };
        listing.plugins.into_iter().map(|p| p.instance).collect()
    }

    async fn not_started(&mut self, id: u64) -> String {
        match self.came().await {
            (came, wire::launcher_to_core::Message::PluginNotStarted(not)) if came == id => {
                not.reason
            }
            other => panic!("not a refusal: {other:?}"),
        }
    }

    async fn ended(&mut self, id: u64) -> wire::PluginEnded {
        match self.came().await {
            (came, wire::launcher_to_core::Message::PluginEnded(ended)) if came == id => ended,
            other => panic!("not an end: {other:?}"),
        }
    }
}

fn run(test: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(test);
}

#[test]
fn a_folder_that_is_no_plugins_is_refused() {
    run(async {
        for names in [&[][..], &["core"], &["hands", "No"]] {
            let pod = Pod::new(names);
            assert!(Cluster::open(&pod.wrappers()).await.is_err(), "{names:?}");
        }
        let pod = Pod::new(&[]);
        fs::write(pod.wrappers().join("hands"), "").expect("a file");
        assert!(Cluster::open(&pod.wrappers()).await.is_err());
    });
}

#[test]
fn only_who_says_the_token_is_the_wrapper() {
    run(async {
        let pod = Pod::new(&["hands"]);
        fs::write(pod.file("hands", TOKEN_NAME), "of the launcher before").expect("a file");
        pod.serve(async {
            let mode = |name| {
                let found = fs::metadata(pod.file("hands", name)).expect("there");
                found.permissions().mode() & 0o777
            };
            assert_eq!((mode(TOKEN_NAME), mode(SOCKET_NAME)), (0o640, 0o660));
            let token = fs::read_to_string(pod.file("hands", TOKEN_NAME)).expect("the token");
            assert_eq!(token.len(), 64);
            for (name, token) in [("hands", "another"), ("hands", ""), ("eyes", &*token)] {
                let mut stranger = pod.connect("hands", name, token, None).await;
                assert!(stranger.closed().await, "{name} {token}");
            }
            // However many say nothing, the wrapper's own connection is read.
            let mut silent = Vec::new();
            for _ in 0..300 {
                let socket = pod.file("hands", SOCKET_NAME);
                silent.push(UnixStream::connect(socket).await.expect("connect"));
            }
            pod.wrapper("hands", None).await.welcomed().await;
        })
        .await;
    });
}

#[test]
fn a_plugin_is_started_and_ended_through_its_wrapper() {
    use wire::launcher_to_core::Message;
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.met(None, async |mut wrapper, mut core| {
            core.start(1, "a").await;
            assert_eq!(wrapper.takes_start().await, "a");
            assert_eq!(core.runs().await, Vec::<String>::new());
            wrapper.started("a").await;
            assert!(matches!(core.came().await, (1, Message::PluginStarted(_))));
            assert_eq!(core.runs().await, ["a"]);
            core.start(2, "b").await;
            assert!(core.not_started(2).await.contains("still runs"));
            core.end(3, "a").await;
            assert_eq!(wrapper.takes_end().await, "a");
            wrapper.ended("a", 4).await;
            let told = ended("a", core::process_end::How::ExitStatus(4));
            assert_eq!(core.ended(3).await, told);
            core.end(5, "a").await;
            assert_eq!(core.ended(5).await, told);
            core.end(6, "z").await;
            assert_eq!(core.ended(6).await, lost("z"));

            // One that ends by itself is an event.
            core.start(7, "c").await;
            wrapper.takes_start().await;
            wrapper.started("c").await;
            core.came().await;
            wrapper.ended("c", 0).await;
            assert_eq!(core.ended(0).await.instance, "c");
        })
        .await;
    });
}

#[test]
fn a_cluster_has_no_boxes_and_no_unit_on_its_node() {
    use wire::core_to_launcher::Request;
    use wire::launcher_to_core::Message;
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.met(None, async |_wrapper, mut core| {
            for (reach, allowed) in [(0, false), (1, true), (2, true), (3, false), (9, false)] {
                let check = wire::CheckUnit {
                    unit: "u".to_owned(),
                    reach,
                };
                core.ask(1, Request::CheckUnit(check), &[]).await;
                let (1, Message::UnitChecked(checked)) = core.came().await else {
                    panic!("no answer");
                };
                assert_eq!(checked.allowed, allowed, "{reach}");
            }
            let start = wire::StartPlugin {
                plugin: "hands".to_owned(),
                instance: "a".to_owned(),
                command_box: Some(core::Box::default()),
                ..wire::StartPlugin::default()
            };
            core.ask(2, Request::StartPlugin(start), &[]).await;
            assert!(core.not_started(2).await.contains("no boxes of commands"));
            let start = wire::StartPlugin {
                plugin: "eyes".to_owned(),
                instance: "a".to_owned(),
                ..wire::StartPlugin::default()
            };
            core.ask(3, Request::StartPlugin(start), &[]).await;
            assert!(core.not_started(3).await.contains("no container"));
        })
        .await;
    });
}

#[test]
fn a_new_launcher_takes_up_what_runs() {
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.met(Some("before"), async |mut wrapper, mut core| {
            assert_eq!(core.runs().await, ["before"]);
            drop(wrapper);
            // The container was started anew, and all of the one before went with it.
            wrapper = pod.wrapper("hands", None).await;
            wrapper.welcomed().await;
            assert_eq!(core.ended(0).await, lost("before"));
            assert_eq!(core.runs().await, Vec::<String>::new());
        })
        .await;
    });
}

#[test]
fn a_start_whose_wrapper_goes_away_is_ended_when_it_comes_back() {
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.met(None, async |mut wrapper, mut core| {
            core.start(1, "a").await;
            wrapper.takes_start().await;
            drop(wrapper);
            assert!(core.not_started(1).await.contains("went away"));
            let mut wrapper = pod.wrapper("hands", Some("a")).await;
            wrapper.welcomed().await;
            assert_eq!(wrapper.takes_end().await, "a");
            assert_eq!(core.runs().await, Vec::<String>::new());
        })
        .await;
    });
}

#[test]
fn a_start_waits_for_a_wrapper_that_is_not_there_a_while() {
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.serve(async {
            let mut core = pod.core().await;
            core.start(1, "a").await;
            assert!(core.not_started(1).await.contains("is not there"));
            core.start(2, "b").await;
            let mut wrapper = pod.wrapper("hands", None).await;
            wrapper.welcomed().await;
            assert_eq!(wrapper.takes_start().await, "b");
        })
        .await;
    });
}

#[test]
fn a_plugin_whose_wrapper_stays_away_is_lost() {
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.met(Some("a"), async |wrapper, mut core| {
            assert_eq!(core.runs().await, ["a"]);
            let left = Instant::now();
            drop(wrapper);
            assert_eq!(core.ended(0).await, lost("a"));
            assert!(left.elapsed() >= Duration::from_secs(9));
            let mut wrapper = pod.wrapper("hands", Some("a")).await;
            wrapper.welcomed().await;
            assert_eq!(wrapper.takes_end().await, "a");
        })
        .await;
    });
}

#[test]
fn the_token_of_an_earlier_start_is_answered_by_nobody() {
    run(async {
        let pod = Pod::new(&["hands"]);
        let read = || fs::read_to_string(pod.file("hands", TOKEN_NAME)).expect("the token");
        let first = pod
            .serve(async {
                pod.wrapper("hands", None).await.welcomed().await;
                read()
            })
            .await;
        pod.serve(async {
            let mut stranger = pod.connect("hands", "hands", &first, None).await;
            assert!(stranger.closed().await);
            assert_ne!(read(), first);
            pod.wrapper("hands", None).await.welcomed().await;
        })
        .await;
    });
}

#[test]
fn a_connection_that_did_not_say_the_token_may_send_little() {
    run(async {
        let pod = Pod::new(&["hands"]);
        pod.serve(async {
            let stranger = UnixStream::connect(pod.file("hands", SOCKET_NAME))
                .await
                .expect("connect");
            // The length alone, of a message that is longer than a greeting may be.
            let length = (4_u32 << 10) + 1;
            frames::write(&stranger, &length.to_be_bytes(), &[])
                .await
                .expect("sent");
            // Long before the time to say the token is over.
            let closed = tokio::time::timeout(Duration::from_secs(5), next(&stranger)).await;
            assert!(closed.expect("closed at once").is_none());
        })
        .await;
    });
}
