//! What the program needs of the system that no dependency gives safely. This is the only module with
//! `unsafe`, and it belongs to the program alone.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::fd::{BorrowedFd, FromRawFd as _, OwnedFd, RawFd};

use rustix::io::{FdFlags, fcntl_getfd, fcntl_setfd};

/// Takes over the descriptors from 3 on that this process was started with, and lets no program that
/// it starts have them. One that nobody takes from here is closed with what this returns.
///
/// It is the first thing that the program does: what it opens itself is closed by an exec from the
/// start, and so is not taken for one of these.
pub(crate) fn inherited() -> io::Result<BTreeMap<RawFd, OwnedFd>> {
    let mut numbers: Vec<RawFd> = Vec::new();
    for entry in fs::read_dir("/proc/self/fd")? {
        let name = entry?.file_name();
        let number: Option<RawFd> = name.to_str().and_then(|name| name.parse().ok());
        numbers.extend(number.filter(|number| *number >= 3));
    }
    let mut came = BTreeMap::new();
    for number in numbers {
        if let Some(file) = take(number)? {
            came.insert(number, file);
        }
    }
    Ok(came)
}

#[expect(
    unsafe_code,
    reason = "a descriptor that came by exec has no owner yet"
)]
fn take(number: RawFd) -> io::Result<Option<OwnedFd>> {
    // SAFETY: the number was listed as open, and no other thread runs that could close it. The one
    // that listed them is closed by now, and asking about it fails.
    let borrowed = unsafe { BorrowedFd::borrow_raw(number) };
    let Ok(flags) = fcntl_getfd(borrowed) else {
        return Ok(None);
    };
    // What this program opened itself is closed by an exec, and so did not come over one.
    if flags.contains(FdFlags::CLOEXEC) {
        return Ok(None);
    }
    fcntl_setfd(borrowed, flags | FdFlags::CLOEXEC)?;
    // SAFETY: it is open and came over the exec, so nothing of this program owns it.
    Ok(Some(unsafe { OwnedFd::from_raw_fd(number) }))
}
