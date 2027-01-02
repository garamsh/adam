//! Runs the launcher and the core of one body, gives the core the spec, and starts each again when
//! it dies or hangs, until a signal or `adam stop` asks.

use std::collections::BTreeSet;
use std::fs::{self, DirBuilder, Permissions};
use std::future::{Future, pending};
use std::io::{self, PipeReader};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use adam_contract::body::v1beta1::{ConfigureRequest, GetStatusRequest, Status as Body};
use prost::Message as _;
use prost::bytes::Bytes;
use rustix::fs::FlockOperation;
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::process::{Resource, Rlimit, setrlimit};
use tokio::io::AsyncWriteExt as _;
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::time::{Instant, interval, sleep, sleep_until, timeout};
use tonic::Code;

use super::keys::{self, Keys};
use super::logs;
use super::process::{self, Process};
use crate::client::{self, Client};
use crate::ending::Ending;
use crate::folder::{self, Folder};
use crate::{App, Failure};

const NO_APPROVAL: &str =
    "No approval stands: what the agent asks for is done, and nobody is asked first.";
const STOPPED: &[u8] = b"stopped\n";

/// The core, the launcher and, where the launcher is to be told, bubblewrap.
pub struct Programs {
    pub core: PathBuf,
    pub launcher: PathBuf,
    pub bubblewrap: Option<PathBuf>,
    /// In seconds, given to both. 0: nothing is said to them.
    pub kept_for: i64,
}

/// What one look at the core found.
#[derive(Default)]
struct Found {
    /// Which start of the core was asked.
    core: u64,
    status: Option<Body>,
    revision: u64,
    /// The core will not take the spec.
    refused: Option<String>,
    /// Why the core did not take the spec this time.
    failed: Option<String>,
}

type Probe = Pin<Box<dyn Future<Output = Found>>>;

struct Supervision<'a> {
    app: &'a mut App,
    folder: &'a Folder,
    programs: Programs,
    keys: Keys,
    /// The two programs learn from this pipe that the command line is gone: a read of it ends when
    /// the writing end closes, and only the command line holds that one.
    parent: PipeReader,
    spec: Bytes,
    core: Process,
    launcher: Process,
    /// Counts the starts of the core.
    starts: u64,
    answered: Instant,
    configured: bool,
    /// The core said that this start of the launcher answers it.
    launcher_seen: bool,
    /// The reasons for not taking the spec that the person was told.
    said: BTreeSet<String>,
}

impl App {
    pub(super) async fn supervise(
        &mut self,
        folder: &Folder,
        spec: &adam_contract::body::v1beta1::Spec,
        keys: Keys,
        programs: Programs,
    ) -> Result<(), Failure> {
        let needed = [Some(&programs.core), Some(&programs.launcher)];
        for program in needed
            .into_iter()
            .chain([programs.bubblewrap.as_ref()])
            .flatten()
        {
            fs::metadata(program).map_err(|why| {
                Failure::new(format!(
                    "a program of adam is missing: {}: {why}",
                    program.display()
                ))
            })?;
        }
        make(folder)?;
        let _held = hold(folder).await?;
        // A core or a launcher whose `adam run` died may still be there. A second one beside it
        // would take its socket away, and nobody could reach the first.
        for socket in [folder.body_socket(), folder.launcher_socket()] {
            if folder::answers(&socket) {
                return Err(Failure::new(format!(
                    "a program still answers on {}, though no `adam run` holds {}; a second core and launcher are not started beside it, so first {}",
                    socket.display(),
                    folder.name,
                    client::how_to_end(&socket)
                )));
            }
        }
        // The command line holds the keys, so it leaves no core dump, and neither do the programs.
        let none = Rlimit {
            current: Some(0),
            maximum: Some(0),
        };
        setrlimit(Resource::Core, none)
            .map_err(|why| Failure::new(format!("turn core dumps off: {why}")))?;

        let mut ending = Ending::watch()?;
        let asked = listen_for_stop(folder)?;
        let client = Client::new(folder, self.timing.call_wait)?;
        let (parent, alive) =
            io::pipe().map_err(|why| Failure::new(format!("make a pipe: {why}")))?;
        fcntl_setfd(&parent, FdFlags::empty()).map_err(io::Error::from)?;

        let stop_wait = self.timing.stop_wait;
        let mut supervision = Supervision {
            app: self,
            folder,
            programs,
            keys,
            parent,
            spec: spec.encode_to_vec().into(),
            core: Process::new("core", folder.log("core")),
            launcher: Process::new("launcher", folder.log("launcher")),
            starts: 0,
            answered: Instant::now(),
            configured: false,
            launcher_seen: false,
            said: BTreeSet::new(),
        };
        writeln!(
            supervision.app.err,
            "{NO_APPROVAL}\nIt works with what its spec gives it. `adam halt {}` stops all it does.",
            folder.name
        )?;
        let ran = supervision.run(&client, &asked, &mut ending).await;
        supervision.core.stop(stop_wait).await;
        supervision.launcher.stop(stop_wait).await;
        drop(alive);
        if let Some(mut connection) = ran? {
            // Who asked for the stop may be gone by now.
            let _ = connection.write_all(STOPPED).await;
        }
        Ok(())
    }
}

