//! The folder of one box on the launcher's disk. No box holds it.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Write as _};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use nix::sys::signal::Signal;
use rustix::event::{PollFd, PollFlags, poll};
use rustix::fs::{AtFlags, FileType, FlockOperation, Mode, OFlags};
use rustix::io::Errno;
use rustix::process::{Flock, FlockType, Pid};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{memory, stop};

/// Made once, by a link from one of the two below.
const START_MARK: &str = "start";
/// What the supervisor writes before it links it.
pub(crate) const SUPERVISOR_MARK: &str = "mark-supervisor";
/// What the launcher writes before it links it.
const LAUNCHER_MARK: &str = "mark-launcher";
/// Renamed to [`END`] when it is written.
const END_ROOM: &str = "end-room";
const END: &str = "end";
const WHY: &str = "why";
/// Locked by the supervisor for as long as it lives.
pub(crate) const ALIVE: &str = "alive";
/// Held open by the box; its end says that nothing of the box is left.
pub(crate) const LIFE: &str = "life";
/// Signals, from the launcher to the supervisor.
pub(crate) const CONTROL: &str = "control";
/// What the box's own programs print about a box they cannot make.
pub(crate) const NOTES: &str = "notes";

/// The size of each file that is made in advance. What is written after the box is made has its room on
/// the disk from the start, so that a stop and an end can be written when the disk is full.
const ROOM: usize = 4096;

/// The most bytes of the reason of a signal.
const MOST_WHY: usize = 100;

/// The folder of one box.
#[derive(Clone, Debug)]
pub struct Record {
    path: PathBuf,
}

/// What a caller of a [`Record`] tells apart.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The name was used before.
    #[error("the name was used before")]
    Exists,
    /// The reason of a signal is longer than what is kept.
    #[error("the reason of a signal has {0} bytes, and at most {MOST_WHY} are kept")]
    LongReason(usize),
    /// The disk or the kernel refused.
    #[error("{doing}: {source}")]
    Io {
        /// What was being done.
        doing: &'static str,
        /// Why it failed.
        source: io::Error,
    },
}

fn failed<E: Into<io::Error>>(doing: &'static str) -> impl FnOnce(E) -> RecordError {
    move |source| RecordError::Io {
        doing,
        source: source.into(),
    }
}

/// Why a program did not start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Cause {
    /// None of the others; the reason says it.
    Other,
    /// Someone asked before the supervisor had made the mark.
    Asked,
    /// A stop came before the mark.
    Cancelled,
    /// It was too late to start.
    Expired,
    /// The folder it starts in cannot be entered.
    Folder,
    /// No process, memory or disk for it.
    NoRoom,
}

/// The end of a program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum End {
    /// Nobody saw the end.
    Lost,
    /// It ended with this status.
    Exited(i32),
    /// It was ended by this signal.
    Signalled(i32),
}

/// How far a box is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Nobody has made the start mark, so the program may still start.
    Waiting,
    /// The supervisor made the mark and lives.
    Running,
    /// The program started and does not run any more.
    Ended {
        /// How it ended.
        end: End,
        /// How many bytes of its output were not kept.
        dropped: u64,
    },
    /// The program did not start and never will.
    NotStarted {
        /// Why.
        cause: Cause,
        /// The same in words.
        reason: String,
    },
}

/// What is known of a box.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// How far it is.
    pub status: Status,
    /// The reason given with the last signal that came before the end.
    pub why: String,
}

impl State {
    fn lost(why: String) -> Self {
        Self {
            status: Status::Ended {
                end: End::Lost,
                dropped: 0,
            },
            why,
        }
    }
}

/// The content of the start mark.
#[derive(Serialize, Deserialize)]
pub(crate) enum Mark {
    /// The supervisor starts the program. Only behind this mark does it start.
    Start,
    /// The supervisor made the mark to say why it starts nothing.
    Refused(Cause, String),
    /// The launcher took the mark, so that the program never starts.
    Settled(Cause, String),
}

/// The content of the end.
#[derive(Serialize, Deserialize)]
pub(crate) enum Ending {
    /// The program could not be started although the mark was made.
    NotStarted {
        cause: Cause,
        reason: String,
        why: String,
    },
    /// The program ran.
    Ran { end: End, dropped: u64, why: String },
}

/// One line of the control pipe.
#[derive(Serialize, Deserialize)]
pub(crate) struct SignalOrder {
    pub(crate) signal: i32,
    pub(crate) kill_after_ms: u32,
    pub(crate) why: String,
}

/// Why a file of a record was not read.
enum Unread {
    /// It is not what was written: it was changed or the disk has lost it.
    Broken,
    Failed(RecordError),
}

