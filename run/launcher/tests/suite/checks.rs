//! The checks. The program under test is started with `--dir` and with `--key` for the keys `model`
//! and `git`; a check plays the core and has a [probe](super::probe) started.
//!
//! Folders are given with the same path as source and target. What the box keeps out, the gateway and
//! what goes into sluice's table are not looked at here: they need sluice and the sandbox of a system,
//! and are the launcher's other tests.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Seek as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1::{
    Box as Contents, Folder, LocalSocket, ProcessEnd, Program, Secret, process_end::How,
};
use adam_contract::launcher::v1beta2::{
    BoxName, BoxState, CheckUnit, CoreToLauncher, EndPlugin, EraseBoxes, ForgetBox, GetUnit,
    LauncherToCore, LauncherToSandbox, List, ListBoxes, LookAtBox, NotStartedCause, OpenBox, Reach,
    SandboxToLauncher, SignalBox, StartPlugin, box_state::State, core_to_launcher::Request,
    launcher_to_core, launcher_to_sandbox::Message as FromLauncher,
    sandbox_to_launcher::Request as ToLauncher,
};
use adam_contract::start::v1alpha1::Start;
use command_fds::{CommandFdExt, FdMapping};
use rustix::fs::{FlockOperation, MemfdFlags, flock, memfd_create};
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::sync::mpsc;

use crate::mail::{Mail, SOON};
use crate::place::{TempFolder, connect, random_text, receive, send, this_program};
use crate::probe::{self, Do, Found, Order, Started, Told};
use crate::{Check, Failure, Outcome, ensure};

const KEY: &str = "the-key-of-the-model";
const PLACEHOLDER: &str = "ADAM-PLACEHOLDER-GIT";

/// The lock that keeps every brain with a key off the machine while a unit acts there outside a box,
/// as the core has it. It is given up at once when this is dropped, also while a process that is being
/// started has a copy of the file.
#[derive(Debug)]
struct Outside(OwnedFd);

