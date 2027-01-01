//! Commands that outlive whoever started them: one folder for each, a supervisor and a start mark, as
//! `docs/architecture/computers.md` describes. Without a box around them: a fake keeps nobody in.
//! Linux only.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adam_contract::core::v1alpha1::{Lost, ProcessEnd, process_end::How};
use adam_contract::launcher::v1alpha1::{
    BoxName, BoxNotStarted, BoxRunning, BoxState, BoxWaiting, NotStartedCause, box_state::State,
};
use prost::Message;
use rustix::process::{Pid, Signal, kill_process_group};

use crate::children::give_nothing_else;

const SUPERVISOR: &str = "supervisor";
/// The name of the file that says so begins with this. No key has a capital.
const ERASED: &str = "ERASED-";
const POLL: Duration = Duration::from_millis(10);

/// What a command is started with.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Order {
    /// The program and its arguments.
    #[prost(string, repeated, tag = "1")]
    pub command: Vec<String>,
    /// The folder it starts in.
    #[prost(string, tag = "2")]
    pub folder: String,
    /// All of its environment.
    #[prost(map = "string, string", tag = "3")]
    pub environment: HashMap<String, String>,
    /// Most bytes of output kept.
    #[prost(uint64, tag = "4")]
    pub max_output_bytes: u64,
    /// It is not started after this time, in milliseconds since 1970.
    #[prost(uint64, tag = "5")]
    pub start_before_ms: u64,
}

/// The folders of all commands of one computer.
#[derive(Clone, Debug)]
pub struct Boxes {
    root: PathBuf,
    program: PathBuf,
}

/// The time now, in milliseconds since 1970.
pub fn now_ms() -> u64 {
    let since = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
}

/// Writes a file whole or not at all.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut beside = path.as_os_str().to_owned();
    beside.push(".new");
    fs::write(&beside, bytes)?;
    fs::rename(&beside, path)
}

