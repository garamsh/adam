//! A fake launcher. It starts plugins with the descriptors, the environment and the rules of
//! `docs/architecture/plugins.md`, and opens boxes for commands.
//!
//! **It closes no box.** A plugin and a command see the whole machine, so a folder is at its `source`
//! and not at its `target`: a spec for it names the same path twice. It starts no sluice. The
//! endpoint `gateway` is a small proxy for the hosts that the spec names, and does not open TLS, so a
//! placeholder is replaced only in a request that is sent to it in absolute form, and that goes on
//! without TLS.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Seek, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::core::v1alpha1::{
    Box as Contents, Identity, Lost, ProcessEnd, process_end::How,
};
use adam_contract::launcher::v1alpha1::{
    BoxExists, BoxForgotten, BoxListing, BoxName, BoxNotOpened, BoxOpened, BoxState, BoxesErased,
    CoreToLauncher, LauncherToCore, LauncherToSandbox, Listing, NotStartedCause, OpenBox,
    PluginEnded, PluginNotStarted, PluginStarted, RunningPlugin, SandboxToLauncher, StartPlugin,
    Unit, UnitChecked, UnitFolder, box_state::State, core_to_launcher, launcher_to_core,
    launcher_to_sandbox, sandbox_to_launcher,
};
use adam_contract::plugin::v1alpha1::{Endpoint, Reach, start_info::Role};
use adam_sdk::channel::{self, ChannelError};
use adam_sdk::descriptors::{self, Reader};
use adam_sdk::start::{HALT, INFO, KEY, MAIN};
use command_fds::{CommandFdExt, FdMapping};
use prost::Message;
use rustix::process::{Pid, Resource, Rlimit, Signal, getrlimit, kill_process_group, setrlimit};
use sha2::{Digest, Sha256};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;

use crate::boxes::{Boxes, Order, now_ms, process_end, process_identity, random_text, write_whole};
use crate::children::{Secret, give_nothing_else};
use crate::fake::{FakeError, Faults};
use crate::{gateway, outside};

const LOOK: Duration = Duration::from_millis(20);
const MAX_SCRIPT_ENVIRONMENT: usize = 512 * 1024;

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "allows-every-unit",
    "erases-nothing",
    "leaks-descriptors",
    "leaves-children",
    "lends-no-lock",
    "lets-cores-dump",
    "only-looks",
    "opens-body",
    "opens-twice",
    "opens-what-was-erased",
    "passes-environment",
    "starts-any",
];

/// A message, and the lock that goes with it.
type Answer = (LauncherToCore, Option<OwnedFd>);
type ToCore = mpsc::UnboundedSender<Answer>;

struct Plugin {
    instance: String,
    number: u32,
    holds_key: bool,
    /// The request to end it.
    asked: Option<u64>,
}

#[derive(Default)]
struct Known {
    plugins: BTreeMap<String, Plugin>,
    ended: HashMap<String, ProcessEnd>,
    core: Option<ToCore>,
}

/// The launcher of one body.
pub struct Launcher {
    folder: PathBuf,
    keys: HashMap<String, Secret>,
    boxes: Boxes,
    faults: Faults,
    known: Mutex<Known>,
}

/// Runs the launcher of the body in `folder` until the process ends.
pub async fn run(
    folder: &Path,
    keys: HashMap<String, Secret>,
    faults: Faults,
) -> Result<(), FakeError> {
    let folder = folder.canonicalize()?;
    for part in ["launcher/plugins", "logs", "agent"] {
        fs::create_dir_all(folder.join(part))?;
    }
    let most = if faults.has("lets-cores-dump") {
        getrlimit(Resource::Core).maximum
    } else {
        Some(0)
    };
    let limit = Rlimit {
        current: most,
        maximum: most,
    };
    setrlimit(Resource::Core, limit).map_err(io::Error::from)?;
    let listener = listen(&folder.join("launcher.sock"))?;
    let launcher = Arc::new(Launcher {
        boxes: Boxes::new(folder.join("launcher/commands"))?,
        folder,
        keys,
        faults,
        known: Mutex::default(),
    });
    launcher.find_plugins()?;
    loop {
        let (socket, _) = listener.accept().await?;
        let served = launcher.serve_core(socket).await;
        let mut known = launcher.known();
        known.core = None;
        drop(known);
        if let Err(error) = served {
            eprintln!("fake launcher: the core's connection: {error}");
        }
    }
}

