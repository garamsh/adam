//! Makes boxes with bubblewrap.

use std::ffi::{CString, OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use nix::spawn::{PosixSpawnAttr, PosixSpawnFileActions, PosixSpawnFlags, posix_spawn};
use nix::sys::signal::SigSet;
use nix::unistd::Pid;
use rustix::fs::{MemfdFlags, OFlags};
use rustix::time::{ClockId, clock_gettime};

use crate::apart::Apart;
use crate::supervise::{FIRST_PASSED, Order};
use crate::{
    Content, FAMILIES, MAX_TASKS, Record, RecordError, SLICE, SUPERVISOR_PATH, Spec, VERB, filter,
    record, sys,
};

/// The folders in which the tools are looked for.
const SYSTEM: [&str; 3] = ["/usr/bin", "/bin", "/usr/local/bin"];

/// The programs that a [`Maker`] starts outside a box. One that has no path is looked for in the
/// folders of the system, and never in `PATH`: a folder there may be one that a box writes in.
#[derive(Debug, Default)]
pub struct Tools {
    /// bubblewrap.
    pub bubblewrap: Option<PathBuf>,
    /// systemd-run, which gives a box its control group.
    pub systemd_run: Option<PathBuf>,
    /// busctl, which weighs a process that runs already.
    pub busctl: Option<PathBuf>,
    /// The environment of the caller. Only [`SESSION`] of it is handed on; a box gets none of it.
    pub session: Vec<(OsString, OsString)>,
}

/// systemd-run finds the user's manager by the last two.
const SESSION: [&str; 3] = ["PATH", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"];

/// Why a box was not made.
#[derive(Debug, thiserror::Error)]
pub enum BoxError {
    /// A box holds back nothing from root.
    #[error("the launcher does not run as root")]
    Root,
    /// The program is nowhere.
    #[error("no program {name} in {places}")]
    NoProgram {
        /// The program.
        name: &'static str,
        /// Where it was looked for.
        places: String,
    },
    /// bubblewrap does not make boxes here.
    #[error("{0}")]
    Unfit(String),
    /// A box with a memory limit on a machine that cannot hold it.
    #[error("this machine gives the launcher no control group, so it cannot limit memory")]
    NoLimits,
    /// The spec cannot be made into a box.
    #[error("{0}")]
    Spec(String),
    /// The record refused.
    #[error(transparent)]
    Record(#[from] RecordError),
    /// The kernel or the disk refused.
    #[error("{doing}: {source}")]
    Io {
        /// What was being done.
        doing: &'static str,
        /// Why it failed.
        source: io::Error,
    },
}

fn failed<E: Into<io::Error>>(doing: &'static str) -> impl FnOnce(E) -> BoxError {
    move |source| BoxError::Io {
        doing,
        source: source.into(),
    }
}

/// One of [`Tools`]: where it is, and all the places at which it would be found.
#[derive(Debug)]
struct Tool {
    name: &'static str,
    path: Option<PathBuf>,
    places: Vec<PathBuf>,
}

impl Tool {
    fn find(name: &'static str, given: Option<PathBuf>) -> Result<Self, BoxError> {
        let places = match given {
            Some(given) if !given.is_absolute() => {
                return Err(BoxError::Unfit(format!(
                    "{}: not an absolute path of {name}",
                    given.display()
                )));
            }
            Some(given) => vec![given],
            None => SYSTEM.map(|folder| Path::new(folder).join(name)).to_vec(),
        };
        let path = places.iter().find(|path| runs(path)).cloned();
        Ok(Self { name, path, places })
    }

    fn path(&self) -> Result<&Path, BoxError> {
        self.path.as_deref().ok_or_else(|| BoxError::NoProgram {
            name: self.name,
            places: self
                .places
                .iter()
                .map(|place| place.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        })
    }
}

/// Whether there is a program at this path.
pub(crate) fn runs(path: &Path) -> bool {
    std::fs::metadata(path)
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
}

/// Makes boxes with bubblewrap.
#[derive(Debug)]
pub struct Maker {
    bubblewrap: PathBuf,
    /// systemd-run, `None` where it can make no scope for this user.
    scope: Option<PathBuf>,
    /// Why there is no scope.
    no_groups: Option<String>,
    busctl: Tool,
    /// All places of these programs.
    places: Vec<PathBuf>,
    /// What this systemd is told beside the limits.
    scope_policy: &'static [&'static str],
    session: Vec<(OsString, OsString)>,
    /// This program, whose verb [`VERB`] is the supervisor.
    program: File,
    apart: Apart,
}

/// The options that close every box.
fn walls() -> Vec<String> {
    let mut walls: Vec<String> = [
        "--unshare-user",
        "--unshare-pid",
        "--unshare-net",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup",
        // No program in a box makes itself root of a new namespace, which opens much of the kernel.
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--new-session",
        "--clearenv",
        "--hostname",
        "adam",
    ]
    .map(str::to_owned)
    .to_vec();
    walls.extend([
        "--uid".to_owned(),
        rustix::process::getuid().as_raw().to_string(),
        "--gid".to_owned(),
        rustix::process::getgid().as_raw().to_string(),
    ]);
    walls
}

/// What a program printed, and that it failed.
fn tried(
    program: &Path,
    args: &[String],
    session: &[(OsString, OsString)],
) -> Result<Vec<u8>, String> {
    let output = Command::new(program)
        .args(args)
        .env_clear()
        .envs(session.iter().map(|(name, value)| (name, value)))
        .output()
        .map_err(|error| error.to_string())?;
    let mut said = output.stdout;
    said.extend(output.stderr);
    if output.status.success() {
        return Ok(said);
    }
    Err(format!(
        "{}: {}",
        output.status,
        String::from_utf8_lossy(&said).trim()
    ))
}

impl Maker {
    /// Finds what this machine makes boxes with, and tries it.
    pub fn new(tools: Tools) -> Result<Self, BoxError> {
        if rustix::process::getuid().is_root() {
            return Err(BoxError::Root);
        }
        let bubblewrap = Tool::find("bwrap", tools.bubblewrap)?;
        let systemd_run = Tool::find("systemd-run", tools.systemd_run)?;
        let busctl = Tool::find("busctl", tools.busctl)?;
        let session: Vec<_> = tools
            .session
            .into_iter()
            .filter(|(name, _)| SESSION.iter().any(|wanted| name == wanted))
            .collect();
        let path = bubblewrap.path()?.to_owned();
        let shown = path.display();
        let help = tried(&path, &["--help".to_owned()], &session)
            .map_err(|error| BoxError::Unfit(format!("{shown} --help: {error}")))?;
        // Without the first a folder could be swapped for a link between the launcher's look and
        // the mount.
        for option in ["--ro-bind-fd", "--disable-userns", "--seccomp", "--size"] {
            if !help.windows(option.len()).any(|at| at == option.as_bytes()) {
                return Err(BoxError::Unfit(format!(
                    "{shown} is too old: it does not know {option}"
                )));
            }
        }
        let mut trial = walls();
        trial.extend(["--ro-bind", "/", "/", "--"].map(str::to_owned));
        trial.extend([shown.to_string(), "--version".to_owned()]);
        tried(&path, &trial, &session).map_err(|error| {
            BoxError::Unfit(format!("this machine lets {shown} make no box: {error}"))
        })?;
        let program = OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::PATH.bits().cast_signed())
            .open("/proc/self/exe")
            .map_err(failed("open this program"))?;
        let places = [&bubblewrap, &systemd_run, &busctl]
            .into_iter()
            .flat_map(|tool| tool.places.clone())
            .collect();
        let mut maker = Self {
            bubblewrap: path,
            scope: None,
            no_groups: None,
            busctl,
            places,
            scope_policy: &[],
            session,
            program,
            apart: Apart::new().map_err(failed("leave the person's keyring"))?,
        };
        if let Err(error) = maker.find_scopes(&systemd_run) {
            maker.no_groups = Some(error);
        }
        Ok(maker)
    }

    /// Finds what gives a box its control group.
    fn find_scopes(&mut self, systemd_run: &Tool) -> Result<(), String> {
        let path = systemd_run.path().map_err(|error| error.to_string())?;
        let mut last = String::new();
        // Otherwise systemd ends the whole box, the supervisor too, when the kernel ended one program
        // in it for its memory, and the end is lost. Versions before 253 do not know it for a scope.
        let policies: [&'static [&'static str]; 2] = [&["-p", "OOMPolicy=continue"], &[]];
        for policy in policies {
            self.scope_policy = policy;
            let mut args = self.scope_options(&Spec::default());
            args.extend([
                self.bubblewrap.display().to_string(),
                "--version".to_owned(),
            ]);
            match tried(path, &args, &self.session) {
                Ok(_) => {
                    self.scope = Some(path.to_owned());
                    return Ok(());
                }
                Err(error) => last = error,
            }
        }
        Err(last)
    }

    /// Why boxes have no control group, and so no weight and no limit on processes, and why one with a
    /// memory limit does not start. `None` when they have one.
    pub fn no_groups(&self) -> Option<&str> {
        self.no_groups.as_deref()
    }

    /// The paths at which the programs are that a maker starts outside a box, and those at which the
    /// next one would find them.
    pub fn programs(&self) -> &[PathBuf] {
        &self.places
    }

    fn scope_options(&self, spec: &Spec<'_>) -> Vec<String> {
        let mut options = vec![
            "--user".to_owned(),
            "--scope".to_owned(),
            "--quiet".to_owned(),
            "--collect".to_owned(),
            format!("--slice={SLICE}"),
            "-p".to_owned(),
            format!(
                "CPUWeight={}",
                spec.cpu_weight.filter(|w| *w != 0).unwrap_or(100)
            ),
            "-p".to_owned(),
            format!("TasksMax={MAX_TASKS}"),
        ];
        if let Some(most) = spec.max_memory {
            options.extend(
                ["-p", &format!("MemoryMax={most}"), "-p", "MemorySwapMax=0"].map(str::to_owned),
            );
        }
        options.extend(self.scope_policy.iter().map(|&option| option.to_owned()));
        options.push("--".to_owned());
        options
    }

    /// What bubblewrap is told of the box. Each file it opens is added to `passed`, and the option
    /// names its number.
    fn options<'a>(
        &'a self,
        spec: &'a Spec<'a>,
        passed: &mut Passed<'a>,
    ) -> Result<Vec<OsString>, BoxError> {
        let mut out: Vec<OsString> = walls().into_iter().map(OsString::from).collect();
        let mut say = |words: &[&OsStr]| out.extend(words.iter().map(|&word| word.to_owned()));
        let word = |word: &'static str| OsStr::new(word);
        say(&[word("--as-pid-1")]);
        for option in system_mounts().map_err(failed("look at the programs of the machine"))? {
            say(&[&option]);
        }
        say(&[word("--proc"), word("/proc")]);
        // They name the keys of the person.
        for name in ["/proc/keys", "/proc/key-users"] {
            if Path::new(name).exists() {
                say(&[word("--ro-bind"), word("/dev/null"), OsStr::new(name)]);
            }
        }
        // What is written to these two is memory. When it takes all of the box's, the kernel ends the
        // whole box and nobody is left to tell the end, so together they get less.
        let tmpfs = |say: &mut dyn FnMut(&[&OsStr]), path: &str, part: u64| {
            if let Some(most) = spec.max_memory {
                let size = (most.get() / part).max(1).to_string();
                say(&[word("--size"), OsStr::new(&size)]);
            }
            say(&[
                word("--perms"),
                word("1777"),
                word("--tmpfs"),
                OsStr::new(path),
            ]);
        };
        // The folder for shared memory is the one place in /dev a program may write in.
        say(&[word("--dev"), word("/dev")]);
        tmpfs(&mut say, "/dev/shm", 4);
        say(&[word("--remount-ro"), word("/dev")]);
        tmpfs(&mut say, "/tmp", 2);
        for mount in &spec.mounts {
            let target = mount.target.as_str();
            if !is_clean_absolute(target) {
                return Err(BoxError::Spec(format!(
                    "{target:?} is not a clean absolute path in a box"
                )));
            }
            if target == "/"
                || format!("{SUPERVISOR_PATH}/").starts_with(&format!("{target}/"))
                || target.starts_with(&format!("{SUPERVISOR_PATH}/"))
            {
                return Err(BoxError::Spec(format!(
                    "nothing can be put at {target}, where the supervisor of the box is"
                )));
            }
            let target = OsStr::new(target);
            match &mount.content {
                Content::Open { file, writable } => {
                    let option = if *writable {
                        "--bind-fd"
                    } else {
                        "--ro-bind-fd"
                    };
                    let number = passed.lend(*file);
                    say(&[word(option), OsStr::new(&number), target]);
                }
                Content::Link(link) => say(&[word("--symlink"), OsStr::new(link), target]),
                Content::Data(data) => {
                    let number =
                        passed.give(memory(data).map_err(failed("make a file in memory"))?);
                    say(&[
                        word("--perms"),
                        word("0444"),
                        word("--ro-bind-data"),
                        OsStr::new(&number),
                        target,
                    ]);
                }
            }
        }
        // The supervisor last, over whatever else is there.
        let program = passed.lend(self.program.as_fd());
        let program_filter = filter(&FAMILIES, &[])
            .ok_or_else(|| BoxError::Unfit("no box is made on this architecture".to_owned()))?;
        let filter = passed.give(memory(&program_filter).map_err(failed("make a file in memory"))?);
        say(&[
            word("--ro-bind-fd"),
            OsStr::new(&program),
            word(SUPERVISOR_PATH),
            word("--seccomp"),
            OsStr::new(&filter),
            word("--remount-ro"),
            word("/"),
            word("--chdir"),
            word("/"),
        ]);
        Ok(out)
    }

    /// Starts the supervisor of a box and returns when it is on its way. `changed` is called after
    /// each change, and `ended` when nothing of the box is left, with what went wrong in watching it.
    /// A box that cannot be made ends without a start mark, with notes that say why.
    pub fn start(
        &self,
        record: &Record,
        spec: &Spec<'_>,
        changed: impl FnMut() + Send + 'static,
        ended: impl FnOnce(Result<(), RecordError>) + Send + 'static,
    ) -> Result<(), BoxError> {
        if spec.max_memory.is_some() && self.scope.is_none() {
            return Err(BoxError::NoLimits);
        }
        if spec.command.is_empty() {
            return Err(BoxError::Spec("a box without a program".to_owned()));
        }
        // The reader comes first, so that the end of the box is seen whenever it comes.
        let watched = record.open_life().map_err(failed("watch a box"))?;
        let open = |options: &mut OpenOptions, name: &str| {
            options
                .mode(0o600)
                .open(record.path().join(name))
                .map_err(failed("open the record of a box"))
        };
        let folder = File::open(record.path()).map_err(failed("open the record of a box"))?;
        let life = open(OpenOptions::new().write(true), record::LIFE)?;
        let control = open(OpenOptions::new().read(true).write(true), record::CONTROL)?;
        let notes = open(OpenOptions::new().append(true).create(true), record::NOTES)?;
        let order = Order {
            command: spec.command.clone(),
            environment: spec.environment.clone(),
            directory: spec.directory.clone(),
            start_by: spec.start_within.map(|within| {
                boot_time().saturating_add(i64::try_from(within.as_nanos()).unwrap_or(i64::MAX))
            }),
            inherit: spec.inherit.len(),
            max_output: spec.output.map(|output| output.most),
            gateway: spec.gateway.clone(),
            held: spec.held.len(),
            limited: spec.max_memory.is_some(),
        };
        let order = serde_json::to_vec(&order).map_err(failed("write the order of a box"))?;
        let mut passed = Passed::default();
        passed.give(memory(&order).map_err(failed("make a file in memory"))?);
        passed.give(folder.into());
        passed.give(life.into());
        passed.give(control.into());
        for file in &spec.inherit {
            passed.lend(*file);
        }
        if let Some(output) = spec.output {
            passed.lend(output.file);
        }
        for file in &spec.held {
            passed.lend(*file);
        }
        let mut options = Vec::new();
        for option in self.options(spec, &mut passed)? {
            let option = option.into_vec();
            if option.contains(&0) {
                return Err(BoxError::Spec("a name in a box has a zero byte".to_owned()));
            }
            options.extend(option);
            options.push(0);
        }
        // Not on the command line, which every program of this user can read.
        let options = passed.give(memory(&options).map_err(failed("make a file in memory"))?);
        let mut argv = Vec::new();
        if let Some(scope) = &self.scope {
            argv.push(scope.display().to_string());
            argv.extend(self.scope_options(spec));
        }
        argv.extend([
            self.bubblewrap.display().to_string(),
            "--args".to_owned(),
            options,
            "--".to_owned(),
            SUPERVISOR_PATH.to_owned(),
            VERB.to_owned(),
        ]);
        // The watcher is there before the box is, so that no box runs that nobody reaps.
        let (spawned, process) = std::sync::mpsc::channel();
        let record = record.clone();
        std::thread::Builder::new()
            .name("box".to_owned())
            .spawn(move || {
                // Without a process there is no box, and the caller was told why.
                let Ok(process) = process.recv() else {
                    return;
                };
                let followed = record.follow_open(&watched, changed);
                // What it exits with says nothing that is not in the record.
                let _ = nix::sys::wait::waitpid(process, None);
                ended(followed);
            })
            .map_err(failed("watch a box"))?;
        // The watcher waits for this.
        let _ = spawned.send(self.spawn(&argv, &passed, notes)?);
        Ok(())
    }

    /// Starts the program with the passed files from descriptor 3 on, in a session of its own, so
    /// that it outlives the launcher and no signal of a terminal reaches it.
    fn spawn(&self, argv: &[String], passed: &Passed<'_>, notes: File) -> Result<Pid, BoxError> {
        let text = |bytes: &[u8]| {
            CString::new(bytes).map_err(|_| BoxError::Spec("a name has a zero byte".to_owned()))
        };
        let args = argv
            .iter()
            .map(|arg| text(arg.as_bytes()))
            .collect::<Result<Vec<_>, _>>()?;
        let environment = self
            .session
            .iter()
            .map(|(name, value)| text(&[name.as_bytes(), b"=", value.as_bytes()].concat()))
            .collect::<Result<Vec<_>, _>>()?;
        let null = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/null")
            .map_err(failed("open /dev/null"))?;
        let mut sources = vec![null.as_fd(), null.as_fd(), notes.as_fd()];
        sources.extend(passed.0.iter().map(PassedFile::as_fd));
        // Duplicates above all the numbers that they go to, so that none is lost under another.
        let above = RawFd::try_from(sources.len())
            .map_err(|_| BoxError::Spec("too many files".to_owned()))?;
        let duplicates = sources
            .iter()
            .map(|source| rustix::io::fcntl_dupfd_cloexec(source, above))
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed("duplicate a descriptor"))?;
        let path = args
            .first()
            .cloned()
            .ok_or_else(|| BoxError::Spec("no program".to_owned()))?;
        let spawn = move || -> nix::Result<Pid> {
            let mut actions = PosixSpawnFileActions::init()?;
            for (number, file) in (0..).zip(&duplicates) {
                actions.add_dup2(file.as_raw_fd(), number)?;
            }
            posix_spawn(
                path.as_c_str(),
                &actions,
                &own_session()?,
                &args,
                &environment,
            )
        };
        self.apart
            .run(spawn)
            .map_err(failed("start a box"))?
            .map_err(failed("start a box"))
    }

    /// Gives a process that runs already its weight against the boxes. One that is a service of the
    /// machine keeps the weight its unit has.
    pub fn weigh(&self, process: u32, name: &str, weight: u32) -> Result<(), BoxError> {
        if self.scope.is_none() {
            return Err(BoxError::Unfit("no control groups".to_owned()));
        }
        let group = std::fs::read_to_string(format!("/proc/{process}/cgroup"))
            .map_err(failed("find the group of a process"))?;
        let group = group.trim();
        if group.ends_with(".service") || group.contains(&format!("/{SLICE}/")) {
            return Ok(());
        }
        let unit = format!("{name}-{process}.scope");
        let (process, weight) = (process.to_string(), weight.to_string());
        let args = [
            "--user",
            "--quiet",
            "call",
            "org.freedesktop.systemd1",
            "/org/freedesktop/systemd1",
            "org.freedesktop.systemd1.Manager",
            "StartTransientUnit",
            "ssa(sv)a(sa(sv))",
            &unit,
            "fail",
            "4",
            "PIDs",
            "au",
            "1",
            &process,
            "Slice",
            "s",
            SLICE,
            "CPUWeight",
            "t",
            &weight,
            "CollectMode",
            "s",
            "inactive-or-failed",
            "0",
        ]
        .map(str::to_owned);
        tried(self.busctl.path()?, &args, &self.session)
            .map_err(|error| BoxError::Unfit(format!("make a scope: {error}")))?;
        Ok(())
    }
}