impl Drop for Outside {
    fn drop(&mut self) {
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

/// A file with no name that holds these bytes, at its beginning.
fn unnamed(bytes: &[u8]) -> io::Result<OwnedFd> {
    let mut file = File::from(memfd_create("adam", MemfdFlags::CLOEXEC)?);
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}

/// The core's side of the launcher's socket.
#[derive(Debug)]
struct Link {
    out: mpsc::UnboundedSender<(CoreToLauncher, Vec<OwnedFd>)>,
    /// What the launcher said.
    mail: Mail<LauncherToCore>,
    /// The locks that came with its answers, each before its answer.
    locks: Mail<Arc<Outside>>,
    next: u64,
}

impl Link {
    /// Connects as the core.
    async fn open(body: &Path) -> Result<Self, Failure> {
        let connected = connect(&body.join("launcher.sock")).await;
        let socket = connected.map_err(|Failure(problem)| {
            let log = fs::read_to_string(body.join("launcher.log")).unwrap_or_default();
            Failure(format!("{problem}; its log is:\n{log}"))
        })?;
        let (out, mut queue) = mpsc::unbounded_channel::<(CoreToLauncher, Vec<OwnedFd>)>();
        let mail = Mail::default();
        let locks = Mail::default();
        let (into, lent) = (mail.clone(), locks.clone());
        let socket = Arc::new(socket);
        let to = Arc::clone(&socket);
        tokio::spawn(async move {
            while let Some((message, files)) = queue.recv().await {
                if send(&to, &message, &files).await.is_err() {
                    return;
                }
            }
        });
        tokio::spawn(async move {
            while let Ok(Some((message, files))) = receive::<LauncherToCore>(&socket).await {
                if let Some(lock) = files.into_iter().next() {
                    lent.put(Arc::new(Outside(lock)));
                }
                into.put(message);
            }
        });
        Ok(Self {
            out,
            mail,
            locks,
            next: 1,
        })
    }

    /// Sends a request and gives its number.
    fn send(&mut self, request: Request, files: Vec<OwnedFd>) -> u64 {
        let id = self.next;
        self.next += 1;
        let message = CoreToLauncher {
            id,
            request: Some(request),
        };
        // When the launcher is gone, no answer comes, and the check says so.
        let _ = self.out.send((message, files));
        id
    }

    /// Sends a request and waits for its answer.
    async fn ask(
        &mut self,
        request: Request,
        files: Vec<OwnedFd>,
    ) -> Result<launcher_to_core::Message, Failure> {
        let id = self.send(request, files);
        self.mail
            .wait("an answer of the launcher", |message| {
                (message.id == id).then(|| message.message.clone())?
            })
            .await
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new(
            "a plugin inherits its descriptors and nothing else",
            descriptors,
        ),
        Check::new(
            "a plugin's environment is what is written down",
            environment,
        ),
        Check::new("nothing dumps a core", no_core),
        Check::new("a program with another digest is not started", other_digest),
        Check::new("no box holds the body's folder", body_folder),
        Check::new("a key that was not given is refused", unknown_key),
        Check::new("a key and a unit outside a box are kept apart", kept_apart),
        Check::new(
            "a unit outside a box keeps a key out also when its launcher was killed",
            outlives_units_launcher,
        ),
        Check::new("a plugin is ended with all it started", ends_all),
        Check::new("a plugin that is stopped is ended", ends_stopped),
        Check::new("the end of a plugin is told as an event", tells_end),
        Check::new("what runs is listed, and a name runs once", lists),
        Check::new("a launcher started anew knows what runs", restarts),
        Check::new(
            "a connection is told every folder of its boxes",
            tells_folders,
        ),
        Check::new(
            "a command runs, and its start and end are told",
            command_runs,
        ),
        Check::new(
            "a command's environment is what is written down",
            command_environment,
        ),
        Check::new("a command inherits 0, 1 and 2 only", command_descriptors),
        Check::new("a name is opened once", opened_once),
        Check::new("a name that was asked about never starts", asked_first),
        Check::new(
            "a stop before the start keeps a command from starting",
            stopped_first,
        ),
        Check::new("a stop ends a command that does not want to end", stopped),
        Check::new(
            "a command that is too late or has no folder does not start",
            not_started,
        ),
        Check::new("output over the limit is dropped and counted", limited),
        Check::new("a command outlives the launcher", outlives_launcher),
        Check::new("a command outlives the connection", outlives_connection),
        Check::new("a box that is let go is not listed any more", let_go),
        Check::new(
            "the commands of a forgotten conversation end, and their outputs are gone",
            erased,
        ),
        Check::new(
            "no command of a forgotten conversation is opened",
            erased_first,
        ),
    ]
}

struct Place {
    folder: TempFolder,
    program: PathBuf,
    process: Child,
    link: Link,
}

struct Probe {
    out: Arc<UnixStream>,
    mail: Mail<Told>,
    instance: String,
    next: u64,
}

fn start_launcher(program: &Path, folder: &TempFolder) -> Result<Child, Failure> {
    let log = fs::File::options()
        .create(true)
        .append(true)
        .open(folder.body().join("launcher.log"))?;
    let mut command = std::process::Command::new(program);
    command
        .arg("--dir")
        .arg(folder.body())
        .args(["--key", "model=10", "--key", "git=11"])
        .env("ADAM_SUITE_LEAK", KEY)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .fd_mappings(vec![
            FdMapping {
                parent_fd: unnamed(format!("{KEY}\n").as_bytes())?,
                child_fd: 10,
            },
            FdMapping {
                parent_fd: unnamed(b"the-secret-of-git")?,
                child_fd: 11,
            },
            // Of no use to the launcher, and so nothing that it may pass on.
            FdMapping {
                parent_fd: unnamed(b"left-open")?,
                child_fd: 12,
            },
        ])?;
    let mut command = tokio::process::Command::from(command);
    Ok(command.kill_on_drop(true).spawn()?)
}

impl Place {
    async fn new(program: PathBuf) -> Result<Self, Failure> {
        let folder = TempFolder::new()?;
        let process = start_launcher(&program, &folder)?;
        Ok(Self {
            link: Link::open(&folder.body()).await?,
            folder,
            program,
            process,
        })
    }

    async fn restart(&mut self) -> Outcome {
        self.process.kill().await?;
        self.process = start_launcher(&self.program, &self.folder)?;
        self.link = Link::open(&self.folder.body()).await?;
        Ok(())
    }

    fn work(&self) -> Folder {
        let path = self.folder.work().to_string_lossy().into_owned();
        Folder {
            source: path.clone(),
            target: path,
            writable: true,
        }
    }

    fn request(&self, name: &str) -> Result<StartPlugin, Failure> {
        Ok(StartPlugin {
            plugin: name.to_owned(),
            instance: random_text(12),
            program: Some(this_program(&[probe::WORD])?),
            start: Some(Start {
                name: name.to_owned(),
                ..Start::default()
            }),
            r#box: Some(Contents::default()),
            ..StartPlugin::default()
        })
    }

    async fn try_start(&mut self, request: StartPlugin) -> Result<Result<Probe, String>, Failure> {
        let (main, their_main) = StdUnixStream::pair()?;
        let (halt, their_halt) = StdUnixStream::pair()?;
        let instance = request.instance.clone();
        let files: Vec<OwnedFd> = vec![their_main.into(), their_halt.into()];
        let answer = self.link.ask(Request::StartPlugin(request), files).await?;
        match answer {
            launcher_to_core::Message::PluginStarted(_) => {
                main.set_nonblocking(true)?;
                // The probe says nothing on the halt socket.
                drop(halt);
                let out = Arc::new(UnixStream::from_std(main)?);
                Ok(Ok(Probe {
                    mail: Mail::of(Arc::clone(&out)),
                    out,
                    instance,
                    next: 1,
                }))
            }
            launcher_to_core::Message::PluginNotStarted(not) => Ok(Err(not.reason)),
            other => Err(Failure(format!("the answer is {other:?}"))),
        }
    }

    async fn start(&mut self, request: StartPlugin) -> Result<Probe, Failure> {
        self.try_start(request)
            .await?
            .map_err(|reason| Failure(format!("the probe was not started: {reason}")))
    }

    async fn refuses(&mut self, request: StartPlugin, what: &str) -> Outcome {
        match self.try_start(request).await? {
            Ok(_) => Err(Failure(format!("it started a plugin {what}"))),
            Err(reason) => ensure(!reason.is_empty(), "it gives no reason"),
        }
    }

    /// Starts a probe that may open boxes on the work folder.
    async fn sandbox(&mut self) -> Result<Probe, Failure> {
        let mut request = self.request("desk")?;
        request.command_box = Some(Contents {
            folders: vec![self.work()],
            secrets: vec![Secret {
                name: "git".to_owned(),
                hosts: Vec::new(),
                placeholder: PLACEHOLDER.to_owned(),
            }],
            ..Contents::default()
        });
        self.start(request).await
    }

    async fn end(&mut self, name: &str, instance: &str, grace_ms: u32) -> Result<(), Failure> {
        let end = EndPlugin {
            plugin: name.to_owned(),
            instance: instance.to_owned(),
            grace_ms,
        };
        match self.link.ask(Request::EndPlugin(end), Vec::new()).await? {
            launcher_to_core::Message::PluginEnded(ended) if ended.plugin == name => Ok(()),
            other => Err(Failure(format!("the answer is {other:?}"))),
        }
    }

    async fn list(&mut self) -> Result<Vec<String>, Failure> {
        match self.link.ask(Request::List(List {}), Vec::new()).await? {
            launcher_to_core::Message::Listing(listing) => Ok(listing
                .plugins
                .into_iter()
                .map(|plugin| plugin.instance)
                .collect()),
            other => Err(Failure(format!("the answer is {other:?}"))),
        }
    }

    async fn check_unit(&mut self, reach: Reach) -> Result<bool, Failure> {
        let check = CheckUnit {
            unit: "phone".to_owned(),
            reach: reach.into(),
        };
        match self.link.ask(Request::CheckUnit(check), Vec::new()).await? {
            launcher_to_core::Message::UnitChecked(checked) => Ok(checked.allowed),
            other => Err(Failure(format!("the answer is {other:?}"))),
        }
    }

    /// Asks for a unit that acts on this machine outside a box. There is a lock when it may.
    async fn outside(&mut self) -> Result<Option<Arc<Outside>>, Failure> {
        let allowed = self.check_unit(Reach::ThisMachine).await?;
        let lock = self.link.locks.take(|lock| Some(Arc::clone(lock)));
        ensure(
            allowed == lock.is_some(),
            format!(
                "it is allowed: {allowed}, and a lock came: {}",
                lock.is_some()
            ),
        )?;
        Ok(lock)
    }

    fn open(&self, key: &str, script: &str) -> OpenBox {
        OpenBox {
            name: Some(name(key)),
            command: ["/bin/sh", "-c", script].map(str::to_owned).to_vec(),
            folder: self.folder.work().to_string_lossy().into_owned(),
            max_output_bytes: 1 << 20,
            start_within: Some(prost_types::Duration {
                seconds: 60,
                nanos: 0,
            }),
            ..OpenBox::default()
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.work().join(name)
    }
}

impl Probe {
    async fn order(&mut self, what: Do) -> Outcome {
        Ok(send(&self.out, &Order { what: Some(what) }, &[]).await?)
    }

    async fn started(&self) -> Result<Started, Failure> {
        self.mail
            .wait("the probe's first word", |told| match &told.what {
                Some(Found::Start(started)) => Some(started.clone()),
                _ => None,
            })
            .await
    }

    async fn script(&mut self, script: &str) -> Result<String, Failure> {
        self.order(Do::Script(script.to_owned())).await?;
        self.mail
            .wait("what a script printed", |told| match &told.what {
                Some(Found::Printed(text)) => Some(text.clone()),
                _ => None,
            })
            .await
    }

    async fn ask(&mut self, request: ToLauncher) -> Result<FromLauncher, Failure> {
        let id = self.next;
        self.next += 1;
        self.order(Do::Sandbox(SandboxToLauncher {
            id,
            request: Some(request),
        }))
        .await?;
        self.mail
            .wait("an answer to the sandbox", |told| match &told.what {
                Some(Found::Sandbox(LauncherToSandbox {
                    id: of,
                    message: Some(message),
                })) if *of == id => Some(message.clone()),
                _ => None,
            })
            .await
    }

    /// Waits for an event about a box.
    async fn event(
        &self,
        key: &str,
        what: &str,
        pick: impl Fn(&State) -> bool,
    ) -> Result<BoxState, Failure> {
        self.mail
            .wait(&format!("{what} of {key}"), |told| match &told.what {
                Some(Found::Sandbox(LauncherToSandbox {
                    id: 0,
                    message: Some(FromLauncher::BoxState(state)),
                })) if state.name.as_ref() == Some(&name(key))
                    && state.state.as_ref().is_some_and(&pick) =>
                {
                    Some(state.clone())
                }
                _ => None,
            })
            .await
    }

    async fn end_of(&self, key: &str) -> Result<BoxState, Failure> {
        self.event(key, "the end", |state| !matches!(state, State::Running(_)))
            .await
    }

    async fn opens(&mut self, open: OpenBox) -> Outcome {
        match self.ask(ToLauncher::OpenBox(open)).await? {
            FromLauncher::BoxOpened(_) => Ok(()),
            other => Err(Failure(format!("the answer to OpenBox is {other:?}"))),
        }
    }

    async fn look(&mut self, key: &str) -> Result<BoxState, Failure> {
        let look = LookAtBox {
            name: Some(name(key)),
        };
        match self.ask(ToLauncher::LookAtBox(look)).await? {
            FromLauncher::BoxState(state) => Ok(state),
            other => Err(Failure(format!("the answer to LookAtBox is {other:?}"))),
        }
    }

    async fn signal(
        &mut self,
        key: &str,
        signal: i32,
        kill_after_ms: u32,
        why: &str,
    ) -> Result<BoxState, Failure> {
        let signal = SignalBox {
            name: Some(name(key)),
            signal,
            kill_after_ms,
            why: why.to_owned(),
        };
        match self.ask(ToLauncher::SignalBox(signal)).await? {
            FromLauncher::BoxState(state) => Ok(state),
            other => Err(Failure(format!("the answer to SignalBox is {other:?}"))),
        }
    }
}

fn name(key: &str) -> BoxName {
    BoxName {
        repeat_key: key.to_owned(),
        sending: 1,
    }
}

async fn there(path: &Path) -> Outcome {
    let waited = tokio::time::timeout(SOON, async {
        while !path.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    waited
        .await
        .map_err(|_| Failure(format!("{} was never made", path.display())))
}

fn cause(state: &BoxState) -> Option<NotStartedCause> {
    match &state.state {
        Some(State::NotStarted(not)) => Some(not.cause()),
        _ => None,
    }
}

fn status(state: &BoxState) -> Option<How> {
    match &state.state {
        Some(State::Ended(ProcessEnd { how })) => *how,
        _ => None,
    }
}

async fn descriptors(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let started = place.start(request).await?.started().await?;
    ensure(
        started.descriptors == [0, 1, 2, 3, 4, 5, 6] && started.key.is_none(),
        format!("without a key it has {:?}", started.descriptors),
    )?;
    let mut request = place.request("mind")?;
    request.key = "model".to_owned();
    let started = place.start(request).await?.started().await?;
    ensure(
        started.descriptors == [0, 1, 2, 3, 4, 5, 6],
        format!("with a key it has {:?}", started.descriptors),
    )?;
    ensure(
        started.key.as_deref() == Some(KEY),
        "the key is not the one that was given",
    )?;
    ensure(started.name == "mind", "the start info is another")
}

/// `PWD` and what a shell sets for itself are left out: the program that closes the box may set the
/// first.
fn same_environment(found: BTreeMap<String, String>, wanted: &[(&str, &str)]) -> Outcome {
    let found: BTreeMap<_, _> = found
        .into_iter()
        .filter(|(name, _)| !["PWD", "OLDPWD", "SHLVL", "_"].contains(&name.as_str()))
        .collect();
    let wanted: BTreeMap<_, _> = wanted
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    // Only names: what leaked into it may be a secret.
    let names: Vec<_> = found.keys().collect();
    ensure(found == wanted, format!("it has {names:?}"))
}

async fn environment(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let started = place.start(request).await?.started().await?;
    same_environment(
        started.environment,
        &[
            ("PATH", "/usr/local/bin:/usr/bin:/bin"),
            ("HOME", "/tmp"),
            ("USER", "agent"),
            ("LOGNAME", "agent"),
            ("LANG", "C.UTF-8"),
            ("TMPDIR", "/tmp"),
        ],
    )
}

async fn no_core(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let started = place.start(request).await?.started().await?;
    let limits: Vec<_> = started.core_limit.split_whitespace().skip(4).collect();
    ensure(
        limits.starts_with(&["0", "0"]),
        format!("the limit is `{}`", started.core_limit),
    )
}

async fn other_digest(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut request = place.request("plain")?;
    if let Some(Program { digest, .. }) = &mut request.program {
        *digest = vec![7; 32].into();
    }
    place
        .refuses(request, "whose program has another digest")
        .await
}

async fn body_folder(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let body = place.folder.body();
    let link = place.path("link");
    std::os::unix::fs::symlink(&body, &link)?;
    let all = body.parent().unwrap_or(&body).to_owned();
    let above = all.parent().unwrap_or(&all).to_owned();
    fs::create_dir(body.join("inner"))?;
    for source in [body.clone(), all, above, body.join("inner"), link] {
        let folder = Folder {
            source: source.to_string_lossy().into_owned(),
            target: source.to_string_lossy().into_owned(),
            writable: false,
        };
        let holds = Contents {
            folders: vec![folder],
            ..Contents::default()
        };
        let mut request = place.request("plain")?;
        request.r#box = Some(holds.clone());
        let what = format!("with {} in its box", source.display());
        place.refuses(request, &what).await?;
        let mut request = place.request("desk")?;
        request.command_box = Some(holds);
        let what = format!("with {} for its commands", source.display());
        place.refuses(request, &what).await?;
    }
    let mut request = place.request("plain")?;
    request.r#box = Some(Contents {
        sockets: vec![LocalSocket {
            name: "body".to_owned(),
            source: body.join("launcher.sock").to_string_lossy().into_owned(),
        }],
        ..Contents::default()
    });
    place.refuses(request, "with a socket of the body").await
}

async fn unknown_key(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut request = place.request("mind")?;
    request.key = "nobodys".to_owned();
    place.refuses(request, "without the key it names").await
}

async fn kept_apart(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut request = place.request("mind")?;
    request.key = "model".to_owned();
    let lock = place.outside().await?;
    ensure(
        lock.is_some(),
        "a unit outside a box is refused where nothing holds a key",
    )?;
    place
        .refuses(request.clone(), "with a key beside a unit outside a box")
        .await?;
    drop(lock);
    let _mind = place.start(request).await?;
    ensure(
        place.outside().await?.is_none(),
        "a unit outside a box is allowed beside a key",
    )?;
    ensure(
        place.check_unit(Reach::InBox).await?,
        "a unit in a box is refused",
    )
}

async fn outlives_units_launcher(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let lock = place.outside().await?;
    ensure(
        lock.is_some(),
        "a unit outside a box is refused where nothing holds a key",
    )?;
    place.restart().await?;
    let mut request = place.request("mind")?;
    request.key = "model".to_owned();
    place
        .refuses(request.clone(), "with a key beside a unit from before")
        .await?;
    drop(lock);
    place.start(request).await?;
    Ok(())
}

/// The size of a file that may not be there yet.
fn size(path: &Path) -> Result<u64, Failure> {
    match fs::metadata(path) {
        Ok(file) => Ok(file.len()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// Waits until a file is longer than this, and gives its size then.
async fn grown(path: &Path, from: u64) -> Result<u64, Failure> {
    let waited = tokio::time::timeout(SOON, async {
        loop {
            let size = size(path)?;
            if size > from {
                return Ok(size);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    waited
        .await
        .unwrap_or_else(|_| Err(Failure("the child does not work".to_owned())))
}

/// It only appends, with what the shell does itself: the file is never empty between two beats.
const BEAT: &str = "(while :; do echo >> beat; sleep 0.05; done) > /dev/null 2>&1 &";

async fn ends_all(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut request = place.request("plain")?;
    request.r#box = Some(Contents {
        folders: vec![place.work()],
        ..Contents::default()
    });
    let mut probe = place.start(request).await?;
    let work = place.folder.work();
    probe
        .script(&format!("cd {}; {BEAT}", work.display()))
        .await?;
    let beat = place.path("beat");
    let first = grown(&beat, 0).await?;
    let since = Instant::now();
    grown(&beat, first).await?;
    // Long enough for a child that goes on to show it, however slow the machine is now.
    let quiet = (since.elapsed() * 4).max(Duration::from_millis(400));
    let instance = probe.instance.clone();
    place.end("plain", &instance, 0).await?;
    let left = size(&beat)?;
    tokio::time::sleep(quiet).await;
    ensure(size(&beat)? == left, "a child of the plugin goes on")?;
    ensure(place.list().await?.is_empty(), "it is still listed")
}

async fn ends_stopped(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let mut probe = place.start(request).await?;
    probe.started().await?;
    probe
        .order(Do::Script("kill -STOP $PPID".to_owned()))
        .await?;
    let instance = probe.instance.clone();
    place.end("plain", &instance, 300).await
}

async fn tells_end(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let mut probe = place.start(request).await?;
    probe.order(Do::Exit(7)).await?;
    let end = place
        .link
        .mail
        .wait("the end of the plugin", |message| match &message.message {
            Some(launcher_to_core::Message::PluginEnded(ended)) if message.id == 0 => {
                Some(ended.clone())
            }
            _ => None,
        })
        .await?;
    ensure(
        end.instance == probe.instance
            && end.end.as_ref().and_then(|end| end.how) == Some(How::ExitStatus(7)),
        format!("it told {end:?}"),
    )?;
    // Asked for afterwards, it is still answered.
    place.end("plain", &probe.instance, 0).await
}

async fn lists(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let probe = place.start(request).await?;
    let request = place.request("plain")?;
    place.refuses(request, "whose name runs already").await?;
    let running = place.list().await?;
    ensure(running == [probe.instance], format!("it lists {running:?}"))
}

async fn restarts(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let request = place.request("plain")?;
    let probe = place.start(request).await?;
    probe.started().await?;
    place.restart().await?;
    let running = place.list().await?;
    // A launcher whose plugins end with it says so too.
    ensure(
        running.is_empty() || running == [probe.instance.as_str()],
        format!("it lists {running:?}"),
    )?;
    place.end("plain", &probe.instance, 0).await?;
    ensure(place.list().await?.is_empty(), "it is still listed")?;
    let request = place.request("plain")?;
    place.start(request).await?;
    Ok(())
}

async fn tells_folders(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let path = place.folder.path().join("read-only");
    fs::create_dir(&path)?;
    let path = path.to_string_lossy().into_owned();
    let mut request = place.request("desk")?;
    request.command_box = Some(Contents {
        folders: vec![
            place.work(),
            Folder {
                source: path.clone(),
                target: path.clone(),
                writable: false,
            },
        ],
        ..Contents::default()
    });
    let mut probe = place.start(request).await?;
    let unit = match probe.ask(ToLauncher::GetUnit(GetUnit {})).await? {
        FromLauncher::Unit(unit) => unit,
        other => return Err(Failure(format!("the answer to GetUnit is {other:?}"))),
    };
    let folders: BTreeMap<_, _> = unit
        .folders
        .iter()
        .map(|folder| (folder.target.clone(), folder.writable))
        .collect();
    ensure(
        folders == BTreeMap::from([(place.work().target, true), (path, false)]),
        format!("the folders are {folders:?}"),
    )?;
    ensure(
        folders.contains_key(&unit.folder),
        "commands start in a folder that is none of them",
    )
}

async fn command_runs(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let unit = match probe.ask(ToLauncher::GetUnit(GetUnit {})).await? {
        FromLauncher::Unit(unit) => unit,
        other => return Err(Failure(format!("the answer to GetUnit is {other:?}"))),
    };
    let identity = unit.identity.unwrap_or_default();
    ensure(
        identity.mark.len() >= 16 && identity.own.is_empty(),
        "a person's folder has a mark and no identity of its own",
    )?;
    let open = place.open("a", "echo out; echo err >&2; exit 3");
    let path = match probe.ask(ToLauncher::OpenBox(open)).await? {
        FromLauncher::BoxOpened(opened) => opened.output_path,
        other => return Err(Failure(format!("the answer to OpenBox is {other:?}"))),
    };
    ensure(
        path.starts_with(&unit.outputs),
        "the output is not in the folder of the outputs",
    )?;
    let end = probe.end_of("a").await?;
    ensure(
        status(&end) == Some(How::ExitStatus(3)) && end.output_bytes == 8,
        format!("it ended as {end:?}"),
    )?;
    let output = probe.script(&format!("cat {path}")).await?;
    ensure(
        output == "out\nerr\n",
        format!("the connection reads `{output}`"),
    )?;
    let again = probe.look("a").await?;
    ensure(
        again.state == end.state,
        format!("asked for later it is {again:?}"),
    )
}

async fn output_of(
    place: &Place,
    probe: &mut Probe,
    key: &str,
    script: &str,
) -> Result<String, Failure> {
    let mut open = place.open(key, script);
    open.environment
        .insert("WORD".to_owned(), "two words".to_owned());
    probe.opens(open).await?;
    let end = probe.end_of(key).await?;
    ensure(
        status(&end) == Some(How::ExitStatus(0)),
        format!("it ended as {end:?}"),
    )?;
    probe.script(&format!("cat {}", end.output_path)).await
}

async fn command_environment(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let output = output_of(&place, &mut probe, "a", "env").await?;
    let mut found: BTreeMap<String, String> = output
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    // Without a box around it, the agent's home is where the launcher made it.
    ensure(
        found.remove("HOME").is_some_and(|home| home != "/tmp"),
        "it has no home of its own",
    )?;
    same_environment(
        found,
        &[
            ("PATH", "/usr/local/bin:/usr/bin:/bin"),
            ("USER", "agent"),
            ("LOGNAME", "agent"),
            ("SHELL", "/bin/sh"),
            ("TERM", "dumb"),
            ("LANG", "C.UTF-8"),
            ("TMPDIR", "/tmp"),
            ("ADAM_SECRET_GIT", PLACEHOLDER),
            ("WORD", "two words"),
        ],
    )
}

async fn command_descriptors(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let output = output_of(&place, &mut probe, "a", "ls /proc/$$/fd; true").await?;
    ensure(output == "0\n1\n2\n", format!("it has {output}"))
}

async fn opened_once(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let open = place.open("a", "echo run >> runs");
    probe.opens(open.clone()).await?;
    probe.end_of("a").await?;
    match probe.ask(ToLauncher::OpenBox(open)).await? {
        FromLauncher::BoxExists(_) => {}
        other => return Err(Failure(format!("the second time it is {other:?}"))),
    }
    probe.opens(place.open("b", "true")).await?;
    probe.end_of("b").await?;
    let runs = fs::read_to_string(place.path("runs"))?;
    ensure(runs == "run\n", "the command ran twice")
}

/// A name that was settled before is not opened any more.
async fn stays_shut(place: &Place, probe: &mut Probe, key: &str) -> Outcome {
    let late = place.open(key, "touch late");
    match probe.ask(ToLauncher::OpenBox(late)).await? {
        FromLauncher::BoxExists(_) => {}
        other => return Err(Failure(format!("opened later it is {other:?}"))),
    }
    probe.opens(place.open("after", "sleep 0.2")).await?;
    probe.end_of("after").await?;
    ensure(!place.path("late").exists(), "the command has started")
}

async fn asked_first(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let state = probe.look("a").await?;
    ensure(
        cause(&state) == Some(NotStartedCause::Asked),
        format!("the answer is {state:?}"),
    )?;
    stays_shut(&place, &mut probe, "a").await
}

async fn stopped_first(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let state = probe.signal("a", 15, 1000, "cancel").await?;
    ensure(
        cause(&state) == Some(NotStartedCause::Cancelled),
        format!("the answer is {state:?}"),
    )?;
    stays_shut(&place, &mut probe, "a").await?;
    // Right behind each other: whichever is first, the command does not run to its end.
    let open = place.open("b", "sleep 0.5; touch end");
    probe.opens(open).await?;
    probe.signal("b", 15, 1000, "halt").await?;
    let end = probe.look("b").await?;
    let end = match end.state {
        Some(State::Running(_)) => probe.end_of("b").await?,
        _ => end,
    };
    ensure(
        cause(&end) == Some(NotStartedCause::Cancelled)
            || (status(&end) == Some(How::Signal(15)) && end.why == "halt"),
        format!("it ended as {end:?}"),
    )?;
    ensure(!place.path("end").exists(), "the command ran to its end")
}

async fn stopped(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let script = "trap '' TERM; touch up; while :; do sleep 0.05; done";
    probe.opens(place.open("a", script)).await?;
    there(&place.path("up")).await?;
    let state = probe.signal("a", 15, 300, "cancel").await?;
    ensure(
        matches!(state.state, Some(State::Running(_))),
        format!("right after the signal it is {state:?}"),
    )?;
    let end = probe.end_of("a").await?;
    ensure(
        status(&end) == Some(How::Signal(9)) && end.why == "cancel",
        format!("it ended as {end:?}"),
    )
}

async fn not_started(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let mut late = place.open("a", "touch late");
    late.start_within = Some(prost_types::Duration::default());
    probe.opens(late).await?;
    let mut lost = place.open("b", "touch late");
    lost.folder.push_str("/nowhere");
    probe.opens(lost).await?;
    for (key, wanted) in [
        ("a", NotStartedCause::Expired),
        ("b", NotStartedCause::Folder),
    ] {
        let end = probe.end_of(key).await?;
        ensure(
            cause(&end) == Some(wanted),
            format!("{key} is told as {end:?}"),
        )?;
    }
    ensure(!place.path("late").exists(), "the command has started")
}

async fn limited(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    let mut open = place.open("a", "printf 0123456789");
    open.max_output_bytes = 4;
    probe.opens(open).await?;
    let end = probe.end_of("a").await?;
    let kept = probe.script(&format!("cat {}", end.output_path)).await?;
    ensure(
        kept == "0123" && end.output_bytes == 4 && end.dropped_bytes == 6,
        format!("it kept `{kept}` and says {end:?}"),
    )
}

async fn waits(place: &Place, probe: &mut Probe) -> Outcome {
    let script = "echo run >> runs; touch up; while [ ! -e go ]; do sleep 0.02; done; echo over";
    probe.opens(place.open("a", script)).await?;
    there(&place.path("up")).await
}

async fn goes_on(place: &Place, probe: &mut Probe) -> Outcome {
    let state = probe.look("a").await?;
    ensure(
        matches!(state.state, Some(State::Running(_))),
        format!("it is told as {state:?}"),
    )?;
    fs::write(place.path("go"), "")?;
    let end = probe.end_of("a").await?;
    ensure(
        status(&end) == Some(How::ExitStatus(0)) && end.output_bytes == 5,
        format!("it ended as {end:?}"),
    )?;
    let runs = fs::read_to_string(place.path("runs"))?;
    ensure(runs == "run\n", "the command ran twice")
}

async fn outlives_launcher(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    waits(&place, &mut probe).await?;
    place.restart().await?;
    // As the core does, which has a new connection to the launcher.
    let instance = probe.instance.clone();
    place.end("desk", &instance, 0).await?;
    let mut probe = place.sandbox().await?;
    goes_on(&place, &mut probe).await
}

async fn outlives_connection(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    waits(&place, &mut probe).await?;
    let instance = probe.instance.clone();
    place.end("desk", &instance, 0).await?;
    let mut probe = place.sandbox().await?;
    goes_on(&place, &mut probe).await
}

async fn let_go(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    probe.opens(place.open("a", "true")).await?;
    probe.end_of("a").await?;
    for (forgotten, count) in [(false, 1), (true, 0)] {
        if forgotten {
            let forget = ForgetBox {
                repeat_key: "a".to_owned(),
            };
            match probe.ask(ToLauncher::ForgetBox(forget)).await? {
                FromLauncher::BoxForgotten(_) => {}
                other => return Err(Failure(format!("the answer to ForgetBox is {other:?}"))),
            }
        }
        match probe.ask(ToLauncher::ListBoxes(ListBoxes {})).await? {
            FromLauncher::BoxListing(listing) => ensure(
                listing.boxes.len() == count,
                format!("it lists {:?}", listing.boxes),
            )?,
            other => return Err(Failure(format!("the answer to ListBoxes is {other:?}"))),
        }
    }
    // The name stays taken.
    match probe
        .ask(ToLauncher::OpenBox(place.open("a", "true")))
        .await?
    {
        FromLauncher::BoxExists(_) => Ok(()),
        other => Err(Failure(format!("opened again it is {other:?}"))),
    }
}

async fn erases(probe: &mut Probe) -> Outcome {
    let key_prefix = "oldconversat-".to_owned();
    match probe
        .ask(ToLauncher::EraseBoxes(EraseBoxes {
            key_prefix,
            names_stay_free: false,
        }))
        .await?
    {
        FromLauncher::BoxesErased(_) => Ok(()),
        other => Err(Failure(format!("the answer to EraseBoxes is {other:?}"))),
    }
}

async fn erased(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    probe
        .opens(place.open("oldconversat-1", "echo said"))
        .await?;
    let output = probe.end_of("oldconversat-1").await?.output_path;
    let forget = ForgetBox {
        repeat_key: "oldconversat-1".to_owned(),
    };
    probe.ask(ToLauncher::ForgetBox(forget)).await?;
    let endless = "trap '' TERM; touch old; while echo >> ticks; do sleep 0.02; done";
    probe.opens(place.open("oldconversat-2", endless)).await?;
    there(&place.path("old")).await?;
    waits(&place, &mut probe).await?;

    erases(&mut probe).await?;

    let ticks = || fs::metadata(place.path("ticks")).map(|file| file.len());
    let before = ticks()?;
    let folder = output.rsplit_once('/').map_or("", |(folder, _)| folder);
    let of_it =
        format!("ls {output} 2>/dev/null; find {folder} | grep oldconversat- | grep -vi erased");
    let found = probe.script(&of_it).await?;
    ensure(found.is_empty(), format!("there still is {found}"))?;
    tokio::time::sleep(Duration::from_millis(200)).await;
    ensure(ticks()? == before, "a command of it still runs")?;
    goes_on(&place, &mut probe).await
}

async fn erased_first(program: PathBuf) -> Outcome {
    let mut place = Place::new(program).await?;
    let mut probe = place.sandbox().await?;
    probe.opens(place.open("oldconversat-1", "true")).await?;
    probe.end_of("oldconversat-1").await?;
    erases(&mut probe).await?;
    for key in ["oldconversat-1", "oldconversat-2"] {
        let late = ToLauncher::OpenBox(place.open(key, "touch late"));
        match probe.ask(late).await? {
            FromLauncher::BoxExists(_) => {}
            other => return Err(Failure(format!("the answer to OpenBox is {other:?}"))),
        }
    }
    // One of another conversation opens, and the late ones had their time to do harm.
    probe.opens(place.open("newconversat-1", "true")).await?;
    probe.end_of("newconversat-1").await?;
    ensure(!place.path("late").exists(), "a command of it has started")
}