/// Listens on a path, also when a socket of one before is still there.
pub fn listen(path: &Path) -> io::Result<UnixListener> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    UnixListener::bind(path)
}

fn lost() -> ProcessEnd {
    ProcessEnd {
        how: Some(How::Lost(Lost {})),
    }
}

fn group(number: u32) -> Option<Pid> {
    i32::try_from(number).ok().and_then(Pid::from_raw)
}

fn signal_group(number: u32, signal: Signal) {
    if let Some(group) = group(number) {
        // It fails when no process of the group is left.
        let _ = kill_process_group(group, signal);
    }
}

/// A file with no name that holds these bytes.
pub fn unnamed(bytes: &[u8]) -> io::Result<OwnedFd> {
    let file = rustix::fs::memfd_create("adam", rustix::fs::MemfdFlags::CLOEXEC)?;
    let mut file = File::from(file);
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}

impl Launcher {
    fn known(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn record(&self, plugin: &str) -> PathBuf {
        self.folder.join("launcher/plugins").join(plugin)
    }

    /// The plugins that a launcher before this one started.
    fn find_plugins(self: &Arc<Self>) -> io::Result<()> {
        for entry in fs::read_dir(self.folder.join("launcher/plugins"))? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let text = fs::read_to_string(entry.path())?;
            let mut lines = text.lines();
            let mut next = || lines.next().unwrap_or_default().to_owned();
            let (instance, identity, holds_key) = (next(), next(), next() == "key");
            let number: u32 = identity
                .split(' ')
                .next()
                .and_then(|number| number.parse().ok())
                .unwrap_or(0);
            if process_identity(number).as_ref() != Some(&identity) {
                fs::remove_file(entry.path())?;
                self.known().ended.insert(instance, lost());
                continue;
            }
            self.known().plugins.insert(
                name.clone(),
                Plugin {
                    instance: instance.clone(),
                    number,
                    holds_key,
                    asked: None,
                },
            );
            // It is no child of this process, so nobody can tell how it ends.
            let launcher = Arc::clone(self);
            tokio::spawn(async move {
                while process_identity(number).as_ref() == Some(&identity) {
                    tokio::time::sleep(LOOK).await;
                }
                launcher.plugin_ended(&name, &instance, number, lost());
            });
        }
        Ok(())
    }

    async fn serve_core(self: &Arc<Self>, socket: UnixStream) -> Result<(), ChannelError> {
        let (sender, mut queue) = mpsc::unbounded_channel();
        self.known().core = Some(sender.clone());
        let mut reader = Reader::default();
        loop {
            tokio::select! {
                answer = queue.recv() => {
                    let Some((message, lock)) = answer else { return Ok(()) };
                    let lock = lock.as_ref().map(AsFd::as_fd);
                    descriptors::send(&socket, &message, lock.as_slice()).await?;
                }
                request = reader.receive::<CoreToLauncher>(&socket) => {
                    let Some((request, files)) = request? else { return Ok(()) };
                    if let Some(message) = self.on_request(request, files) {
                        let _ = sender.send(message);
                    }
                }
            }
        }
    }

