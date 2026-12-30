//! The core run as a process, with the test as its launcher and as every plugin.

#![allow(dead_code, reason = "each test target uses a part of it")]

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use adam_contract::body::v1alpha1::{Brain, Connection, Event, Plugin, Spec, plugin};
use adam_contract::core::v1alpha1::{Box as Contents, Program, Secret};
use adam_contract::launcher::v1alpha1::{
    CoreToLauncher, EndPlugin, LauncherToCore, Listing, PluginEnded, RunningPlugin, StartPlugin,
    core_to_launcher, launcher_to_core,
};
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, CutOff, HaltToCore, HaltToPlugin, Hello, PluginToCore, Release, Role, Welcome,
    core_to_plugin, halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_core::host::{Events, Found};
use adam_core::journal::events::KeptEvents;
use adam_core::journal::{Journal, Options};
use adam_sdk::channel::{self, Receiver, Sender};
use adam_sdk::descriptors::{self, Reader};
use adam_sdk::session::CONTRACT;
use prost::Message;
use rustix::fs::{FlockOperation, flock};
use tempfile::TempDir;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;

/// No step of a test takes longer.
pub const WITHIN: Duration = Duration::from_secs(30);

pub fn spec() -> Spec {
    let program = |name: &str| {
        Some(Program {
            path: format!("/opt/{name}"),
            ..Program::default()
        })
    };
    Spec {
        name: "agent".to_owned(),
        internet_limited: true,
        plugins: vec![
            Plugin {
                name: "brain".to_owned(),
                program: program("brain"),
                role: Some(plugin::Role::Brain(Brain {
                    key: "model".to_owned(),
                    ..Brain::default()
                })),
                ..Plugin::default()
            },
            Plugin {
                name: "voice".to_owned(),
                program: program("voice"),
                may_halt: true,
                r#box: Some(Contents {
                    secrets: vec![Secret {
                        name: "token".to_owned(),
                        ..Secret::default()
                    }],
                    ..Contents::default()
                }),
                role: Some(plugin::Role::Connection(Connection::default())),
                ..Plugin::default()
            },
        ],
        ..Spec::default()
    }
}

/// A body folder with a spec, the launcher's socket and the core under test.
pub struct Body {
    pub folder: TempDir,
    listener: UnixListener,
    pub core: Option<Child>,
}

impl Drop for Body {
    fn drop(&mut self) {
        if let Some(core) = &mut self.core {
            let _ = core.kill();
            let _ = core.wait();
        }
    }
}

pub fn command(folder: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_adam-core"));
    command.arg("--dir").arg(folder).stdin(Stdio::null());
    command
}