/// A new session, and the default for every signal with none blocked.
pub(crate) fn own_session() -> nix::Result<PosixSpawnAttr> {
    let mut attributes = PosixSpawnAttr::init()?;
    // nix does not name the flag of a new session.
    let new_session = PosixSpawnFlags::from_bits_retain(libc::POSIX_SPAWN_SETSID as _);
    attributes.set_flags(
        new_session
            | PosixSpawnFlags::POSIX_SPAWN_SETSIGDEF
            | PosixSpawnFlags::POSIX_SPAWN_SETSIGMASK,
    )?;
    attributes.set_sigdefault(&sys::every_signal())?;
    attributes.set_sigmask(&SigSet::empty())?;
    Ok(attributes)
}

/// A file that a started program gets.
enum PassedFile<'a> {
    /// Kept by the caller.
    Lent(BorrowedFd<'a>),
    /// Made here and closed after the start.
    Given(OwnedFd),
}

impl PassedFile<'_> {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Lent(file) => *file,
            Self::Given(file) => file.as_fd(),
        }
    }
}

/// The files that a started program gets from descriptor 3 on.
#[derive(Default)]
struct Passed<'a>(Vec<PassedFile<'a>>);

impl<'a> Passed<'a> {
    fn add(&mut self, file: PassedFile<'a>) -> String {
        self.0.push(file);
        (FIRST_PASSED + self.0.len() - 1).to_string()
    }