fn read_if_there(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Tells this process from every other one that had or will have its number. `None` when it is gone.
pub fn process_identity(number: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{number}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    let started = fields.nth(18)?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(format!("{number} {started} {}", boot.trim()))
}

fn is_alive(identity: &str) -> bool {
    identity
        .split_whitespace()
        .next()
        .and_then(|number| number.parse().ok())
        .and_then(process_identity)
        .is_some_and(|now| now == identity)
}

impl Boxes {
    /// The commands whose folders are in `root`. The folder is made when it is not there.
    pub fn new(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            program: std::env::current_exe()?,
        })
    }

    /// Where the folders are.
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn folder(&self, name: &BoxName) -> PathBuf {
        self.root
            .join(format!("{}.{}", name.repeat_key, name.sending))
    }

    /// The file with a command's output.
    pub fn output_path(&self, name: &BoxName) -> PathBuf {
        self.folder(name).join("output")
    }

    /// Starts a command. `false` when the name was used before; then nothing is started.
    pub fn open(&self, name: &BoxName, order: &Order) -> io::Result<bool> {
        let folder = self.folder(name);
        match fs::create_dir(&folder) {
            Err(error) if error.kind() == ErrorKind::AlreadyExists => return Ok(false),
            made => made?,
        }
        if self.is_erased(&name.repeat_key)? {
            self.erase(name)?;
            return Ok(false);
        }
        fs::write(folder.join("output"), b"")?;
        write_whole(&folder.join("order"), &order.encode_to_vec())?;
        let mut supervisor = Command::new(&self.program);
        let mut supervisor = give_nothing_else(&mut supervisor)
            .arg("supervise")
            .arg(&folder)
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        std::thread::spawn(move || supervisor.wait());
        Ok(true)
    }

    /// What became of a command, without settling anything. `None` for a name that was never used.
    pub fn peek(&self, name: &BoxName) -> io::Result<Option<BoxState>> {
        let folder = self.folder(name);
        if !folder.is_dir() {
            return Ok(None);
        }
        let mut state = BoxState {
            name: Some(name.clone()),
            output_path: self.output_path(name).to_string_lossy().into_owned(),
            ..BoxState::default()
        };
        let ended = |state: BoxState| -> io::Result<Option<BoxState>> {
            let Some(bytes) = read_if_there(&folder.join("state"))? else {
                return Ok(None);
            };
            let kept = BoxState::decode(bytes.as_slice())
                .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
            Ok(Some(BoxState {
                name: state.name,
                output_path: state.output_path,
                ..kept
            }))
        };
        if let Some(kept) = ended(state.clone())? {
            return Ok(Some(kept));
        }
        state.output_bytes = fs::metadata(folder.join("output")).map_or(0, |file| file.len());
        state.why = read_text(&folder.join("why"))?.unwrap_or_default();
        state.state = Some(match read_text(&folder.join("mark"))?.as_deref() {
            None => State::Waiting(BoxWaiting {}),
            Some(SUPERVISOR) => {
                if read_text(&folder.join(SUPERVISOR))?.is_some_and(|who| is_alive(&who)) {
                    State::Running(BoxRunning {})
                } else if let Some(kept) = ended(state.clone())? {
                    // It ended between the two looks.
                    return Ok(Some(kept));
                } else {
                    let how = Some(How::Lost(Lost {}));
                    State::Ended(ProcessEnd { how })
                }
            }
            Some(cause) => {
                let cause = NotStartedCause::from_str_name(cause).unwrap_or_default();
                State::NotStarted(BoxNotStarted {
                    cause: cause.into(),
                    reason: String::new(),
                })
            }
        });
        Ok(Some(state))
    }

    /// What became of a command. One that has not started never will: `cause` is then why.
    pub fn settle(&self, name: &BoxName, cause: NotStartedCause) -> io::Result<BoxState> {
        let folder = self.folder(name);
        match fs::create_dir(&folder) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        if !folder.join("state").exists() {
            take_mark(&folder, cause.as_str_name())?;
        }
        self.peek(name)?
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "the folder is gone"))
    }

    /// Sends a signal to all processes of a command. With `why` a command that has not started never
    /// will.
    pub fn signal(
        &self,
        name: &BoxName,
        signal: i32,
        kill_after_ms: u32,
        why: &str,
    ) -> io::Result<BoxState> {
        let state = if why.is_empty() {
            self.peek(name)?
        } else {
            Some(self.settle(name, NotStartedCause::Cancelled)?)
        };
        let Some(state) = state else {
            return self.settle(name, NotStartedCause::Asked);
        };
        if !matches!(state.state, Some(State::Running(_))) {
            return Ok(state);
        }
        // The supervisor sends it, so that it reaches a command that is just being started, and the
        // SIGKILL comes also when this process is gone by then.
        let file = self.folder(name).join(format!("signal-{}", random_text(8)));
        write_whole(&file, format!("{signal} {kill_after_ms} {why}").as_bytes())?;
        let until = Instant::now() + Duration::from_secs(1);
        while file.exists() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
        Ok(self.peek(name)?.unwrap_or(state))
    }

    /// Forgets that a name was used.
    pub fn erase(&self, name: &BoxName) -> io::Result<()> {
        match fs::remove_dir_all(self.folder(name)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            removed => removed,
        }
    }

    /// Deletes what is kept of all sendings of an action. The names stay used.
    pub fn forget(&self, repeat_key: &str) -> io::Result<()> {
        for name in self.names()? {
            if name.repeat_key == repeat_key {
                let folder = self.folder(&name);
                fs::write(folder.join("forgotten"), b"")?;
                for file in ["output", "order", "why"] {
                    let _ = fs::remove_file(folder.join(file));
                }
            }
        }
        Ok(())
    }

    /// Ends every command whose key begins with this and deletes all that is kept of it. No name of them is
    /// opened from then on, when `for_good` says so.
    pub fn erase_all(&self, prefix: &str, for_good: bool) -> io::Result<()> {
        if for_good {
            // Before the look at what is there, so that one that is being opened finds it.
            fs::write(self.root.join(format!("{ERASED}{prefix}")), b"")?;
        }
        let its_own = |name: &BoxName| name.repeat_key.starts_with(prefix);
        for name in self.names()?.iter().filter(|name| its_own(name)) {
            let until = Instant::now() + Duration::from_secs(5);
            loop {
                let state = self.settle(name, NotStartedCause::Cancelled)?;
                if !matches!(state.state, Some(State::Running(_))) {
                    break;
                }
                if until <= Instant::now() {
                    return Err(io::Error::other("a command does not end"));
                }
                self.signal(name, Signal::KILL.as_raw(), 0, "")?;
                std::thread::sleep(POLL);
            }
            self.erase(name)?;
        }
        Ok(())
    }

    fn is_erased(&self, repeat_key: &str) -> io::Result<bool> {
        for entry in fs::read_dir(&self.root)? {
            let file = entry?.file_name();
            let prefix = file.to_str().and_then(|name| name.strip_prefix(ERASED));
            if prefix.is_some_and(|prefix| repeat_key.starts_with(prefix)) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Every command that is not forgotten.
    pub fn list(&self) -> io::Result<Vec<BoxState>> {
        let mut states = Vec::new();
        for name in self.names()? {
            if !self.folder(&name).join("forgotten").exists() {
                states.extend(self.peek(&name)?);
            }
        }
        Ok(states)
    }

    fn names(&self) -> io::Result<Vec<BoxName>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let file = entry?.file_name();
            if let Some((key, sending)) = file.to_str().and_then(|name| name.rsplit_once('.'))
                && let Ok(sending) = sending.parse()
            {
                names.push(BoxName {
                    repeat_key: key.to_owned(),
                    sending,
                });
            }
        }
        names.sort_by(|a, b| (&a.repeat_key, a.sending).cmp(&(&b.repeat_key, b.sending)));
        Ok(names)
    }
}

