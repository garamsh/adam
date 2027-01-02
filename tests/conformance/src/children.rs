//! What is open in a process that this one starts, and what this one was given open.

use std::fmt;
use std::fs::File;
use std::io::{self, Error, Read};
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

use rustix::io::FdFlags;

/// Lets the program inherit nothing but 0, 1, 2 and what is mapped after this call. A descriptor that
/// came into this process open, as some do on a CI runner, would else go on to every child.
#[expect(
    unsafe_code,
    reason = "std has no way to close what a child inherits, and pre_exec is unsafe"
)]
pub fn give_nothing_else(command: &mut Command) -> &mut Command {
    // SAFETY: between fork and exec only close_range(2) is called, which is a plain system call. It
    // closes nothing in this process, and in the child only marks what the exec then closes.
    unsafe {
        command.pre_exec(|| {
            let flags = libc::CLOSE_RANGE_CLOEXEC.cast_signed();
            match libc::close_range(3, libc::c_uint::MAX, flags) {
                0 => Ok(()),
                _ => Err(Error::last_os_error()),
            }
        })
    }
}

/// A key that the launcher was given. It is not printed.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    /// Reads a key to its end from a descriptor that this process inherited, and closes it. To be
    /// called before anything else is opened, and once for each number.
    pub fn inherited(number: RawFd) -> io::Result<Self> {
        let mut text = String::new();
        File::from(claim(number)?).read_to_string(&mut text)?;
        let text = text.trim_end_matches(['\r', '\n']);
        if text.is_empty() {
            return Err(Error::other("it is empty"));
        }
        Ok(Self(text.to_owned()))
    }

    /// The key itself.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[expect(
    unsafe_code,
    reason = "a number that was inherited has no owner in Rust yet"
)]
pub(crate) fn claim(number: RawFd) -> io::Result<OwnedFd> {
    if number < 3 {
        return Err(Error::other("0, 1 and 2 are for the standard streams"));
    }
    // SAFETY: the number is only looked at, and the call fails when it is not open.
    let flags = rustix::io::fcntl_getfd(unsafe { BorrowedFd::borrow_raw(number) })?;
    if flags.contains(FdFlags::CLOEXEC) {
        return Err(Error::other("this process opened it itself"));
    }
    // SAFETY: it is open and was inherited, since what Rust opens is closed on exec. So nothing in
    // this process owns it. A second call for the number finds it closed.
    Ok(unsafe { OwnedFd::from_raw_fd(number) })
}
