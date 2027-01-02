//! The program of a box's first process.
//!
//! It has one thread, and must keep to one: the kernel gives the first process of a namespace only the
//! signals from inside it that it has a handler for, and holds that for a signal that is blocked only
//! while no other thread of the process takes it.

use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use nix::spawn::{PosixSpawnFileActions, posix_spawn};
use nix::sys::signal::Signal;
use nix::unistd::Pid;
use rustix::fs::{Mode, OFlags, fcntl_getfl, fcntl_setfl};
use rustix::io::Errno;
use rustix::pipe::{PipeFlags, pipe_with};
use rustix::process::{DumpableBehavior, Resource, Rlimit, WaitOptions};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::unix::pipe;
use tokio::net::{TcpListener, TcpStream, UnixStream};
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{Instant, sleep_until};

use crate::maker::{boot_time, own_session, runs};
use crate::record::{
    Cause, End, Ending, Mark, SUPERVISOR_MARK, SignalOrder, hold_alive, make_mark, shortened,
    write_end,
};
use crate::{PROXY_ADDRESS, stop, sys};

/// The first descriptor of what the launcher passes: the order, then the record, the life pipe and
/// the control pipe.
pub(crate) const FIRST_PASSED: usize = 3;
const ORDER: RawFd = 3;
const RECORD: RawFd = 4;
/// After the fixed ones come the files for the program, the output if any, and the held files.
const FIRST_FREE: usize = 7;
/// How long after a connection could not be taken the next one is looked for.
const ACCEPT_AGAIN: Duration = Duration::from_millis(50);

/// What the launcher tells a supervisor.
#[derive(Serialize, Deserialize)]
pub(crate) struct Order {
    pub(crate) command: Vec<String>,
    pub(crate) environment: Vec<String>,
    pub(crate) directory: String,
    /// A time of the clock that counts on while the machine sleeps.
    pub(crate) start_by: Option<i64>,
    pub(crate) inherit: usize,
    /// Set when there is an output.
    pub(crate) max_output: Option<u64>,
    pub(crate) gateway: Option<String>,
    pub(crate) held: usize,
    /// The box has a limit on its memory.
    pub(crate) limited: bool,
}

/// The program of a box's first process, on the verb [`VERB`](crate::VERB). Returns the exit status.
pub fn supervise() -> i32 {
    match supervised() {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(io::stderr(), "the supervisor of a box: {error}");
            1
        }
    }
}

fn supervised() -> io::Result<()> {
    // Before `alone`, after which this process cannot open it any more.
    let score = OpenOptions::new()
        .read(true)
        .write(true)
        .open("/proc/self/oom_score_adj")?;
    let open_files = alone()?;
    let (order, files) = take_order()?;
    // One thread: see the head of this module.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve(order, files, score, open_files))
}

/// Keeps the memory and descriptors of a namespace's first process, such as a box's supervisor, from
/// the programs that it starts, which run as the same user, and its own limits and signals in order. It fails in any other process. Returns
/// the limit on open files as it was, which the program gets.
pub fn alone() -> io::Result<Rlimit> {
    rustix::process::set_dumpable_behavior(DumpableBehavior::NotDumpable)?;
    if std::process::id() != 1 {
        return Err(io::Error::other("it is not the first process of a box"));
    }
    let none = Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    rustix::process::setrlimit(Resource::Core, none)?;
    rustix::process::umask(Mode::WGRP | Mode::WOTH);
    // The first process takes no signal from its box only where the signal has its default, so the
    // two that the standard library handles get it back.
    for handled in [Signal::SIGSEGV, Signal::SIGBUS] {
        sys::set_default(handled)?;
    }
    // Each connection to the gateway takes two of this process's files, and how many a box holds is
    // not to end at the soft limit that it started with.
    let open_files = rustix::process::getrlimit(Resource::Nofile);
    let raised = Rlimit {
        current: open_files.maximum,
        maximum: open_files.maximum,
    };
    rustix::process::setrlimit(Resource::Nofile, raised)?;
    Ok(open_files)
}

