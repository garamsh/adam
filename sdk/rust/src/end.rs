//! What became of an action: it did not start, or it started and ended.

use adam_contract::core::v1beta1 as wire;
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
    /// writes is dropped, and today's contract says it of nothing.
    pub trusted: bool,
}

/// What an end of the present contract says: an end, or that the action never started.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Read {
    NotStarted { why: Why, text: String },
    Ended(End),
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

    pub(crate) fn read(end: wire::End) -> Read {
        use wire::EndReason as R;
        use wire::Outcome as O;
        let reason = end.reason();
        // An end with a position is of an action that took pieces, and so had started.
        let never = match (end.outcome(), reason) {
            (O::Expired, _) => Some(Why::Late),
            (O::Gone, _) => Some(Why::NoDevice),
            (O::Failed, R::Invalid) if end.position.is_none() => Some(Why::Invalid),
            (O::Failed, R::Stale) if end.position.is_none() => Some(Why::Stale),
            (O::Failed, R::Taken) if end.position.is_none() => Some(Why::Taken),
            _ => None,
        };
        if let Some(why) = never {
            let text = end.message;
            return Read::NotStarted { why, text };
        }
        let (outcome, why) = match end.outcome() {
            O::Done => (Outcome::Done, Why::Unspecified),
            O::Failed => (Outcome::Failed, failed(reason)),
            O::Cancelled => (Outcome::Stopped, stopped(reason)),
            // One that cannot be read says nothing that is sure.
            _ => (Outcome::Unknown, unknown(reason)),
        };
        Read::Ended(Self {
            outcome,
            why,
            text: end.message,
            detail: end.detail,
            at: (end.ended_ns != 0).then(|| Moment::of(end.ended_ns)),
            reached: end.position,
            trusted: false,
        })
    }

    /// The end in the words of the present contract. `None` where they cannot say this outcome
    /// with this reason.
    pub(crate) fn into_wire(self) -> Option<wire::End> {
        use wire::EndReason as R;
        use wire::Outcome as O;
        let (outcome, reason) = match (self.outcome, self.why) {
            (Outcome::Done, Why::Unspecified) => (O::Done, R::Unspecified),
            (Outcome::Failed, Why::Unspecified) => (O::Failed, R::Unspecified),
            (Outcome::Failed, Why::Kind) => (O::Failed, R::Kind),
            (Outcome::Failed, Why::Watchdog) => (O::Failed, R::Watchdog),
            (Outcome::Failed, Why::PieceDenied) => (O::Failed, R::Denied),
            (Outcome::Failed, Why::NoAnswer) => (O::Failed, R::Timeout),
            // Without a position it would be read as one that never started.
            (Outcome::Failed, Why::BadPiece) if self.reached.is_some() => (O::Failed, R::Invalid),
            (Outcome::Stopped, Why::Stopped) => (O::Cancelled, R::Cancel),
            (Outcome::Stopped, Why::Halt) => (O::Cancelled, R::Halt),
            (Outcome::Stopped, Why::SenderGone) => (O::Cancelled, R::SenderGone),
            (Outcome::Stopped, Why::HandedOver) => (O::Cancelled, R::Taken),
            (Outcome::Unknown, Why::Unspecified) => (O::Uncertain, R::Unknown),
            (Outcome::Unknown, Why::NoAnswer) => (O::Uncertain, R::Timeout),
            _ => return None,
        };
        Some(wire::End {
            outcome: outcome.into(),
            reason: reason.into(),
            message: self.text,
            detail: self.detail,
            ended_ns: self.at.map_or(0, Moment::ns),
            position: self.reached,
        })
    }
}

fn failed(reason: wire::EndReason) -> Why {
    use wire::EndReason as R;
    match reason {
        R::Kind => Why::Kind,
        R::Watchdog => Why::Watchdog,
        R::Denied => Why::PieceDenied,
        R::Invalid => Why::BadPiece,
        R::Timeout | R::NoAnswer => Why::NoAnswer,
        _ => Why::Unspecified,
    }
}

fn stopped(reason: wire::EndReason) -> Why {
    use wire::EndReason as R;
    match reason {
        R::Halt => Why::Halt,
        R::SenderGone => Why::SenderGone,
        R::Taken => Why::HandedOver,
        _ => Why::Stopped,
    }
}

fn unknown(reason: wire::EndReason) -> Why {
    use wire::EndReason as R;
    match reason {
        R::NoAnswer | R::AwayTooLong | R::NoLookup | R::Timeout => Why::NoAnswer,
        R::OtherIdentity | R::MemoryLost => Why::NoMemory,
        _ => Why::Unspecified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(outcome: wire::Outcome, reason: wire::EndReason, position: Option<u64>) -> Read {
        End::read(wire::End {
            outcome: outcome.into(),
            reason: reason.into(),
            position,
            ..wire::End::default()
        })
    }

    #[test]
    fn only_what_surely_never_started_reads_as_not_started() {
        use wire::EndReason as R;
        use wire::Outcome as O;
        let never = [
            (O::Expired, R::Unspecified),
            (O::Gone, R::Unspecified),
            (O::Failed, R::Invalid),
            (O::Failed, R::Stale),
            (O::Failed, R::Taken),
        ];
        for (outcome, reason) in never {
            let read = end(outcome, reason, None);
            assert!(matches!(read, Read::NotStarted { .. }), "{read:?}");
        }
        let may_have_started = [
            (O::Done, R::Unspecified, None),
            (O::Cancelled, R::Cancel, None),
            (O::Cancelled, R::Halt, None),
            (O::Uncertain, R::Unknown, None),
            (O::Unspecified, R::Unspecified, None),
            // Cut off after pieces of it had been taken.
            (O::Failed, R::Invalid, Some(0)),
        ];
        for (outcome, reason, position) in may_have_started {
            let read = end(outcome, reason, position);
            assert!(matches!(read, Read::Ended(_)), "{read:?}");
        }
    }

    #[test]
    fn what_goes_out_is_read_back_as_it_was_said() {
        use Outcome as O;
        let outcomes = [O::Done, O::Failed, O::Stopped, O::Unknown];
        let whys = [
            Why::Unspecified,
            Why::Kind,
            Why::Stopped,
            Why::Halt,
            Why::SenderGone,
            Why::Watchdog,
            Why::BadPiece,
            Why::Restarted,
            Why::HandedOver,
            Why::NoAnswer,
            Why::NoMemory,
            Why::PieceDenied,
        ];
        for outcome in outcomes {
            for why in whys {
                for reached in [None, Some(3)] {
                    let mut said = End::new(outcome, why, "a sentence");
                    said.reached = reached;
                    if let Some(written) = said.clone().into_wire() {
                        assert_eq!(End::read(written), Read::Ended(said));
                    }
                }
            }
        }
    }
}