fn read_text(path: &Path) -> io::Result<Option<String>> {
    Ok(read_if_there(path)?.map(|bytes| String::from_utf8_lossy(&bytes).into_owned()))
}

/// Random characters `[a-z0-9]`.
pub fn random_text(length: usize) -> String {
    let mut bytes = vec![0; length];
    if rustix::rand::getrandom(bytes.as_mut_slice(), rustix::rand::GetRandomFlags::empty()).is_err()
    {
        return format!("{:0length$}", now_ms());
    }
    bytes
        .iter()
        .map(|byte| char::from(b"abcdefghijklmnopqrstuvwxyz012345"[usize::from(byte % 32)]))
        .collect()
}

/// Makes the start mark. Only one can: `false` when somebody has.
fn take_mark(folder: &Path, who: &str) -> io::Result<bool> {
    let mine = folder.join(format!("mark-{}", random_text(8)));
    fs::write(&mine, who)?;
    let made = fs::hard_link(&mine, folder.join("mark"));
    fs::remove_file(&mine)?;
    match made {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(false),
        made => made.map(|()| true),
    }
}

/// The supervisor of one command: what `adam-conformance supervise <folder>` does.
pub fn supervise(folder: &Path) -> io::Result<()> {
    rustix::process::setsid()?;
    let order = Order::decode(fs::read(folder.join("order"))?.as_slice())
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    let who = process_identity(std::process::id()).unwrap_or_default();
    write_whole(&folder.join(SUPERVISOR), who.as_bytes())?;
    if order.start_before_ms < now_ms() {
        take_mark(folder, NotStartedCause::Expired.as_str_name())?;
        return Ok(());
    }
    if !Path::new(&order.folder).is_dir() {
        take_mark(folder, NotStartedCause::Folder.as_str_name())?;
        return Ok(());
    }
    if !take_mark(folder, SUPERVISOR)? {
        return Ok(());
    }

    let (mut output, input) = io::pipe()?;
    let mut command = Command::new(order.command.first().map_or("", String::as_str));
    let started = give_nothing_else(&mut command)
        .args(order.command.iter().skip(1))
        .env_clear()
        .envs(&order.environment)
        .current_dir(&order.folder)
        .stdin(Stdio::null())
        .stdout(input.try_clone()?)
        .stderr(input)
        .process_group(0)
        .spawn();
    let mut command = match started {
        Ok(command) => command,
        Err(error) => {
            let state = State::NotStarted(BoxNotStarted {
                cause: NotStartedCause::NoRoom.into(),
                reason: format!("the program could not be started: {error}"),
            });
            return keep(folder, state, 0, 0, "");
        }
    };
    let group = i32::try_from(command.id()).ok().and_then(Pid::from_raw);
    let send = |signal: Signal| {
        if let Some(group) = group {
            // It fails when no process of the group is left.
            let _ = kill_process_group(group, signal);
        }
    };
    rustix::io::ioctl_fionbio(&output, true)?;
    let mut file = OpenOptions::new()
        .append(true)
        .open(folder.join("output"))?;
    let (mut kept, mut dropped, mut why) = (0, 0, String::new());
    let mut kill_at: Option<Instant> = None;
    let mut ended = false;
    loop {
        for (signal, kill_after_ms, reason) in signals(folder)? {
            if ended {
                continue;
            }
            if !reason.is_empty() {
                fs::write(folder.join("why"), &reason)?;
                why = reason;
            }
            if let Some(signal) = Signal::from_named_raw(signal) {
                send(signal);
            }
            if kill_after_ms > 0 {
                kill_at = Some(Instant::now() + Duration::from_millis(kill_after_ms));
            }
        }
        if !ended {
            let status = command.try_wait()?;
            let left = order.max_output_bytes.saturating_sub(kept);
            let (more, lost) = copy(&mut output, &mut file, left)?;
            kept += more;
            dropped += lost;
            if let Some(status) = status {
                let end = State::Ended(process_end(status));
                keep(folder, end, kept, dropped, &why)?;
                ended = true;
            }
        }
        if kill_at.is_some_and(|at| at <= Instant::now()) {
            send(Signal::KILL);
            kill_at = None;
        }
        if ended && kill_at.is_none() {
            return Ok(());
        }
        std::thread::sleep(POLL);
    }
}