impl Body {
    pub fn new(spec: &Spec) -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("core")).unwrap();
        let mut journal = Journal::open(&folder.path().join("core"), Options::default()).unwrap();
        journal.configure(&spec.encode_to_vec(), 0).unwrap();
        drop(journal);
        let listener = UnixListener::bind(folder.path().join("launcher.sock")).unwrap();
        Self {
            folder,
            listener,
            core: None,
        }
    }

    pub fn start(&mut self) {
        self.core = Some(command(self.folder.path()).spawn().unwrap());
    }

    /// Starts the core with a log that takes nothing, as on a full disk.
    pub fn start_with_a_full_log(&mut self) {
        let full = std::fs::File::options()
            .write(true)
            .open("/dev/full")
            .unwrap();
        self.core = Some(command(self.folder.path()).stderr(full).spawn().unwrap());
    }

    pub fn signal(&self, signal: nix::sys::signal::Signal) {
        let id = i32::try_from(self.core.as_ref().unwrap().id()).unwrap();
        nix::sys::signal::kill(nix::unistd::Pid::from_raw(id), signal).unwrap();
    }

    pub fn kill(&mut self) {
        let mut core = self.core.take().unwrap();
        core.kill().unwrap();
        core.wait().unwrap();
    }

    /// The kept events, and after which numbers they go on where some are missing.
    pub fn events(&self) -> (Vec<Event>, Vec<u64>) {
        let kept = KeptEvents::of(&self.folder.path().join("core"));
        let (mut events, mut gaps, mut last) = (Vec::new(), Vec::new(), 0);
        loop {
            match kept.after(last, 1000).unwrap() {
                Found::Kept(found) if found.is_empty() => return (events, gaps),
                Found::Kept(found) => {
                    events.extend(found);
                    last = events.last().unwrap().id;
                }
                Found::Expired { after } => {
                    gaps.push(after);
                    last = after;
                }
            }
        }
    }

    pub async fn exit(&mut self) -> ExitStatus {
        let started = Instant::now();
        loop {
            if let Some(status) = self.core.as_mut().unwrap().try_wait().unwrap() {
                return status;
            }
            assert!(started.elapsed() < WITHIN, "the core does not end");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    pub async fn launcher(&self) -> Launcher {
        let accepted = timeout(WITHIN, self.listener.accept()).await;
        Launcher {
            socket: accepted.unwrap().unwrap().0,
            reader: Reader::default(),
            running: Vec::new(),
            last: 0,
            outside: self.folder.path().join("outside"),
        }
    }
}

pub struct Launcher {
    pub socket: UnixStream,
    reader: Reader,
    /// What it says runs.
    pub running: Vec<RunningPlugin>,
    /// The id of the request that came last.
    pub last: u64,
    /// The lock of the units that act on the machine outside a box.
    outside: PathBuf,
}

impl Launcher {
    fn open_outside(&self) -> OwnedFd {
        let mut options = std::fs::File::options();
        options.create(true).truncate(false).write(true);
        options.open(&self.outside).unwrap().into()
    }

    /// The lock that comes with the answer that such a unit may be here.
    pub fn lock(&self) -> OwnedFd {
        let lock = self.open_outside();
        flock(&lock, FlockOperation::NonBlockingLockShared).unwrap();
        lock
    }

    /// Whether nobody has the lock, so that a brain with a key would start.
    pub fn is_free(&self) -> bool {
        flock(
            self.open_outside(),
            FlockOperation::NonBlockingLockExclusive,
        )
        .is_ok()
    }

    /// Waits until nobody has the lock.
    pub async fn freed(&self) {
        let started = Instant::now();
        while !self.is_free() {
            assert!(started.elapsed() < WITHIN, "the lock is not given up");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    pub async fn send(&mut self, message: launcher_to_core::Message) {
        self.answer(0, message).await;
    }

    /// The answer to the request that came last.
    pub async fn answer_last(&mut self, message: launcher_to_core::Message) {
        self.answer(self.last, message).await;
    }

    /// The answer to the request of this id.
    pub async fn answer(&mut self, id: u64, message: launcher_to_core::Message) {
        self.answer_with(id, message, &[]).await;
    }

    /// The same, with open files.
    pub async fn answer_with(
        &mut self,
        id: u64,
        message: launcher_to_core::Message,
        files: &[OwnedFd],
    ) {
        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
        let message = LauncherToCore {
            id,
            message: Some(message),
        };
        descriptors::send(&self.socket, &message, &files)
            .await
            .unwrap();
    }

    pub async fn any(&mut self) -> (core_to_launcher::Request, Vec<OwnedFd>) {
        let received = timeout(WITHIN, self.reader.receive::<CoreToLauncher>(&self.socket));
        let (message, files) = received.await.unwrap().unwrap().unwrap();
        self.last = message.id;
        (message.request.unwrap(), files)
    }

    /// The next request that is not a List. Each List is answered.
    pub async fn next(&mut self) -> (core_to_launcher::Request, Vec<OwnedFd>) {
        // Over all the Lists, which come for as long as the core runs.
        timeout(WITHIN, self.next_of_any()).await.unwrap()
    }

    async fn next_of_any(&mut self) -> (core_to_launcher::Request, Vec<OwnedFd>) {
        loop {
            match self.any().await {
                (core_to_launcher::Request::List(_), _) => {
                    let plugins = self.running.clone();
                    self.send(launcher_to_core::Message::Listing(Listing { plugins }))
                        .await;
                }
                other => return other,
            }
        }
    }

    pub async fn start(&mut self) -> Started {
        let (core_to_launcher::Request::StartPlugin(request), files) = self.next().await else {
            panic!("expected a start");
        };
        self.running.push(RunningPlugin {
            plugin: request.plugin.clone(),
            instance: request.instance.clone(),
        });
        let [main, halt] = <[OwnedFd; 2]>::try_from(files).unwrap();
        Started {
            request,
            main: main.into(),
            halt: halt.into(),
        }
    }

    /// The starts of both plugins of [`spec`], the brain first.
    pub async fn start_both(&mut self) -> [Started; 2] {
        let mut both = [self.start().await, self.start().await];
        both.sort_by(|a, b| a.request.plugin.cmp(&b.request.plugin));
        both
    }

    pub async fn end(&mut self) -> EndPlugin {
        let (core_to_launcher::Request::EndPlugin(request), _) = self.next().await else {
            panic!("expected an end");
        };
        request
    }

    pub async fn ended(&mut self, plugin: &str, instance: &str) {
        self.running.retain(|running| running.instance != instance);
        let end = PluginEnded {
            plugin: plugin.to_owned(),
            instance: instance.to_owned(),
            end: None,
        };
        self.send(launcher_to_core::Message::PluginEnded(end)).await;
    }
}

pub struct Started {
    pub request: StartPlugin,
    pub main: StdUnixStream,
    pub halt: StdUnixStream,
}

/// A plugin that does what the test says and nothing by itself.
pub struct Plug {
    pub name: String,
    pub instance: String,
    pub main: (Sender<PluginToCore>, Receiver<CoreToPlugin>),
    pub halt: (Sender<HaltToCore>, Receiver<HaltToPlugin>),
}

pub fn socket(stream: StdUnixStream) -> UnixStream {
    stream.set_nonblocking(true).unwrap();
    UnixStream::from_std(stream).unwrap()
}

impl Plug {
    pub fn new(started: Started) -> Self {
        Self {
            name: started.request.plugin.clone(),
            instance: started.request.instance,
            main: channel::channel(socket(started.main)),
            halt: channel::channel(socket(started.halt)),
        }
    }

    pub async fn say(&mut self, message: plugin_to_core::Message) {
        let message = PluginToCore {
            message: Some(message),
        };
        self.main.0.send(&message).await.unwrap();
    }

    pub async fn hear(&mut self) -> Option<core_to_plugin::Message> {
        let received = timeout(WITHIN, self.main.1.receive()).await.unwrap();
        received.unwrap().map(|message| message.message.unwrap())
    }

    pub async fn hello(&mut self) -> Welcome {
        let role = if self.name == "brain" {
            Role::Brain
        } else {
            Role::Connection
        };
        self.say(plugin_to_core::Message::Hello(hello(role))).await;
        let Some(core_to_plugin::Message::Welcome(welcome)) = self.hear().await else {
            panic!("expected a welcome");
        };
        welcome
    }

    pub async fn halted(&mut self) -> u64 {
        let received = timeout(WITHIN, self.halt.1.receive()).await.unwrap();
        let Some(halt_to_plugin::Message::Halt(halt)) = received.unwrap().unwrap().message else {
            panic!("expected a halt");
        };
        halt.epoch
    }

    pub async fn released(&mut self) -> Release {
        let received = timeout(WITHIN, self.halt.1.receive()).await.unwrap();
        let Some(halt_to_plugin::Message::Release(release)) = received.unwrap().unwrap().message
        else {
            panic!("expected a release");
        };
        release
    }

    pub async fn cut_off(&mut self) -> CutOff {
        let received = timeout(WITHIN, self.halt.1.receive()).await.unwrap();
        let Some(halt_to_plugin::Message::CutOff(cut)) = received.unwrap().unwrap().message else {
            panic!("expected a cut");
        };
        cut
    }

    pub async fn say_on_halt(&mut self, message: halt_to_core::Message) {
        let message = HaltToCore {
            message: Some(message),
        };
        self.halt.0.send(&message).await.unwrap();
    }
}

pub fn hello(role: Role) -> Hello {
    Hello {
        contract: CONTRACT.to_owned(),
        program: "test".to_owned(),
        role: role.into(),
        ..Hello::default()
    }
}