impl Supervision<'_> {
    /// Until it is asked to end: the connection of who asked with `adam stop`, if one did.
    async fn run(
        &mut self,
        client: &Client,
        asked: &UnixListener,
        ending: &mut Ending,
    ) -> Result<Option<UnixStream>, Failure> {
        let timing = self.app.timing;
        // A program that cannot be started at all is a broken installation, and is said at once.
        // A socket that an earlier run left would be taken for the new launcher's.
        let socket = self.folder.launcher_socket();
        let _ = fs::remove_file(&socket);
        self.start_launcher()
            .map_err(|why| Failure::new(format!("start the launcher: {why}")))?;
        // The core ends when no launcher listens, so the first one waits for it for a while.
        let until = Instant::now() + timing.hang;
        while !socket.exists() && Instant::now() < until {
            tokio::select! {
                () = ending.came() => return Ok(None),
                _ = self.launcher.wait() => break,
                () = sleep(Duration::from_millis(10)) => {}
            }
        }
        self.start_core()
            .map_err(|why| Failure::new(format!("start the core: {why}")))?;

        let mut look = Some(Instant::now() + timing.start_probe);
        let mut probe: Option<Probe> = None;
        let mut sizes = interval(timing.log_check);
        loop {
            let (restart_core, restart_launcher) = (self.core.restart, self.launcher.restart);
            tokio::select! {
                () = ending.came() => return Ok(None),
                Ok((connection, _)) = asked.accept() => return Ok(Some(connection)),
                status = self.core.wait() => {
                    self.report_end(false, status);
                    self.core.ended(&timing);
                }
                status = self.launcher.wait() => {
                    self.report_end(true, status);
                    self.launcher.ended(&timing);
                }
                () = at(restart_core) => {
                    if let Err(why) = self.start_core() {
                        self.app.report(&format!("start the core: {why}"));
                        self.core.ended(&timing);
                    }
                }
                () = at(restart_launcher) => {
                    self.launcher_seen = false;
                    if let Err(why) = self.start_launcher() {
                        self.app.report(&format!("start the launcher: {why}"));
                        self.launcher.ended(&timing);
                    }
                }
                () = at(look) => {
                    look = None;
                    probe = Some(self.probe(client));
                }
                found = answer(&mut probe) => {
                    probe = None;
                    if let Some(why) = &found.refused {
                        return Err(Failure::new(format!("the core refuses the spec: {why}")));
                    }
                    self.judge(found);
                    let next = if self.configured { timing.probe } else { timing.start_probe };
                    look = Some(Instant::now() + next);
                }
                _ = sizes.tick() => {
                    for log in [&self.core.log, &self.launcher.log] {
                        if let Err(why) = logs::trim(log, timing.log_limit) {
                            let why = format!("move the log {} aside: {why}", log.display());
                            self.app.report(&why);
                        }
                    }
                }
            }
        }
    }

    fn start_core(&mut self) -> io::Result<()> {
        let mut command = Command::new(&self.programs.core);
        command
            .arg(&self.folder.path)
            .arg("--parent-fd")
            .arg(self.parent.as_raw_fd().to_string());
        self.keeping(&mut command);
        self.core.start(command)?;
        self.starts += 1;
        self.answered = Instant::now();
        self.launcher_seen = false;
        Ok(())
    }

    /// Hands the launcher each key as an open file and names its descriptor.
    fn start_launcher(&mut self) -> io::Result<()> {
        let mut command = Command::new(&self.programs.launcher);
        command
            .arg("--dir")
            .arg(&self.folder.path)
            .arg("--parent-fd")
            .arg(self.parent.as_raw_fd().to_string());
        if let Some(bubblewrap) = &self.programs.bubblewrap {
            command.arg("--bwrap").arg(bubblewrap);
        }
        self.keeping(&mut command);
        let mut pipes = Vec::new();
        for (name, value) in &self.keys {
            let pipe = keys::pipe(value)?;
            command
                .arg("--key")
                .arg(format!("{name}={}", pipe.as_raw_fd()));
            pipes.push(pipe);
        }
        // The pipes are closed here once the launcher has them.
        self.launcher.start(command)
    }

    fn keeping(&self, command: &mut Command) {
        if self.programs.kept_for != 0 {
            command
                .arg("--keep-for")
                .arg(self.programs.kept_for.to_string());
        }
    }

    /// Asks the core for its status, and gives it the spec as long as it has not taken it.
    fn probe(&self, client: &Client) -> Probe {
        let mut body = client.body.clone();
        let (core, configured) = (self.starts, self.configured);
        let spec = self.spec.clone();
        let within = self.app.timing.probe;
        Box::pin(async move {
            let mut found = Found {
                core,
                ..Found::default()
            };
            let until = Instant::now() + within;
            let left = || until.saturating_duration_since(Instant::now());
            let status = timeout(left(), body.get_status(GetStatusRequest {})).await;
            let Ok(Ok(status)) = status else {
                return found;
            };
            found.status = Some(status.into_inner().status.unwrap_or_default());
            if configured {
                return found;
            }
            let request = ConfigureRequest { spec, replaces: 0 };
            // No answer: `judge` sees to a core that gives none.
            let Ok(answer) = timeout(left(), body.configure(request)).await else {
                return found;
            };
            match answer {
                Ok(answer) => found.revision = answer.into_inner().revision,
                Err(status) => match status.code() {
                    Code::InvalidArgument | Code::FailedPrecondition | Code::PermissionDenied => {
                        found.refused = Some(status.message().to_owned());
                    }
                    _ if client::unanswered(&status) => {}
                    _ => found.failed = Some(status.message().to_owned()),
                },
            }
            found
        })
    }

    /// Ends a program that hangs. The core is judged by its own answers, the launcher by what the
    /// core says of it.
    fn judge(&mut self, found: Found) {
        let timing = self.app.timing;
        if found.core != self.starts || !self.core.running() {
            return;
        }
        let Some(status) = found.status else {
            if self.answered.elapsed() >= timing.hang {
                let why = format!(
                    "the core gave no answer for {}; it is ended and started again",
                    seconds(timing.hang)
                );
                self.app.report(&why);
                self.core.kill();
            }
            return;
        };
        self.answered = Instant::now();
        if let Some(failed) = found.failed
            && self.said.insert(failed.clone())
        {
            let why = format!("the core did not take the spec, which is sent again: {failed}");
            self.app.report(&why);
        }
        if found.revision != 0 {
            self.configured = true;
            let line = format!(
                "{} runs with revision {} of its spec",
                self.folder.name, found.revision
            );
            self.app.report(&line);
        }
        if status.launcher_answers {
            self.launcher_seen = true;
            return;
        }
        // A core or a launcher that has just started may not have reached the other yet.
        let since = self.core.started.max(self.launcher.started);
        if self.launcher.running() && (self.launcher_seen || since.elapsed() >= 2 * timing.hang) {
            self.app
                .report("the launcher does not answer the core; it is ended and started again");
            self.launcher_seen = false;
            self.launcher.kill();
        }
    }

    /// Says that a program is gone, the last thing it wrote, which is mostly why, and where the
    /// rest is.
    fn report_end(&mut self, launcher: bool, status: io::Result<std::process::ExitStatus>) {
        let program = if launcher { &self.launcher } else { &self.core };
        let mut why = process::ending(status);
        let last = logs::last_line(&program.log, program.logged);
        if !last.is_empty() {
            why = format!("{why}: {last}");
        }
        let line = format!(
            "the {} ended ({why}); it is started again. Its output is in {}",
            program.name,
            program.log.display()
        );
        self.app.report(&line);
    }
}