    fn on_request(
        self: &Arc<Self>,
        request: CoreToLauncher,
        files: Vec<OwnedFd>,
    ) -> Option<Answer> {
        use core_to_launcher::Request;
        use launcher_to_core::Message as M;
        let id = request.id;
        let mut lock = None;
        let message = match request.request? {
            Request::StartPlugin(start) => {
                let (plugin, instance) = (start.plugin.clone(), start.instance.clone());
                match self.start(start, files) {
                    Ok(()) => M::PluginStarted(PluginStarted { plugin, instance }),
                    Err(reason) => M::PluginNotStarted(PluginNotStarted {
                        plugin,
                        instance,
                        reason,
                    }),
                }
            }
            Request::EndPlugin(end) => {
                let mut known = self.known();
                if let Some(plugin) = known.plugins.get_mut(&end.plugin)
                    && plugin.instance == end.instance
                {
                    plugin.asked = Some(id);
                    self.end_group(plugin.number, end.grace_ms);
                    return None;
                }
                let how = known.ended.get(&end.instance).cloned();
                M::PluginEnded(PluginEnded {
                    plugin: end.plugin,
                    instance: end.instance,
                    end: Some(how.unwrap_or_else(lost)),
                })
            }
            Request::List(_) => M::Listing(Listing {
                plugins: self
                    .known()
                    .plugins
                    .iter()
                    .map(|(name, plugin)| RunningPlugin {
                        plugin: name.clone(),
                        instance: plugin.instance.clone(),
                    })
                    .collect(),
            }),
            Request::CheckUnit(check) => {
                let acts_here = check.reach() == Reach::ThisMachine;
                let holds_key = self.known().plugins.values().any(|plugin| plugin.holds_key);
                let reason = if self.faults.has("allows-every-unit") {
                    ""
                } else if check.reach() == Reach::Unspecified {
                    "nobody says where it acts"
                } else if acts_here && holds_key {
                    "it acts on this machine outside a box, and a brain here holds a key"
                } else {
                    ""
                };
                let mut reason = reason.to_owned();
                if acts_here && reason.is_empty() {
                    match self.lend() {
                        Ok(lent) => lock = Some(lent),
                        Err(error) => reason = format!("its lock: {error}"),
                    }
                }
                M::UnitChecked(UnitChecked {
                    allowed: reason.is_empty(),
                    reason,
                })
            }
        };
        let message = LauncherToCore {
            id,
            message: Some(message),
        };
        Some((message, lock))
    }

    fn outside(&self) -> PathBuf {
        self.folder.join("launcher/outside")
    }

    fn lend(&self) -> io::Result<OwnedFd> {
        if self.faults.has("lends-no-lock") {
            return outside::open(&self.outside());
        }
        outside::lend(&self.outside())
    }

