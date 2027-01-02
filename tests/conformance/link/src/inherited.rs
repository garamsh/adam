//! The other end of [`crate::subject`]: what a program that is under test was given.

use std::io;
use std::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

use adam_sdk::link::Link;
use rustix::io::FdFlags;

use crate::way::Way;

/// The way on the descriptors 3 and 4. Only the first call gets it.
pub fn way() -> io::Result<Way> {
    at(3)
}

/// The second way, on 5 and 6, which a core under test has.
pub fn second_way() -> io::Result<Way> {
    at(5)
}

/// The link on the descriptors 3 and 4, for a fake that is written with the SDK. Only the first call gets it.
pub fn link() -> io::Result<Link> {
    let sure = UnixStream::from(claim(3)?);
    Link::words(sure, UnixStream::from(claim(4)?))
}

/// The streams of both ways as they are, on 3 to 6: the sure and the urgent one of each. For a core under test that
/// reads and writes them itself. Only the first call gets them.
///
/// # Errors
///
/// When one of them was not inherited.
pub fn streams() -> io::Result<[UnixStream; 4]> {
    let stream = |number| claim(number).map(UnixStream::from);
    Ok([stream(3)?, stream(4)?, stream(5)?, stream(6)?])
}

fn at(first: RawFd) -> io::Result<Way> {
    let sure = UnixStream::from(claim(first)?);
    Way::new(sure, UnixStream::from(claim(first + 1)?))
}

#[expect(
    unsafe_code,
    reason = "a number that was inherited has no owner in Rust yet"
)]
fn claim(number: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: the number is only looked at, and the call fails when it is not open.
    let flags = rustix::io::fcntl_getfd(unsafe { BorrowedFd::borrow_raw(number) })?;
    if flags.contains(FdFlags::CLOEXEC) {
        return Err(io::Error::other("this process opened it itself"));
    }
    // SAFETY: it is open and was inherited, since what Rust opens is closed on exec. So nothing in this
    // process owns it, and it closes on exec from here on, so a second call is refused above.
    let file = unsafe { OwnedFd::from_raw_fd(number) };
    rustix::io::fcntl_setfd(&file, FdFlags::CLOEXEC)?;
    Ok(file)
}
