//! `adam-core`, the core of one body (`docs/architecture/plugins.md`).

use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use rustix::fs::FileType;
use rustix::io::FdFlags;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

const USAGE: &str =
    "usage: adam-core --dir <body folder> [--parent-fd <number>] [--keep-for <seconds>]";

struct Arguments {
    dir: PathBuf,
    parent: Option<RawFd>,
    keep_for: Option<Duration>,
}

fn arguments(mut given: impl Iterator<Item = String>) -> Option<Arguments> {
    let mut dir = None;
    let mut parent = None;
    let mut keep_for = None;
    while let Some(flag) = given.next() {
        match flag.as_str() {
            "--dir" => dir = Some(PathBuf::from(given.next()?)),
            "--parent-fd" => parent = Some(given.next()?.parse().ok().filter(|fd| *fd > 2)?),
            "--keep-for" => {
                let seconds = given.next()?.parse().ok().filter(|seconds| *seconds > 0)?;
                keep_for = Some(Duration::from_secs(seconds));
            }
            _ => return None,
        }
    }
    Some(Arguments {
        dir: dir?,
        parent,
        keep_for,
    })
}

/// Takes the reading end of the pipe the parent holds. No program the core starts inherits it.
#[expect(
    unsafe_code,
    reason = "a number inherited from the parent has no safe owner"
)]
fn parent_pipe(number: RawFd) -> io::Result<File> {
    // SAFETY: the number is only looked at here. The kernel answers EBADF when nothing is open there.
    let file = unsafe { BorrowedFd::borrow_raw(number) };
    let flags = rustix::io::fcntl_getfd(file)?;
    let kind = FileType::from_raw_mode(rustix::fs::fstat(file)?.st_mode);
    // What closes when a program is started was opened by this process, and has an owner.
    if flags.contains(FdFlags::CLOEXEC) || kind != FileType::Fifo {
        return Err(io::Error::other("it is not an inherited pipe"));
    }
    // SAFETY: it is open, is a pipe, and would pass to a child process. This runs once, before
    // anything else opens a file, so no other owner is in this process.
    let file = unsafe { OwnedFd::from_raw_fd(number) };
    rustix::io::fcntl_setfd(&file, FdFlags::CLOEXEC)?;
    Ok(file.into())
}

/// Ends when the core is to stop: on `SIGTERM` or `SIGINT`, or when the parent is gone.
fn asked_to_stop(parent: Option<File>) -> io::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (gone, parent_gone) = oneshot::channel::<()>();
    let watched = parent.is_some();
    if let Some(mut pipe) = parent {
        // A thread of its own, since a read that is under way holds up the end of a runtime.
        std::thread::spawn(move || {
            let mut bytes = [0; 64];
            loop {
                match pipe.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            let _ = gone.send(());
        });
    }
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = parent_gone, if watched => {}
        }
    })
}

fn serve(arguments: Arguments) -> Result<(), Box<dyn std::error::Error>> {
    let parent = arguments.parent.map(parent_pipe).transpose();
    let parent = parent.map_err(|error| format!("--parent-fd: {error}"))?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let stop = asked_to_stop(parent)?;
        adam_core::run::run(&arguments.dir, arguments.keep_for, stop).await?;
        Ok(())
    })
}

fn main() -> ExitCode {
    let Some(arguments) = arguments(std::env::args().skip(1)) else {
        adam_core::log::line(format_args!("{USAGE}"));
        return ExitCode::from(2);
    };
    match serve(arguments) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            adam_core::log::line(format_args!("adam-core: {error}"));
            ExitCode::FAILURE
        }
    }
}