impl Record {
    /// The record in a folder. It need not exist.
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// The folder.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Makes the record and brings it to the disk.
    pub fn make(path: impl Into<PathBuf>) -> Result<Self, RecordError> {
        let record = Self::at(path);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&record.path)
            .map_err(|error| {
                if error.kind() == ErrorKind::AlreadyExists {
                    RecordError::Exists
                } else {
                    failed("take the name of a box")(error)
                }
            })?;
        if let Err(error) = record.fill() {
            // A name without its room is no use, and nothing was started under it.
            let _ = std::fs::remove_dir_all(&record.path);
            return Err(failed("make the folder of a box")(error));
        }
        Ok(record)
    }

    fn fill(&self) -> io::Result<()> {
        for name in [SUPERVISOR_MARK, LAUNCHER_MARK, END_ROOM, WHY] {
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(self.path.join(name))?;
            write_room(&file, &[])?;
        }
        for name in [LIFE, CONTROL] {
            rustix::fs::mknodat(
                rustix::fs::CWD,
                self.path.join(name),
                FileType::Fifo,
                Mode::RUSR | Mode::WUSR,
                0,
            )?;
        }
        File::open(&self.path)?.sync_all()?;
        match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => File::open(parent)?.sync_all(),
            _ => File::open(".")?.sync_all(),
        }
    }

    /// Makes whole a record whose making a crash cut short. Nothing can have been started from it.
    pub fn repair(&self) -> Result<(), RecordError> {
        // The control pipe is made last.
        if self.path.join(CONTROL).exists() {
            return Ok(());
        }
        let clear = || -> io::Result<()> {
            for entry in std::fs::read_dir(&self.path)? {
                std::fs::remove_file(entry?.path())?;
            }
            self.fill()
        };
        clear().map_err(failed("repair the folder of a box"))
    }

    /// Reads what is known of the box and changes nothing. Of a record that is broken nobody can tell
    /// what became of the program, which may have run.
    pub fn state(&self) -> Result<State, RecordError> {
        match self.read_state() {
            Ok(state) => Ok(state),
            Err(Unread::Broken) => Ok(State::lost(String::new())),
            Err(Unread::Failed(error)) => Err(error),
        }
    }

    fn read_state(&self) -> Result<State, Unread> {
        if let Some(state) = self.ended()? {
            return Ok(state);
        }
        let mark = self.read::<Mark>(START_MARK)?;
        let why = self.read::<String>(WHY)?.unwrap_or_default();
        match mark {
            None => {
                return Ok(State {
                    status: Status::Waiting,
                    why,
                });
            }
            Some(Mark::Refused(cause, reason) | Mark::Settled(cause, reason)) => {
                return Ok(State {
                    status: Status::NotStarted { cause, reason },
                    why,
                });
            }
            Some(Mark::Start) => {}
        }
        if self.supervisor().map_err(Unread::Failed)?.is_some() {
            return Ok(State {
                status: Status::Running,
                why,
            });
        }
        // The supervisor may have ended after the first look at its last word.
        Ok(self.ended()?.unwrap_or_else(|| State::lost(why)))
    }

    fn ended(&self) -> Result<Option<State>, Unread> {
        Ok(self.read::<Ending>(END)?.map(|ending| match ending {
            Ending::NotStarted { cause, reason, why } => State {
                status: Status::NotStarted { cause, reason },
                why,
            },
            Ending::Ran { end, dropped, why } => State {
                status: Status::Ended { end, dropped },
                why,
            },
        }))
    }

    /// A file that is not there or holds only its room reads as nothing.
    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, Unread> {
        let content = match std::fs::read(self.path.join(name)) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Unread::Failed(failed("read the record of a box")(error))),
        };
        let content = content.trim_ascii();
        if content.is_empty() {
            return Ok(None);
        }
        serde_json::from_slice(content)
            .map(Some)
            .map_err(|_| Unread::Broken)
    }

    /// Makes the start mark if it is free, so that the program can never start, and returns the state
    /// after that. Calls for one record do not run at the same time.
    pub fn settle(&self, cause: Cause, reason: &str) -> Result<State, RecordError> {
        let state = self.state()?;
        if state.status != Status::Waiting {
            return Ok(state);
        }
        let folder = File::open(&self.path).map_err(failed("open the folder of a box"))?;
        stop::at("settle.before");
        make_mark(
            folder.as_fd(),
            LAUNCHER_MARK,
            &Mark::Settled(cause, shortened(reason)),
        )
        .map_err(failed("make the start mark"))?;
        stop::at("settle.after");
        self.state()
    }

    /// Sends a signal to all processes in the box, and `SIGKILL` to what is left after `kill_after`
    /// when that is not zero. The supervisor keeps that time, so it outlives the launcher. A `why` is
    /// on the disk before the signal. The program gets a signal that comes between the mark and its
    /// start as soon as it is there.
    pub fn signal(
        &self,
        signal: Signal,
        kill_after: Duration,
        why: &str,
    ) -> Result<(), RecordError> {
        if why.len() > MOST_WHY {
            return Err(RecordError::LongReason(why.len()));
        }
        if !why.is_empty() {
            stop::at("why.before");
            let write = || -> io::Result<()> {
                let file = OpenOptions::new().write(true).open(self.path.join(WHY))?;
                write_room(&file, &serde_json::to_vec(why)?)
            };
            write().map_err(failed("write why a box is signalled"))?;
            stop::at("why.after");
        }
        let send = || -> io::Result<()> {
            let mut line = serde_json::to_vec(&SignalOrder {
                signal: signal as i32,
                kill_after_ms: u32::try_from(kill_after.as_millis()).unwrap_or(u32::MAX),
                why: why.to_owned(),
            })?;
            line.push(b'\n');
            // Without a reader the box has ended, and there is nothing to signal.
            let pipe = OpenOptions::new()
                .write(true)
                .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
                .open(self.path.join(CONTROL));
            let mut pipe = match pipe {
                Ok(pipe) => pipe,
                Err(error) if error.raw_os_error() == Some(Errno::NXIO.raw_os_error()) => {
                    return Ok(());
                }
                Err(error) => return Err(error),
            };
            match pipe.write_all(&line) {
                Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
                written => written,
            }
        };
        send().map_err(failed("signal a box"))
    }

    /// Calls `changed` after each change of the box and returns when nothing of the box is left.
    pub fn follow(&self, changed: impl FnMut()) -> Result<(), RecordError> {
        let life = self.open_life().map_err(failed("follow a box"))?;
        self.follow_open(&life, changed)
    }

    /// The end of the life pipe that is read, which does not wait for a writer.
    pub(crate) fn open_life(&self) -> io::Result<File> {
        OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits().cast_signed())
            .open(self.path.join(LIFE))
    }

    pub(crate) fn follow_open(
        &self,
        life: &File,
        mut changed: impl FnMut(),
    ) -> Result<(), RecordError> {
        let watch = || self.supervisor().ok().flatten().and_then(memory::Watch::of);
        let mut memory = watch();
        let mut marks = [0; 16];
        let failure = loop {
            match rustix::io::read(life, &mut marks) {
                Ok(0) => break None,
                Ok(_) => {
                    memory = memory.or_else(watch);
                    changed();
                }
                Err(Errno::AGAIN) => {
                    let mut wait = [PollFd::new(life, PollFlags::IN)];
                    match poll(&mut wait, None) {
                        Ok(_) | Err(Errno::INTR) => {}
                        Err(error) => break Some(error),
                    }
                }
                Err(Errno::INTR) => {}
                Err(error) => break Some(error),
            }
        };
        let killed = memory.is_some_and(memory::Watch::end);
        match failure {
            Some(error) => Err(failed("follow a box")(error)),
            None if killed => self.end_for_memory(),
            None => Ok(()),
        }
    }

    /// Writes the end of a box in which the kernel ended a process for want of memory, when the
    /// supervisor could not since it was ended too. All that was left in the box got this signal then.
    fn end_for_memory(&self) -> Result<(), RecordError> {
        let state = self.state()?;
        if !matches!(state.status, Status::Ended { end: End::Lost, .. }) {
            return Ok(());
        }
        let folder = File::open(&self.path).map_err(failed("open the folder of a box"))?;
        write_end(
            folder.as_fd(),
            &Ending::Ran {
                end: End::Signalled(Signal::SIGKILL as i32),
                dropped: 0,
                why: state.why,
            },
        )
        .map_err(failed("write the end of a box"))
    }

    /// The end of what the programs that make a box printed.
    pub fn notes(&self) -> String {
        let content = std::fs::read(self.path.join(NOTES)).unwrap_or_default();
        let last = &content[content.len().saturating_sub(500)..];
        String::from_utf8_lossy(last).trim().to_owned()
    }

    /// The process that holds the lock of the box's supervisor, `None` when none does.
    pub fn supervisor(&self) -> Result<Option<Pid>, RecordError> {
        let file = match OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.path.join(ALIVE))
        {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed("look for a box's supervisor")(error)),
        };
        let lock = rustix::process::fcntl_getlk(&file, &Flock::from(FlockType::WriteLock))
            .map_err(failed("look for a box's supervisor"))?;
        Ok(lock.and_then(|lock| lock.pid))
    }

    /// Ends a box at once with all its processes, also when its supervisor does not answer.
    pub fn kill(&self) -> Result<(), RecordError> {
        let Some(supervisor) = self.supervisor()? else {
            return Ok(());
        };
        let process =
            match rustix::process::pidfd_open(supervisor, rustix::process::PidfdFlags::empty()) {
                Ok(process) => process,
                Err(Errno::SRCH) => return Ok(()),
                Err(error) => return Err(failed("find a box's supervisor")(error)),
            };
        // The number may have gone to another process before it was opened.
        if self.supervisor()? != Some(supervisor) {
            return Ok(());
        }
        match rustix::process::pidfd_send_signal(&process, rustix::process::Signal::KILL) {
            Ok(()) | Err(Errno::SRCH) => Ok(()),
            Err(error) => Err(failed("end a box")(error)),
        }
    }
}

