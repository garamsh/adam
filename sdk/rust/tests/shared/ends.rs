//! Every outcome and reason of an end, beside its form on the wire. The test of a part and the test
//! of a brain read this one table, so what one says is what the other hears.

use adam_link as wire;
use adam_sdk::end::{Outcome, Why};

pub const OUTCOMES: [(Outcome, wire::Outcome); 4] = [
    (Outcome::Done, wire::Outcome::Done),
    (Outcome::Failed, wire::Outcome::Failed),
    (Outcome::Stopped, wire::Outcome::Stopped),
    (Outcome::Unknown, wire::Outcome::Unspecified),
];

/// The reasons of an action that had started. An end may also give none.
pub const ENDED: [(Why, wire::Why); 12] = [
    (Why::Unspecified, wire::Why::Unspecified),
    (Why::Kind, wire::Why::Kind),
    (Why::Stopped, wire::Why::Stopped),
    (Why::Halt, wire::Why::Halt),
    (Why::SenderGone, wire::Why::SenderGone),
    (Why::Watchdog, wire::Why::Watchdog),
    (Why::BadPiece, wire::Why::BadPiece),
    (Why::Restarted, wire::Why::Restarted),
    (Why::HandedOver, wire::Why::HandedOver),
    (Why::NoAnswer, wire::Why::NoAnswer),
    (Why::NoMemory, wire::Why::NoMemory),
    (Why::PieceDenied, wire::Why::PieceDenied),
];

/// The reasons of an action that did not start.
pub const NOT_STARTED: [(Why, wire::Why); 19] = [
    (Why::Unspecified, wire::Why::Unspecified),
    (Why::Invalid, wire::Why::Invalid),
    (Why::NoDevice, wire::Why::NoDevice),
    (Why::NoType, wire::Why::NoType),
    (Why::TooLarge, wire::Why::TooLarge),
    (Why::OldEpoch, wire::Why::OldEpoch),
    (Why::Late, wire::Why::Late),
    (Why::Stale, wire::Why::Stale),
    (Why::Taken, wire::Why::Taken),
    (Why::Away, wire::Why::Away),
    (Why::Halted, wire::Why::Halted),
    (Why::Busy, wire::Why::Busy),
    (Why::StoppedBefore, wire::Why::StoppedBefore),
    (Why::NoRoom, wire::Why::NoRoom),
    (Why::NotHeld, wire::Why::NotHeld),
    (Why::Denied, wire::Why::Denied),
    (Why::KeyUsed, wire::Why::KeyUsed),
    (Why::NotArmed, wire::Why::NotArmed),
    (Why::NotGuarded, wire::Why::NotGuarded),
];