    fn lend(&mut self, file: BorrowedFd<'a>) -> String {
        self.add(PassedFile::Lent(file))
    }

    fn give(&mut self, file: OwnedFd) -> String {
        self.add(PassedFile::Given(file))
    }
}

/// A file that is only in memory, read from its start.
pub fn memory(content: &[u8]) -> io::Result<OwnedFd> {
    let file = File::from(rustix::fs::memfd_create("adam", MemfdFlags::CLOEXEC)?);
    file.write_all_at(content, 0)?;
    Ok(file.into())
}

/// A clock that nobody sets and that counts on while the machine sleeps, in nanoseconds.
pub(crate) fn boot_time() -> i64 {
    let time = clock_gettime(ClockId::Boottime);
    time.tv_sec
        .saturating_mul(1_000_000_000)
        .saturating_add(time.tv_nsec)
}

/// Whether the path is absolute and says each of its steps once.
fn is_clean_absolute(path: &str) -> bool {
    path == "/"
        || path
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(|step| !matches!(step, "" | "." | "..")))
}

/// The machine's programs and libraries, and of /etc what programs need to start.
fn system_mounts() -> io::Result<Vec<OsString>> {
    let mut out = Vec::new();
    for path in [
        "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32",
    ] {
        let Ok(info) = std::fs::symlink_metadata(path) else {
            continue;
        };
        if info.is_symlink() {
            out.extend([
                "--symlink".into(),
                std::fs::read_link(path)?.into(),
                path.into(),
            ]);
            continue;
        }
        out.extend(["--ro-bind", path, path].map(OsString::from));
    }
    for name in [
        "ld.so.cache",
        "ld.so.conf",
        "ld.so.conf.d",
        "ld.so.preload",
        "alternatives",
        "localtime",
        "mime.types",
        "protocols",
        "services",
        "ssl/certs",
        "ssl/openssl.cnf",
        "ssl/cert.pem",
        "ca-certificates",
        "pki/tls/certs",
        "pki/tls/openssl.cnf",
        "pki/ca-trust/extracted",
        "crypto-policies",
        "fonts",
        "terminfo",
        "bash_completion.d",
    ] {
        let path = format!("/etc/{name}");
        if Path::new(&path).exists() {
            out.extend(["--ro-bind", &path, &path].map(OsString::from));
        }
    }
    Ok(out)
}
