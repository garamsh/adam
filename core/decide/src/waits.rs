//! How long the core waits for what, in one place. Every wait has an end, and what comes then is said here. Two
//! more times are the part's own, in [`Part`](crate::Part): how long it may be silent, after which its session is
//! over, and how long a device may be away, after which nobody can tell what became of its actions.
//!
//! Four things have no end, and hold up nobody else:
//!
//! - An action that its device side says to be running. Its sender may stop it.
//! - A write that must not be lost and that the disk refused. It is given out again each [`WRITE_AGAIN_US`].
//! - A unit that has to erase what it keeps and does not say that it did. It is told again each [`ERASE_AGAIN_US`]
//!   and when it is back. Who runs the core can ask which units are left.
//! - A slot of shared memory that its reader keeps. That reader gets nothing newer of the stream meanwhile.
//!
//! Nothing waits for a part that is there and has not said `Hello`: what it gives is away.

/// For the disk to take the record of an action. Then the action is not started.
pub const WRITTEN_US: u64 = 10_000_000;
/// Until what the disk refused is given out again.
pub const WRITE_AGAIN_US: u64 = 1_000_000;
/// For a device side to say that an action runs or is over, and for the end of one that has to stop. Then it is
/// asked. One that answers each time that it still runs hears the stop again each time.
pub const SAID_US: u64 = 30_000_000;
/// For the answer to a question. Then nobody can tell what became of the action, and the session is over.
pub const ANSWER_US: u64 = 30_000_000;
/// For who runs the core to say that a unit may be registered. Then it is refused.
pub const ADMITTED_US: u64 = 10_000_000;
/// For a device side to say that it has stopped after a halt or a release. Then the session is over.
pub const STOPPED_US: u64 = 3_000_000;
/// For a part to take any of what an action gives it, while more waits for it. Then the rest is left out, and the
/// action has to stop.
pub const READ_US: u64 = 600_000_000;
/// Until a unit that has not said that it erased what it kept is told again.
pub const ERASE_AGAIN_US: u64 = 30_000_000;
