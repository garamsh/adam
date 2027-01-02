//! The system calls that no dependency gives safely. This is the only module with `unsafe`.

use std::io;
use std::os::fd::{FromRawFd, OwnedFd, RawFd};

use nix::sys::signal::{SaFlags, SigAction, SigHandler, SigSet, Signal, sigaction};

fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

/// Leaves the session keyring of this thread for a new, empty one.
#[expect(unsafe_code, reason = "no dependency has a safe keyctl")]
pub(crate) fn join_new_session_keyring() -> io::Result<()> {
    const JOIN_SESSION_KEYRING: libc::c_long = 1;
    // SAFETY: a null name asks for a new keyring without one; the call reads no memory of this
    // process and changes only the credentials of this thread.
    checked(unsafe {
        libc::syscall(
            libc::SYS_keyctl,
            JOIN_SESSION_KEYRING,
            std::ptr::null::<libc::c_char>(),
        )
    })
    .map(drop)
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

/// Whether the descriptor of this number is open and stays open through an exec.
#[expect(
    unsafe_code,
    reason = "the owner of the number may be another part of this program"
)]
pub(crate) fn stays_open(number: RawFd) -> bool {
    // SAFETY: F_GETFD reads no memory and changes nothing.
    let flags = unsafe { libc::fcntl(number, libc::F_GETFD) };
    flags != -1 && flags & libc::FD_CLOEXEC == 0
}

/// Closes a descriptor that this program was started with and does not use.
#[expect(unsafe_code, reason = "a descriptor that came by exec has no owner")]
pub(crate) fn close_inherited(number: RawFd) -> io::Result<()> {
    // SAFETY: the caller names a descriptor that nothing of this program opened, so nothing uses
    // its number afterwards.
    checked(unsafe { libc::close(number) }.into()).map(drop)
}

/// Marks every descriptor from `first` on to be closed by an exec.
#[expect(unsafe_code, reason = "no dependency has a safe close_range")]
pub(crate) fn close_on_exec_from(first: u32) -> io::Result<()> {
    const CLOSE_RANGE_CLOEXEC: libc::c_uint = 4;
    // SAFETY: the call takes three numbers and only sets a flag of descriptors.
    checked(unsafe {
        libc::syscall(
            libc::SYS_close_range,
            first,
            libc::c_uint::MAX,
            CLOSE_RANGE_CLOEXEC,
        )
    })
    .map(drop)
}

/// Every signal, those too that the C library keeps for itself and leaves out of a full set. A program
/// that is started with this set has the default for each.
#[expect(
    unsafe_code,
    reason = "no function of the C library adds its own signals to a set"
)]
pub(crate) fn every_signal() -> SigSet {
    // SAFETY: a signal set is an array of integers, and any bits are a value of it.
    unsafe {
        let mut set = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
        set.as_mut_ptr().write_bytes(0xff, 1);
        SigSet::from_sigset_t_unchecked(set.assume_init())
    }
}

/// Sends a signal, by its number, to every process that this one may signal, but itself. In a box
/// these are the processes of the box.
#[expect(unsafe_code, reason = "the safe wrappers take no real-time signal")]
pub(crate) fn signal_all(signal: i32) -> io::Result<()> {
    // SAFETY: kill takes two numbers and reads no memory.
    checked(unsafe { libc::kill(-1, signal) }.into()).map(drop)
}

/// Gives the signal its default again.
#[expect(
    unsafe_code,
    reason = "a change of a signal's action is unsafe to call"
)]
pub(crate) fn set_default(signal: Signal) -> io::Result<()> {
    let default = SigAction::new(SigHandler::SigDfl, SaFlags::empty(), SigSet::empty());
    // SAFETY: the default runs no code of this process.
    unsafe { sigaction(signal, &default) }?;
    Ok(())
}