/// How a process ended.
pub fn process_end(status: ExitStatus) -> ProcessEnd {
    let how = match (status.code(), status.signal()) {
        (Some(code), _) => How::ExitStatus(code),
        (None, Some(signal)) => How::Signal(signal),
        (None, None) => How::Lost(Lost {}),
    };
    ProcessEnd { how: Some(how) }
}

fn keep(folder: &Path, state: State, kept: u64, dropped: u64, why: &str) -> io::Result<()> {
    let state = BoxState {
        state: Some(state),
        output_bytes: kept,
        dropped_bytes: dropped,
        why: why.to_owned(),
        ..BoxState::default()
    };
    write_whole(&folder.join("state"), &state.encode_to_vec())
}

fn signals(folder: &Path) -> io::Result<Vec<(i32, u64, String)>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with("signal-") || name.ends_with(".new") {
            continue;
        }
        let text = fs::read_to_string(entry.path())?;
        fs::remove_file(entry.path())?;
        let mut parts = text.splitn(3, ' ');
        let mut next = || parts.next().unwrap_or_default().to_owned();
        let (signal, kill_after_ms, why) = (next(), next(), next());
        found.push((
            signal.parse().unwrap_or_default(),
            kill_after_ms.parse().unwrap_or_default(),
            why,
        ));
    }
    Ok(found)
}

/// Copies what is there. Returns the bytes kept and those dropped.
fn copy(from: &mut impl Read, to: &mut File, mut left: u64) -> io::Result<(u64, u64)> {
    let mut buffer = vec![0; 64 * 1024];
    let (mut kept, mut dropped) = (0, 0);
    loop {
        let read = match from.read(&mut buffer) {
            Ok(0) => return Ok((kept, dropped)),
            Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok((kept, dropped)),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            read => read?,
        };
        let take = usize::try_from(left).unwrap_or(usize::MAX).min(read);
        to.write_all(&buffer[..take])?;
        let taken = u64::try_from(take).unwrap_or(0);
        kept += taken;
        left -= taken;
        dropped += u64::try_from(read - take).unwrap_or(0);
    }
}
