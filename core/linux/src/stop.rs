//! When the program is to end: on `SIGTERM` or `SIGINT`, or when the pipe that its parent holds closes, so that a
//! parent that is killed leaves no core behind.

use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::{BorrowedFd, FromRawFd as _, OwnedFd, RawFd};
use std::thread;

use rustix::fs::FileType;
use rustix::io::FdFlags;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::oneshot;

/// Takes the reading end of the pipe the parent holds. No program that the core starts inherits it. Call it before
/// anything else opens a file.
///
/// # Errors
///
/// When `number` is no pipe that was inherited.
#[expect(
    unsafe_code,
    reason = "a number inherited from the parent has no safe owner"
)]
pub fn parent_pipe(number: RawFd) -> io::Result<File> {
    let refused = || io::Error::other("it is not an inherited pipe");
    // Standard input, output and error are no such pipe.
    if number <= 2 {
        return Err(refused());
    }
    // SAFETY: the number is only looked at here. The kernel answers EBADF when nothing is open there.
    let file = unsafe { BorrowedFd::borrow_raw(number) };
    let flags = rustix::io::fcntl_getfd(file)?;
    let kind = FileType::from_raw_mode(rustix::fs::fstat(file)?.st_mode);
    // What closes when a program is started was opened by this process, and has an owner.
    if flags.contains(FdFlags::CLOEXEC) || kind != FileType::Fifo {
        return Err(refused());
    }
    // SAFETY: it is open, is a pipe, and would pass to a child process. The caller has opened no file yet, so no
    // other owner is in this process.
    let file = unsafe { OwnedFd::from_raw_fd(number) };
    rustix::io::fcntl_setfd(&file, FdFlags::CLOEXEC)?;
    Ok(file.into())
}

/// Returns when the core is to end. Call it inside a runtime: the signals are watched from this call on.
///
/// # Errors
///
/// When the signals or the pipe cannot be watched.
pub fn asked(parent: Option<File>) -> io::Result<impl Future<Output = ()>> {
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    let (gone, parent_gone) = oneshot::channel::<()>();
    let watched = parent.is_some();
    if let Some(mut pipe) = parent {
        // A thread of its own, since a read that is under way holds up the end of a runtime.
        thread::Builder::new().spawn(move || {
            let mut bytes = [0; 64];
            loop {
                match pipe.read(&mut bytes) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            // Nobody hears it where the program ends already.
            let _ = gone.send(());
        })?;
    }
    Ok(async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
            _ = parent_gone, if watched => {}
        }
    })
}
