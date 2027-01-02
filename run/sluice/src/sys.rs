//! The calls of this crate that the compiler cannot check.

use std::io;
use std::os::fd::OwnedFd;
use std::process::Command;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

/// Has the program that `command` starts lead a session of its own, so that no signal to the
/// launcher's group reaches it.
#[expect(
    unsafe_code,
    reason = "the standard library has no stable way to start a program in a new session"
)]
pub(crate) fn new_session(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;

    // SAFETY: the closure runs in the new process before the program, where only calls that are safe
    // in a signal handler may be made. It makes one system call, and neither takes a lock nor
    // allocates: an `Errno` turns into an `io::Error` that holds its number alone.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
}

/// Has the runtime say when `descriptor` is readable.
#[expect(
    unsafe_code,
    reason = "tokio takes any descriptor type, and cannot tell that this one keeps its number"
)]
pub(crate) fn readable(descriptor: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    // SAFETY: an `OwnedFd` returns the same open descriptor for as long as it lives, and the
    // `AsyncFd` owns it until it is dropped.
    let watched = unsafe { AsyncFd::register_with_interest(descriptor, Interest::READABLE) };
    Ok(watched?)
}
