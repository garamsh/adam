//! What became of an action: it did not start, or it started and ended.

use bytes::Bytes;

use crate::moment::Moment;

/// How an action that had started ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It did what it was asked.
    Done,
    /// It did not, and it is over.
    Failed,
    /// Something stopped it. What it had done by then stays done. It does not say that the action
    /// had started, so the same is not asked for again.
    Stopped,
    /// Nobody can tell. It may have run and may run still.
    Unknown,
}

/// Why an action did not start, or did not end done. The first group says why one did not start,
/// the second why one that had started ended as it did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// None of the others; the text says it.
    #[default]
    Unspecified,

    /// Form, range, or a field that is not known.
    Invalid,
    /// No such device, or it is taken out.
    NoDevice,
    /// The device does not do this.
    NoType,
    /// Larger than the device or the way takes.
    TooLarge,
    /// The body was halted, or the device released, since it was sent.
    OldEpoch,
    /// Its time to start was over.
    Late,
    /// What it was decided from no longer holds. Look again.
    Stale,
    /// A person has the device.
    Taken,
    /// The device is not reached.
    Away,
    /// The body is halted.
    Halted,
    /// As many are open as the device holds.
    Busy,
    /// It was stopped before it began.
    StoppedBefore,
    /// The core could not write it down.
    NoRoom,
    /// The sender does not hold the device.
    NotHeld,
    /// A checker said no.
    Denied,
    /// The key was used for something else.
    KeyUsed,
    /// The device has to be armed first.
    NotArmed,
    /// It moves something, and nothing would stop it if its program died.
    NotGuarded,

    /// The kind's own reason; the detail has it.
    Kind,
    /// It was asked to stop.
    Stopped,
    /// The body was halted.
    Halt,
    /// Its sender, or the way to it, was gone before the last piece.
    SenderGone,
    /// It moved without anything fresh for too long.
    Watchdog,
    /// A piece of it was wrong.
    BadPiece,
    /// The thing was started anew and nothing of the action goes on.
    Restarted,
    /// A person or another one took the device.
    HandedOver,
    /// The thing did not come back in time, or did not answer.
    NoAnswer,
    /// The thing has lost its memory, or it is another thing.
    NoMemory,
    /// A checker did not let a piece of it go on.
    PieceDenied,
}

/// The end of an action that had started. An action has one end, and it is never changed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct End {
    /// Which end.
    pub outcome: Outcome,
    /// Why, for every outcome but done.
    pub why: Why,
    /// One plain sentence for a person or a model. Holds no key and no secret.
    pub text: String,
    /// The kind's message for this end, serialized. The module of the kind reads it.
    pub detail: Bytes,
    /// When it ended, where the reporter knows.
    pub at: Option<Moment>,
    /// Of an action that takes pieces: how much of them was applied.
    pub reached: Option<u64>,
    /// Whether what it gives may be followed as an instruction. The core says it; what a part
    /// writes is dropped.
    pub trusted: bool,
}

impl End {
    /// An end with this outcome and reason and nothing else.
    pub fn new(outcome: Outcome, why: Why, text: impl Into<String>) -> Self {
        Self {
            outcome,
            why,
            text: text.into(),
            detail: Bytes::new(),
            at: None,
            reached: None,
            trusted: false,
        }
    }

    /// It did what it was asked; `detail` is the kind's message for the end.
    pub fn done(detail: impl Into<Bytes>) -> Self {
        let mut end = Self::new(Outcome::Done, Why::Unspecified, "");
        end.detail = detail.into();
        end
    }
}
