//! How an action ended, and the question asked of it first: did it start?

use adam_contract::core::v1beta1 as wire;
use bytes::Bytes;

/// Which end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It did what it was asked.
    Done,
    /// It did not, and the thing is sure of it.
    Failed,
    /// Stopped by a cancel or a halt, before or after it started.
    Cancelled,
    /// Its validity ended before it started.
    Expired,
    /// The device's number is dead, and it did not start.
    Gone,
    /// Nobody can tell. It may have run and may run still.
    Uncertain,
}

/// Why an action did not end done (`EndReason` of the contract says who writes each).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    missing_docs,
    reason = "each is the contract's reason of the same name"
)]
pub enum Reason {
    Unspecified,
    Kind,
    Invalid,
    Cancel,
    Halt,
    NoAnswer,
    AwayTooLong,
    OtherIdentity,
    NoLookup,
    MemoryLost,
    Unknown,
    Timeout,
    SenderGone,
    Watchdog,
    Denied,
    Stale,
    Taken,
}

/// Whether an action started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// It did not, for this reason.
    Never(Never),
    /// It did.
    Yes,
    /// What is known does not say.
    Unknown,
}

impl Started {
    /// Whether the same thing may be asked for again without a risk of doing it twice. Only when it
    /// is sure that it never started: one that may have started is never taken for one that did not.
    pub fn may_send_again(self) -> bool {
        matches!(self, Self::Never(_))
    }
}

/// Why an action never started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Never {
    /// The core did not take it.
    Refused,
    /// It was not sent, or the connection promises that it did not start.
    NotSent,
    /// Its validity ended.
    Expired,
    /// The device's number is dead.
    Gone,
    /// The receiver's check refused it.
    Invalid,
    /// What it was decided from no longer holds.
    Stale,
    /// A person has the device.
    Taken,
}

/// How an action ended. An action has one end, and it is never changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct End {
    /// Which end.
    pub outcome: Outcome,
    /// Why, for every outcome but done.
    pub reason: Reason,
    /// One plain sentence for a person or a model. Holds no key and no secret.
    pub message: String,
    /// The kind's message for this end, serialized. The module of the kind reads it.
    pub detail: Bytes,
    /// When it ended, as far as the reporter knows.
    pub ended_ns: i64,
    /// Of an output that flows: how much of it was applied.
    pub position: Option<u64>,
}

impl End {
    /// An end with this outcome and reason and nothing else.
    pub fn new(outcome: Outcome, reason: Reason, message: impl Into<String>) -> Self {
        Self {
            outcome,
            reason,
            message: message.into(),
            detail: Bytes::new(),
            ended_ns: 0,
            position: None,
        }
    }

    /// It did what it was asked; `detail` is the kind's message for the end.
    pub fn done(detail: impl Into<Bytes>) -> Self {
        let mut end = Self::new(Outcome::Done, Reason::Unspecified, "");
        end.detail = detail.into();
        end
    }

    /// Whether it started, as far as the end itself says.
    pub fn started(&self) -> Started {
        match (self.outcome, self.reason) {
            (Outcome::Done, _) | (Outcome::Failed, Reason::Watchdog | Reason::Denied) => {
                Started::Yes
            }
            (Outcome::Expired, _) => Started::Never(Never::Expired),
            (Outcome::Gone, _) => Started::Never(Never::Gone),
            (Outcome::Failed, Reason::Invalid) => Started::Never(Never::Invalid),
            (Outcome::Failed, Reason::Stale) => Started::Never(Never::Stale),
            (Outcome::Failed, Reason::Taken) => Started::Never(Never::Taken),
            _ => Started::Unknown,
        }
    }

    pub(crate) fn from_wire(end: wire::End) -> Self {
        use wire::EndReason as R;
        use wire::Outcome as O;
        Self {
            outcome: match end.outcome() {
                O::Done => Outcome::Done,
                O::Failed => Outcome::Failed,
                O::Cancelled => Outcome::Cancelled,
                O::Expired => Outcome::Expired,
                O::Gone => Outcome::Gone,
                // One that cannot be read says nothing that is sure.
                O::Uncertain | O::Unspecified => Outcome::Uncertain,
            },
            reason: match end.reason() {
                R::Unspecified => Reason::Unspecified,
                R::Kind => Reason::Kind,
                R::Invalid => Reason::Invalid,
                R::Cancel => Reason::Cancel,
                R::Halt => Reason::Halt,
                R::NoAnswer => Reason::NoAnswer,
                R::AwayTooLong => Reason::AwayTooLong,
                R::OtherIdentity => Reason::OtherIdentity,
                R::NoLookup => Reason::NoLookup,
                R::MemoryLost => Reason::MemoryLost,
                R::Unknown => Reason::Unknown,
                R::Timeout => Reason::Timeout,
                R::SenderGone => Reason::SenderGone,
                R::Watchdog => Reason::Watchdog,
                R::Denied => Reason::Denied,
                R::Stale => Reason::Stale,
                R::Taken => Reason::Taken,
            },
            message: end.message,
            detail: end.detail,
            ended_ns: end.ended_ns,
            position: end.position,
        }
    }

    pub(crate) fn into_wire(self) -> wire::End {
        use wire::EndReason as R;
        use wire::Outcome as O;
        let outcome = match self.outcome {
            Outcome::Done => O::Done,
            Outcome::Failed => O::Failed,
            Outcome::Cancelled => O::Cancelled,
            Outcome::Expired => O::Expired,
            Outcome::Gone => O::Gone,
            Outcome::Uncertain => O::Uncertain,
        };
        let reason = match self.reason {
            Reason::Unspecified => R::Unspecified,
            Reason::Kind => R::Kind,
            Reason::Invalid => R::Invalid,
            Reason::Cancel => R::Cancel,
            Reason::Halt => R::Halt,
            Reason::NoAnswer => R::NoAnswer,
            Reason::AwayTooLong => R::AwayTooLong,
            Reason::OtherIdentity => R::OtherIdentity,
            Reason::NoLookup => R::NoLookup,
            Reason::MemoryLost => R::MemoryLost,
            Reason::Unknown => R::Unknown,
            Reason::Timeout => R::Timeout,
            Reason::SenderGone => R::SenderGone,
            Reason::Watchdog => R::Watchdog,
            Reason::Denied => R::Denied,
            Reason::Stale => R::Stale,
            Reason::Taken => R::Taken,
        };
        wire::End {
            outcome: outcome.into(),
            reason: reason.into(),
            message: self.message,
            detail: self.detail,
            ended_ns: self.ended_ns,
            position: self.position,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_sure_end_lets_the_same_be_sent_again() {
        let never = End::new(Outcome::Expired, Reason::Unspecified, "");
        assert!(never.started().may_send_again());
        for outcome in [Outcome::Done, Outcome::Cancelled, Outcome::Uncertain] {
            let end = End::new(outcome, Reason::Unspecified, "");
            assert!(!end.started().may_send_again(), "{outcome:?}");
        }
    }
}
