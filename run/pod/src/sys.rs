//! The system calls that no dependency gives safely. This is the only module with `unsafe`.

use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

fn checked(result: libc::c_long) -> io::Result<()> {
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Marks every descriptor from `first` on to be closed when this process starts another program.
#[expect(unsafe_code, reason = "no dependency has a safe close_range")]
pub(crate) fn close_on_exec_from(first: u32) -> io::Result<()> {
    // SAFETY: the call reads no memory, and closes nothing before an exec.
    checked(unsafe {
        libc::syscall(
            libc::SYS_close_range,
            first,
            u32::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        )
    })
}

/// Takes over a descriptor that this program was started with.
///
/// The caller takes each number once, and only numbers that nothing it opened itself can have.
#[expect(
    unsafe_code,
    reason = "a descriptor that came by exec has no owner yet"
)]
pub(crate) fn take_inherited(number: RawFd) -> io::Result<OwnedFd> {
    // SAFETY: F_GETFD reads no memory and changes nothing; it tells whether the number is open.
    checked(unsafe { libc::fcntl(number, libc::F_GETFD) }.into())?;
    // SAFETY: it is open, and the caller has no other owner of it.
    Ok(unsafe { OwnedFd::from_raw_fd(number) })
}

/// Puts a seccomp filter on this thread, which the program that it becomes keeps.
#[expect(
    unsafe_code,
    reason = "no dependency takes a filter as the kernel does"
)]
pub(crate) fn filter_calls(filter: &[libc::sock_filter]) -> io::Result<()> {
    let program = libc::sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: `program` names `filter`, which lives through the call; the kernel only reads it.
    checked(
        unsafe {
            libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &raw const program,
            )
        }
        .into(),
    )
}