/// The files of a supervisor, by what they are.
struct Files {
    record: OwnedFd,
    life: File,
    control: OwnedFd,
    inherit: Vec<OwnedFd>,
    output: Option<File>,
    /// Kept open for as long as the box lives.
    held: Vec<OwnedFd>,
}

fn take_order() -> io::Result<(Order, Files)> {
    // Taken before anything else is opened, so the number is the launcher's.
    let mut from = File::from(sys::take_inherited(ORDER)?);
    let mut content = Vec::new();
    from.read_to_end(&mut content)?;
    let order: Order = serde_json::from_slice(&content)?;
    let last = FIRST_FREE + order.inherit + usize::from(order.max_output.is_some()) + order.held;
    close_from(RawFd::try_from(last).map_err(io::Error::other)?)?;
    sys::close_on_exec_from(3)?;
    drop(from);
    let mut numbers = RECORD..;
    let mut take = || {
        let number = numbers.next().unwrap_or(RawFd::MAX);
        sys::take_inherited(number)
    };
    let record = take()?;
    let life = File::from(take()?);
    let control = take()?;
    let inherit = (0..order.inherit)
        .map(|_| take())
        .collect::<Result<_, _>>()?;
    let output = order
        .max_output
        .map(|_| take())
        .transpose()?
        .map(File::from);
    let held = (0..order.held).map(|_| take()).collect::<Result<_, _>>()?;
    let files = Files {
        record,
        life,
        control,
        inherit,
        output,
        held,
    };
    Ok((order, files))
}

/// Closes what came from the programs that made the box: what an exec does not close. All that this
/// program opened itself is closed by one, and is left alone.
fn close_from(first: RawFd) -> io::Result<()> {
    let numbers = std::fs::read_dir("/proc/self/fd")?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().parse::<RawFd>().ok()))
        .collect::<io::Result<Vec<_>>>()?;
    for number in numbers.into_iter().flatten() {
        // The folder that was just read is gone.
        if number >= first && sys::stays_open(number) {
            sys::close_inherited(number)?;
        }
    }
    Ok(())
}

async fn serve(order: Order, files: Files, score: File, open_files: Rlimit) -> io::Result<()> {
    let record = files.record.as_fd();
    let _alive = hold_alive(record)?;
    stop::watch(Path::new(&format!("/proc/self/fd/{RECORD}")));

    let refuse = |cause: Cause, reason: &str| -> io::Result<()> {
        stop::at("supervisor-refusal.before");
        let mark = Mark::Refused(cause, shortened(reason));
        make_mark(record, SUPERVISOR_MARK, &mark)?;
        stop::at("supervisor-refusal.after");
        Ok(())
    };
    // Before the program, so that the first of its connections is answered.
    if let Some(gateway) = &order.gateway {
        match TcpListener::bind(PROXY_ADDRESS).await {
            Ok(listener) => drop(tokio::spawn(forward(listener, gateway.as_str().into()))),
            Err(error) => {
                return refuse(Cause::Other, &format!("the way to the gateway: {error}"));
            }
        }
    }
    if let Err(error) = std::env::set_current_dir(&order.directory) {
        let reason = format!("the folder cannot be entered: {error}");
        return refuse(Cause::Folder, &reason);
    }
    stop::at("supervisor-start-mark.before");
    if order
        .start_by
        .is_some_and(|start_by| boot_time() > start_by)
    {
        return refuse(Cause::Expired, "the time to start was over");
    }
    if !make_mark(record, SUPERVISOR_MARK, &Mark::Start)? {
        return Ok(());
    }
    stop::at("supervisor-start-mark.after");
    let score = order.limited.then_some(score);
    run(&order, files, score, open_files).await
}

/// Passes each connection of `listener` on to the Unix socket at `path`, for as long as the box lives.
async fn forward(listener: TcpListener, path: Arc<str>) {
    loop {
        match listener.accept().await {
            Ok((connection, _)) => drop(tokio::spawn(join(connection, Arc::clone(&path)))),
            // A want of files or memory passes, and one connection that broke off says nothing of
            // the next.
            Err(_) => tokio::time::sleep(ACCEPT_AGAIN).await,
        }
    }
}