/// Makes the start mark from the file of its maker. It reports whether this call made it.
pub(crate) fn make_mark(folder: BorrowedFd<'_>, from: &str, mark: &Mark) -> io::Result<bool> {
    let mark = match mark {
        Mark::Start => Mark::Start,
        Mark::Refused(cause, reason) => Mark::Refused(*cause, shortened(reason)),
        Mark::Settled(cause, reason) => Mark::Settled(*cause, shortened(reason)),
    };
    fill_at(folder, from, &serde_json::to_vec(&mark)?)?;
    match rustix::fs::linkat(folder, from, folder, START_MARK, AtFlags::empty()) {
        Ok(()) => {
            rustix::fs::fsync(folder)?;
            Ok(true)
        }
        Err(Errno::EXIST) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// Takes the lock that says a supervisor is there, for as long as the file is open.
pub(crate) fn hold_alive(folder: BorrowedFd<'_>) -> io::Result<File> {
    let file = File::from(rustix::fs::openat(
        folder,
        ALIVE,
        OFlags::RDWR | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::RUSR | Mode::WUSR,
    )?);
    rustix::fs::fcntl_lock(&file, FlockOperation::NonBlockingLockExclusive)?;
    Ok(file)
}

/// Writes the end, whole or not at all.
pub(crate) fn write_end(folder: BorrowedFd<'_>, ending: &Ending) -> io::Result<()> {
    let ending = match ending {
        Ending::NotStarted { cause, reason, why } => &Ending::NotStarted {
            cause: *cause,
            reason: shortened(reason),
            why: shortened(why),
        },
        Ending::Ran { .. } => ending,
    };
    fill_at(folder, END_ROOM, &serde_json::to_vec(ending)?)?;
    rustix::fs::renameat(folder, END_ROOM, folder, END)?;
    Ok(rustix::fs::fsync(folder)?)
}

fn fill_at(folder: BorrowedFd<'_>, name: &str, content: &[u8]) -> io::Result<()> {
    let file = rustix::fs::openat(
        folder,
        name,
        OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    write_room(&File::from(file), content)
}

/// Writes `content`, fills the room behind it with spaces and brings it to the disk.
fn write_room(file: &File, content: &[u8]) -> io::Result<()> {
    if content.len() > ROOM {
        return Err(io::Error::other(format!(
            "{} bytes do not fit in {ROOM}",
            content.len()
        )));
    }
    let mut room = [b' '; ROOM];
    room[..content.len()].copy_from_slice(content);
    file.write_all_at(&room, 0)?;
    file.sync_all()
}

/// Keeps a sentence within the room of a file, also when each byte of it is escaped.
pub(crate) fn shortened(sentence: &str) -> String {
    const MOST: usize = 500;
    sentence[..sentence.floor_char_boundary(MOST)].to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::fd::AsFd as _;

    use super::{Cause, Ending, Mark, Record, SUPERVISOR_MARK, Status, make_mark, write_end};

    #[test]
    fn a_long_reason_of_a_supervisor_is_shortened_and_written()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        // Each byte of it takes six when it is written.
        let long = "\u{1}".repeat(5000);

        let refused = Record::make(folder.path().join("refused"))?;
        let opened = File::open(refused.path())?;
        let mark = Mark::Refused(Cause::Other, long.clone());
        assert!(make_mark(opened.as_fd(), SUPERVISOR_MARK, &mark)?);
        let Status::NotStarted { reason, .. } = refused.state()?.status else {
            return Err("the mark says that nothing started".into());
        };
        assert_eq!(reason.len(), 500);

        let ended = Record::make(folder.path().join("ended"))?;
        let opened = File::open(ended.path())?;
        assert!(make_mark(opened.as_fd(), SUPERVISOR_MARK, &Mark::Start)?);
        write_end(
            opened.as_fd(),
            &Ending::NotStarted {
                cause: Cause::Other,
                reason: long.clone(),
                why: String::new(),
            },
        )?;
        let Status::NotStarted { reason, .. } = ended.state()?.status else {
            return Err("the end says that nothing started".into());
        };
        assert_eq!(reason.len(), 500);
        Ok(())
    }
}