    fn end_group(self: &Arc<Self>, number: u32, grace_ms: u32) {
        if self.faults.has("leaves-children") {
            if let Some(pid) = group(number) {
                let _ = rustix::process::kill_process(pid, Signal::KILL);
            }
            return;
        }
        if grace_ms == 0 {
            signal_group(number, Signal::KILL);
            return;
        }
        signal_group(number, Signal::TERM);
        let launcher = Arc::clone(self);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(grace_ms.into())).await;
            let runs = launcher
                .known()
                .plugins
                .values()
                .any(|plugin| plugin.number == number);
            if runs {
                signal_group(number, Signal::KILL);
            }
        });
    }

    fn plugin_ended(&self, name: &str, instance: &str, number: u32, end: ProcessEnd) {
        if !self.faults.has("leaves-children") {
            signal_group(number, Signal::KILL);
        }
        let mut known = self.known();
        let asked = known.plugins.remove(name).and_then(|plugin| plugin.asked);
        known.ended.insert(instance.to_owned(), end);
        let _ = fs::remove_file(self.record(name));
        let _ = fs::remove_file(self.gateway_path(name));
        let _ = fs::remove_file(self.boxes_path(name));
        if let Some(core) = &known.core {
            let ended = LauncherToCore {
                id: asked.unwrap_or(0),
                message: Some(launcher_to_core::Message::PluginEnded(PluginEnded {
                    plugin: name.to_owned(),
                    instance: instance.to_owned(),
                    end: Some(end),
                })),
            };
            let _ = core.send((ended, None));
        }
    }

    fn gateway_path(&self, plugin: &str) -> PathBuf {
        self.folder.join(format!("launcher/{plugin}.gateway"))
    }

    fn boxes_path(&self, plugin: &str) -> PathBuf {
        self.folder.join(format!("launcher/{plugin}.boxes"))
    }

    /// A place of the machine that a box may hold: not the folder of all bodies, in it or above it.
    fn allowed(&self, source: &str) -> Result<PathBuf, String> {
        if source.is_empty() {
            return Ok(self.folder.join("agent"));
        }
        let path = Path::new(source)
            .canonicalize()
            .map_err(|error| format!("{source}: {error}"))?;
        let all = self.folder.parent().unwrap_or(&self.folder);
        if (path.starts_with(all) || all.starts_with(&path)) && !self.faults.has("opens-body") {
            return Err(format!("{source} holds the body's folder or is in it"));
        }
        Ok(path)
    }

    fn start(self: &Arc<Self>, start: StartPlugin, files: Vec<OwnedFd>) -> Result<(), String> {
        let [main, halt] = <[OwnedFd; 2]>::try_from(files)
            .map_err(|files| format!("{} open files came in place of two", files.len()))?;
        if self.known().plugins.contains_key(&start.plugin) {
            return Err("a plugin of this name runs".to_owned());
        }
        let program = start.program.ok_or("no program is named")?;
        let bytes = fs::read(&program.path).map_err(|e| format!("{}: {e}", program.path))?;
        if program.digest != Sha256::digest(&bytes).as_slice() && !self.faults.has("starts-any") {
            return Err(format!("{} has another digest", program.path));
        }
        let contents = start.r#box.unwrap_or_default();
        let commands = start.command_box;
        for part in std::iter::once(&contents).chain(&commands) {
            for folder in &part.folders {
                self.allowed(&folder.source)?;
            }
            for socket in &part.sockets {
                self.allowed(&socket.source)?;
            }
        }
        let key = if start.key.is_empty() {
            None
        } else {
            let free = outside::is_free(&self.outside()).map_err(|error| error.to_string())?;
            if !free && !self.faults.has("allows-every-unit") {
                return Err("a unit acts on this machine outside a box".to_owned());
            }
            Some(
                self.keys
                    .get(&start.key)
                    .ok_or_else(|| format!("the launcher was given no key `{}`", start.key))?,
            )
        };

        let mut info = start.info.unwrap_or_default();
        let is_brain = matches!(info.role, Some(Role::Brain(_)));
        info.endpoints
            .extend(contents.sockets.iter().map(|socket| Endpoint {
                name: socket.name.clone(),
                path: socket.source.clone(),
            }));
        let problem = |error: io::Error| error.to_string();
        if !contents.hosts.is_empty() {
            let path = self.gateway_path(&start.plugin);
            let listener = listen(&path).map_err(problem)?;
            tokio::spawn(gateway::serve(listener, self.rules(&contents)));
            info.endpoints.push(endpoint("gateway", &path));
        }
        if let Some(commands) = commands.filter(|_| !is_brain) {
            let path = self.boxes_path(&start.plugin);
            let listener = listen(&path).map_err(problem)?;
            tokio::spawn(Arc::clone(self).serve_boxes(listener, commands));
            info.endpoints.push(endpoint("boxes", &path));
        }

        // Without a key it is empty, and never missing: a program cannot tell a number that was not
        // given from a file of its own runtime.
        let key_file = unnamed(key.map_or("", Secret::expose).as_bytes()).map_err(problem)?;
        let open = [
            (main, MAIN),
            (halt, HALT),
            (unnamed(&info.encode_to_vec()).map_err(problem)?, INFO),
            (key_file, KEY),
        ];
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.folder.join(format!("logs/{}.log", start.plugin)))
            .map_err(problem)?;
        let mut command = Command::new(&program.path);
        command.args(&program.arguments);
        if !self.faults.has("passes-environment") {
            command.env_clear();
        }
        if !self.faults.has("leaks-descriptors") {
            give_nothing_else(&mut command);
        }
        let authority = self.folder.join(gateway::AUTHORITY);
        if !contents.hosts.is_empty() && authority.is_file() {
            // The standard way to name the authorities that a program trusts.
            command.env("SSL_CERT_FILE", authority);
        }
        command
            .envs([
                ("PATH", "/usr/local/bin:/usr/bin:/bin"),
                ("HOME", "/tmp"),
                ("USER", "agent"),
                ("LOGNAME", "agent"),
                ("LANG", "C.UTF-8"),
                ("TMPDIR", "/tmp"),
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone().map_err(problem)?)
            .stderr(log)
            .process_group(0)
            .fd_mappings(
                open.into_iter()
                    .map(|(parent_fd, child_fd)| FdMapping {
                        parent_fd,
                        child_fd,
                    })
                    .collect(),
            )
            .map_err(|error| error.to_string())?;
        let mut child = command.spawn().map_err(problem)?;
        let number = child.id();
        let identity = process_identity(number).unwrap_or_default();
        let holds_key = if key.is_some() { "key" } else { "" };
        write_whole(
            &self.record(&start.plugin),
            format!("{}\n{identity}\n{holds_key}\n", start.instance).as_bytes(),
        )
        .map_err(problem)?;
        self.known().plugins.insert(
            start.plugin.clone(),
            Plugin {
                instance: start.instance.clone(),
                number,
                holds_key: key.is_some(),
                asked: None,
            },
        );
        let launcher = Arc::clone(self);
        std::thread::spawn(move || {
            let end = child.wait().map_or_else(|_| lost(), process_end);
            launcher.plugin_ended(&start.plugin, &start.instance, number, end);
        });
        Ok(())
    }

    fn rules(&self, contents: &Contents) -> gateway::Rules {
        gateway::Rules {
            hosts: contents.hosts.clone(),
            secrets: contents
                .secrets
                .iter()
                .filter_map(|secret| {
                    Some(gateway::Bound {
                        hosts: secret.hosts.clone(),
                        placeholder: secret.placeholder.clone(),
                        value: self.keys.get(&secret.name)?.clone(),
                    })
                })
                .collect(),
        }
    }

    /// Serves the endpoint `boxes` of one plugin until that plugin has ended.
    async fn serve_boxes(self: Arc<Self>, listener: UnixListener, contents: Contents) {
        let contents = Arc::new(contents);
        while let Ok((socket, _)) = listener.accept().await {
            let launcher = Arc::clone(&self);
            let contents = Arc::clone(&contents);
            tokio::spawn(async move {
                if let Err(error) = launcher.serve_sandbox(socket, &contents).await {
                    eprintln!("fake launcher: the sandbox's connection: {error}");
                }
            });
        }
    }

    async fn serve_sandbox(
        &self,
        socket: UnixStream,
        contents: &Contents,
    ) -> Result<(), ChannelError> {
        let (mut sender, mut receiver) =
            channel::channel::<LauncherToSandbox, SandboxToLauncher>(socket);
        // What was last told of each box, so that a start and an end are told once.
        let mut told: BTreeMap<(String, u32), bool> = BTreeMap::new();
        for state in self.boxes.list()? {
            if matches!(state.state, Some(State::Running(_) | State::Waiting(_)))
                && let Some(name) = state.name
            {
                told.insert((name.repeat_key, name.sending), false);
            }
        }
        let mut tick = tokio::time::interval(LOOK);
        loop {
            tokio::select! {
                request = receiver.receive() => {
                    let Some(request) = request? else { return Ok(()) };
                    let id = request.id;
                    let Some(request) = request.request else { continue };
                    let message = self.on_sandbox(request, contents, &mut told)?;
                    sender.send(&LauncherToSandbox { id, message: Some(message) }).await?;
                }
                _ = tick.tick() => {
                    for (key, runs) in std::mem::take(&mut told) {
                        let name = BoxName { repeat_key: key.0.clone(), sending: key.1 };
                        let Some(state) = self.boxes.peek(&name)? else { continue };
                        let over = match state.state {
                            Some(State::Waiting(_)) => { told.insert(key, false); continue }
                            Some(State::Running(_)) => { told.insert(key, true); runs }
                            _ => false,
                        };
                        if !over {
                            let message = launcher_to_sandbox::Message::BoxState(state);
                            sender.send(&LauncherToSandbox { id: 0, message: Some(message) }).await?;
                        }
                    }
                }
            }
        }
    }

    fn on_sandbox(
        &self,
        request: sandbox_to_launcher::Request,
        contents: &Contents,
        told: &mut BTreeMap<(String, u32), bool>,
    ) -> io::Result<launcher_to_sandbox::Message> {
        use launcher_to_sandbox::Message as M;
        use sandbox_to_launcher::Request;
        Ok(match request {
            Request::GetUnit(_) => M::Unit(self.unit(contents)?),
            Request::OpenBox(open) => self.open_box(open, contents, told)?,
            Request::LookAtBox(look) => {
                let name = look.name.unwrap_or_default();
                M::BoxState(self.look(&name)?)
            }
            Request::SignalBox(signal) => {
                let name = signal.name.unwrap_or_default();
                M::BoxState(self.boxes.signal(
                    &name,
                    signal.signal,
                    signal.kill_after_ms,
                    &signal.why,
                )?)
            }
            Request::ForgetBox(forget) => {
                self.boxes.forget(&forget.repeat_key)?;
                M::BoxForgotten(BoxForgotten {
                    repeat_key: forget.repeat_key,
                })
            }
            Request::EraseBoxes(erase) => {
                if !self.faults.has("erases-nothing") {
                    let for_good = !self.faults.has("opens-what-was-erased");
                    self.boxes.erase_all(&erase.key_prefix, for_good)?;
                }
                M::BoxesErased(BoxesErased {
                    key_prefix: erase.key_prefix,
                })
            }
            Request::ListBoxes(_) => M::BoxListing(BoxListing {
                boxes: self.boxes.list()?,
            }),
        })
    }

    fn look(&self, name: &BoxName) -> io::Result<BoxState> {
        if self.faults.has("only-looks") {
            // A look at what is there, and no promise.
            let state = self.boxes.peek(name)?.unwrap_or_default();
            if !matches!(state.state, None | Some(State::Waiting(_))) {
                return Ok(state);
            }
            let cause = NotStartedCause::Asked.into();
            return Ok(BoxState {
                name: Some(name.clone()),
                state: Some(State::NotStarted(
                    adam_contract::launcher::v1alpha1::BoxNotStarted {
                        cause,
                        reason: String::new(),
                    },
                )),
                ..state
            });
        }
        self.boxes.settle(name, NotStartedCause::Asked)
    }

    fn unit(&self, contents: &Contents) -> io::Result<Unit> {
        let folder = contents.folders.first().map_or("", |f| f.source.as_str());
        let path = self.folder.join("launcher/identity");
        if !path.exists() {
            let marks = format!("{}\n{}", random_text(32), random_text(16));
            write_whole(&path, marks.as_bytes())?;
        }
        let marks = fs::read_to_string(&path)?;
        let (mark, own) = marks.split_once('\n').unwrap_or((&marks, ""));
        Ok(Unit {
            identity: Some(Identity {
                own: if folder.is_empty() { own } else { "" }.to_owned(),
                mark: mark.to_owned().into(),
            }),
            folder: self.place(folder),
            outputs: self.boxes.root().to_string_lossy().into_owned(),
            folders: self.unit_folders(contents),
        })
    }

    /// Every folder of the command box, where this launcher has it: at its source.
    fn unit_folders(&self, contents: &Contents) -> Vec<UnitFolder> {
        if contents.folders.is_empty() {
            return vec![UnitFolder {
                target: self.place(""),
                writable: true,
            }];
        }
        let folders = contents.folders.iter();
        folders
            .map(|folder| UnitFolder {
                target: self.place(&folder.source),
                writable: folder.writable,
            })
            .collect()
    }

    fn place(&self, source: &str) -> String {
        if source.is_empty() {
            return self.folder.join("agent").to_string_lossy().into_owned();
        }
        source.to_owned()
    }

    fn open_box(
        &self,
        open: OpenBox,
        contents: &Contents,
        told: &mut BTreeMap<(String, u32), bool>,
    ) -> io::Result<launcher_to_sandbox::Message> {
        use launcher_to_sandbox::Message as M;
        let name = open.name.clone().unwrap_or_default();
        let refuse = |reason: &str| {
            M::BoxNotOpened(BoxNotOpened {
                name: open.name.clone(),
                reason: reason.to_owned(),
            })
        };
        if !adam_sdk::receive::is_repeat_key(&name.repeat_key) || name.sending == 0 {
            return Ok(refuse("the name is not one"));
        }
        if open.command.is_empty() {
            return Ok(refuse("no command is named"));
        }
        let size: usize = open
            .environment
            .iter()
            .map(|(n, v)| n.len() + v.len())
            .sum();
        if size > MAX_SCRIPT_ENVIRONMENT {
            return Ok(refuse("the environment is too large"));
        }
        let first = contents.folders.first().map_or("", |f| f.source.as_str());
        let folder = Path::new(&self.place(first)).join(&open.folder);
        let mut environment: HashMap<String, String> = [
            ("PATH", "/usr/local/bin:/usr/bin:/bin".to_owned()),
            ("HOME", self.place("")),
            ("USER", "agent".to_owned()),
            ("LOGNAME", "agent".to_owned()),
            ("SHELL", "/bin/sh".to_owned()),
            ("TERM", "dumb".to_owned()),
            ("LANG", "C.UTF-8".to_owned()),
            ("TMPDIR", "/tmp".to_owned()),
        ]
        .map(|(name, value)| (name.to_owned(), value))
        .into();
        for secret in &contents.secrets {
            let name = secret.name.to_uppercase().replace('-', "_");
            environment.insert(format!("ADAM_SECRET_{name}"), secret.placeholder.clone());
        }
        environment.extend(open.environment.clone());
        let within = open.start_within.unwrap_or_default();
        let within_ms = u64::try_from(within.seconds).unwrap_or(0) * 1000
            + u64::try_from(within.nanos).unwrap_or(0) / 1_000_000;
        let order = Order {
            command: open.command.clone(),
            folder: folder.to_string_lossy().into_owned(),
            environment,
            max_output_bytes: open.max_output_bytes,
            start_before_ms: now_ms().saturating_add(within_ms),
        };
        if self.faults.has("opens-twice") {
            self.boxes.erase(&name)?;
        }
        if !self.boxes.open(&name, &order)? {
            return Ok(M::BoxExists(BoxExists { name: open.name }));
        }
        told.insert((name.repeat_key.clone(), name.sending), false);
        Ok(M::BoxOpened(BoxOpened {
            output_path: self.boxes.output_path(&name).to_string_lossy().into_owned(),
            name: open.name,
        }))
    }
}

fn endpoint(name: &str, path: &Path) -> Endpoint {
    Endpoint {
        name: name.to_owned(),
        path: path.to_string_lossy().into_owned(),
    }
}