async fn join(mut near: TcpStream, path: Arc<str>) {
    let Ok(mut far) = UnixStream::connect(&*path).await else {
        return;
    };
    let (mut from_near, mut to_near) = near.split();
    let (mut from_far, mut to_far) = far.split();
    // Either side may break off. The other then sees the end of what it reads.
    tokio::join!(
        async {
            let _ = tokio::io::copy(&mut from_near, &mut to_far).await;
            let _ = to_far.shutdown().await;
        },
        async {
            let _ = tokio::io::copy(&mut from_far, &mut to_near).await;
            let _ = to_near.shutdown().await;
        },
    );
}

/// The output of the program, of which the first bytes are kept and the others counted.
struct Output {
    from: pipe::Receiver,
    to: File,
    room: u64,
    dropped: u64,
    /// Nobody can write any more.
    over: bool,
}

impl Output {
    fn take(&mut self, bytes: &[u8]) {
        let most = usize::try_from(self.room).unwrap_or(usize::MAX);
        let mut left = &bytes[..bytes.len().min(most)];
        let mut written = 0;
        // What a full disk does not take is dropped, so that the program is not held up.
        while !left.is_empty() {
            match self.to.write(left) {
                Ok(0) => break,
                Ok(count) => {
                    written += count;
                    left = &left[count..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        self.room -= written as u64;
        self.dropped += (bytes.len() - written) as u64;
    }

    /// Takes what is still in the pipe when the processes of the box are gone. One outside may have
    /// the other end too, handed to it over a socket, and what it writes from now on does not count.
    fn finish(&mut self) -> io::Result<()> {
        let mut left = rustix::io::ioctl_fionread(&self.from)?;
        let mut bytes = [0; 64 * 1024];
        while left > 0 {
            let most = usize::try_from(left).map_or(bytes.len(), |left| left.min(bytes.len()));
            // Whoever has the other end outside may have this one too, and take what was counted.
            match rustix::io::read(&self.from, &mut bytes[..most]) {
                Ok(0) | Err(Errno::AGAIN) => break,
                Ok(count) => {
                    self.take(&bytes[..count]);
                    left -= count as u64;
                }
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

/// Reads from the output while there is one, and never returns otherwise.
async fn read_output(output: Option<&mut Output>, bytes: &mut [u8]) -> usize {
    match output {
        Some(output) if !output.over => output.from.read(bytes).await.unwrap_or(0),
        _ => std::future::pending().await,
    }
}

/// Finds a program as a shell would, in the environment it gets.
fn look_up(name: &str, environment: &[String]) -> io::Result<PathBuf> {
    if name.contains('/') {
        return Ok(name.into());
    }
    let path = environment
        .iter()
        .rev()
        .find_map(|entry| entry.strip_prefix("PATH="))
        .unwrap_or_default();
    path.split(':')
        .filter(|_| !path.is_empty())
        .map(|folder| Path::new(if folder.is_empty() { "." } else { folder }).join(name))
        .find(|found| runs(found))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("exec: {name:?}: executable file not found in $PATH"),
            )
        })
}

/// Starts the program in a session of its own, with `files` as its descriptors from 0 on and with
/// `open_files` as its limit on them.
fn start(
    order: &Order,
    path: &Path,
    files: &[BorrowedFd<'_>],
    open_files: Rlimit,
) -> io::Result<Pid> {
    let text = |bytes: &[u8]| CString::new(bytes).map_err(io::Error::other);
    let path = text(path.as_os_str().as_bytes())?;
    let words = |words: &[String]| {
        words
            .iter()
            .map(|word| text(word.as_bytes()))
            .collect::<io::Result<Vec<_>>>()
    };
    let (command, environment) = (words(&order.command)?, words(&order.environment)?);
    // Duplicates above all the numbers that they go to, so that none is lost under another.
    let above = RawFd::try_from(files.len().max(3)).map_err(io::Error::other)?;
    let duplicates = files
        .iter()
        .map(|file| rustix::io::fcntl_dupfd_cloexec(file, above))
        .collect::<Result<Vec<_>, _>>()?;
    let mut actions = PosixSpawnFileActions::init()?;
    for (number, file) in (0..).zip(&duplicates) {
        actions.add_dup2(file.as_raw_fd(), number)?;
    }
    // Of the supervisor's own first three, the program gets none that it was not given.
    for number in (0..3).skip(files.len()) {
        actions.add_close(number)?;
    }
    let session = own_session()?;
    // A program starts with the limits of the one that starts it. The files that are open already
    // stay open under a lower one.
    let raised = rustix::process::getrlimit(Resource::Nofile);
    rustix::process::setrlimit(Resource::Nofile, open_files)?;
    let started = posix_spawn(path.as_c_str(), &actions, &session, &command, &environment);
    rustix::process::setrlimit(Resource::Nofile, raised)?;
    Ok(started?)
}

/// Starts a program that the kernel ends before this process when their box is out of memory, so that
/// somebody is left to tell the end. `score` is this process's own, which a child starts with.
fn start_first_to_end(score: &File, start: impl FnOnce() -> io::Result<Pid>) -> io::Result<Pid> {
    let mut own = [0; 16];
    let length = score.read_at(&mut own, 0)?;
    score.write_all_at(b"1000", 0)?;
    let started = start();
    if let Err(error) = score.write_all_at(&own[..length], 0) {
        let _ = writeln!(
            io::stderr(),
            "the supervisor may end before its programs: {error}"
        );
    }
    started
}

/// Ends every process of the namespace but the first, which calls it.
pub fn end_all() -> io::Result<()> {
    loop {
        match sys::signal_all(Signal::SIGKILL as i32) {
            Err(error) if error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) => {
                return Ok(());
            }
            _ => {}
        }
        match rustix::process::wait(WaitOptions::empty()) {
            Err(Errno::CHILD) => return Ok(()),
            Ok(_) | Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

/// Reaps all that has ended in the box, and returns the end of the program once it is among them.
fn reap(program: Pid) -> io::Result<Option<End>> {
    loop {
        match rustix::process::wait(WaitOptions::NOHANG) {
            Ok(Some((process, status))) if process.as_raw_nonzero().get() == program.as_raw() => {
                let end = status.terminating_signal().map_or_else(
                    || End::Exited(status.exit_status().unwrap_or_default()),
                    End::Signalled,
                );
                return Ok(Some(end));
            }
            Ok(Some(_)) | Err(Errno::INTR) => {}
            Ok(None) => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    }
}

/// Runs the program to its end, which it writes in the record.
async fn run(
    order: &Order,
    files: Files,
    score: Option<File>,
    open_files: Rlimit,
) -> io::Result<()> {
    let Files {
        record,
        mut life,
        control,
        inherit,
        output,
        held,
    } = files;
    let not_started = |cause: Cause, reason: String| {
        let ending = Ending::NotStarted {
            cause,
            reason: shortened(&reason),
            why: String::new(),
        };
        write_end(record.as_fd(), &ending)
    };
    let mut kept = None;
    let mut end = None;
    if let (Some(to), Some(room)) = (output, order.max_output) {
        let ends = || -> io::Result<(pipe::Receiver, OwnedFd)> {
            let (from, end) = pipe_with(PipeFlags::CLOEXEC)?;
            fcntl_setfl(&from, fcntl_getfl(&from)? | OFlags::NONBLOCK)?;
            Ok((pipe::Receiver::from_owned_fd(from)?, end))
        };
        match ends() {
            Ok((from, write)) => {
                end = Some(write);
                kept = Some(Output {
                    from,
                    to,
                    room,
                    dropped: 0,
                    over: false,
                });
            }
            Err(error) => return not_started(Cause::NoRoom, error.to_string()),
        }
    }
    let name = order.command.first().map_or("", String::as_str);
    let path = match look_up(name, &order.environment) {
        Ok(path) => path,
        Err(error) => return not_started(Cause::Other, error.to_string()),
    };
    // Before the program, so that no end of it is missed.
    let mut children = signal(SignalKind::child())?;
    let mut numbers: Vec<BorrowedFd<'_>> = inherit.iter().map(AsFd::as_fd).collect();
    if let Some(end) = &end {
        numbers.extend([end.as_fd(), end.as_fd()]);
    }
    let spawn = || start(order, &path, &numbers, open_files);
    let program = match &score {
        Some(score) => start_first_to_end(score, spawn),
        None => spawn(),
    };
    let program = match program {
        Ok(program) => program,
        Err(error) => {
            let cause = match error.raw_os_error() {
                Some(libc::ENOMEM | libc::EAGAIN | libc::ENOSPC) => Cause::NoRoom,
                _ => Cause::Other,
            };
            return not_started(cause, format!("start {name}: {error}"));
        }
    };
    drop(numbers);
    drop(inherit);
    drop(end);
    stop::at("supervisor-command.after");
    // A launcher that is not there reads it later.
    let _ = life.write_all(b"s");

    fcntl_setfl(&control, fcntl_getfl(&control)? | OFlags::NONBLOCK)?;
    let mut orders = BufReader::new(pipe::Receiver::from_owned_fd(control)?).lines();
    let mut orders_over = false;
    let mut why = String::new();
    let mut kill_at: Option<Instant> = None;
    let mut bytes = vec![0; 64 * 1024];
    let ended = loop {
        if let Some(ended) = reap(program)? {
            break ended;
        }
        tokio::select! {
            _ = children.recv() => {}
            count = read_output(kept.as_mut(), &mut bytes) => {
                if let Some(kept) = &mut kept {
                    kept.over = count == 0;
                    kept.take(&bytes[..count]);
                }
            }
            line = orders.next_line(), if !orders_over => match line {
                Ok(Some(line)) => {
                    let Ok(order) = serde_json::from_str::<SignalOrder>(&line) else {
                        let _ = writeln!(io::stderr(), "a signal that is none: {line}");
                        continue;
                    };
                    if !order.why.is_empty() {
                        why = order.why;
                    }
                    // Every process but this one. There is none when all have just ended.
                    let _ = sys::signal_all(order.signal);
                    if order.kill_after_ms != 0 {
                        let at = Instant::now()
                            + Duration::from_millis(order.kill_after_ms.into());
                        kill_at = Some(kill_at.map_or(at, |before| before.min(at)));
                    }
                }
                Ok(None) | Err(_) => orders_over = true,
            },
            () = sleep_until(kill_at.unwrap_or_else(Instant::now)), if kill_at.is_some() => {
                let _ = sys::signal_all(Signal::SIGKILL as i32);
                kill_at = None;
            }
        }
    };
    end_all()?;
    let mut dropped = 0;
    if let Some(mut kept) = kept {
        kept.finish()?;
        stop::at("supervisor-output.before");
        // The end is known all the same, and is told.
        if let Err(error) = kept.to.sync_all() {
            let _ = writeln!(
                io::stderr(),
                "the output may not be whole on the disk: {error}"
            );
        }
        stop::at("supervisor-output.after");
        dropped = kept.dropped;
    }
    stop::at("supervisor-end.before");
    let ending = Ending::Ran {
        end: ended,
        dropped,
        why,
    };
    write_end(record.as_fd(), &ending)?;
    stop::at("supervisor-end.after");
    // Open until the end is written.
    drop(held);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finish_takes_what_is_left_although_another_may_still_write() -> io::Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let _inside = runtime.enter();
        let (from, to) = pipe_with(PipeFlags::CLOEXEC)?;
        fcntl_setfl(&from, OFlags::NONBLOCK)?;
        let file = File::from(crate::memory(b"")?);
        let mut output = Output {
            from: pipe::Receiver::from_owned_fd(from)?,
            to: file.try_clone()?,
            room: 3,
            dropped: 0,
            over: false,
        };
        // The other end stays open.
        rustix::io::write(to.as_fd(), b"left")?;
        output.finish()?;
        let mut kept = [0; 8];
        let length = file.read_at(&mut kept, 0)?;
        assert_eq!(&kept[..length], b"lef");
        assert_eq!(output.dropped, 1);
        Ok(())
    }
}