async fn at(when: Option<Instant>) {
    match when {
        Some(when) => sleep_until(when).await,
        None => pending().await,
    }
}

async fn answer(probe: &mut Option<Probe>) -> Found {
    match probe {
        Some(probe) => probe.await,
        None => pending().await,
    }
}

fn seconds(time: Duration) -> String {
    format!("{}s", time.as_secs())
}

/// Makes the folder, the one above it and the folders in it, all with the rights 0700.
fn make(folder: &Folder) -> Result<(), Failure> {
    let above = folder.path.parent().unwrap_or(Path::new("/"));
    let own = folder.path.join("cli");
    let logs = folder.path.join("logs");
    for dir in [above, &folder.path, &own, &logs] {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .and_then(|()| fs::set_permissions(dir, Permissions::from_mode(0o700)))
            .map_err(|why| Failure::new(format!("make the body's folder: {why}")))?;
    }
    Ok(())
}

/// Keeps a second `adam run` off a body. Who only looks whether it runs holds the lock for a
/// moment, so it is tried for a while.
async fn hold(folder: &Folder) -> Result<fs::File, Failure> {
    let until = Instant::now() + Duration::from_secs(1);
    loop {
        let lock = folder::lock(&folder.run_lock(), FlockOperation::NonBlockingLockExclusive)?;
        if let Some(held) = lock {
            return Ok(held);
        }
        if Instant::now() >= until {
            return Err(Failure::new(format!(
                "{name} runs already; `adam stop {name}` ends it",
                name = folder.name
            )));
        }
        sleep(Duration::from_millis(10)).await;
    }
}

/// Listens for `adam stop`.
fn listen_for_stop(folder: &Folder) -> Result<UnixListener, Failure> {
    let socket = folder.stop_socket();
    match fs::remove_file(&socket) {
        Err(why) if why.kind() != io::ErrorKind::NotFound => {
            return Err(Failure::new(format!("remove an old socket: {why}")));
        }
        _ => {}
    }
    UnixListener::bind(&socket)
        .and_then(|listener| {
            fs::set_permissions(&socket, Permissions::from_mode(0o600))?;
            Ok(listener)
        })
        .map_err(|why| Failure::new(format!("listen for `adam stop`: {why}")))
}
