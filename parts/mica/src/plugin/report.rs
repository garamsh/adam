//! The ends as the core reads them.

use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::kinds::messages::command::{StartFailure, StartFailureReason};
use bytes::Bytes;
use prost::Message;

use crate::command::{self, Stop};
use crate::guest::clip;

/// The last word about a sending.
#[derive(Debug)]
pub(super) enum Report {
    /// It had started, and this is how it ended.
    Ended(End),
    /// It did not start and never will.
    NotStarted(Why, String),
}

impl Report {
    /// Whether it says that nobody knows what became of the sending.
    pub(super) fn is_uncertain(&self) -> bool {
        matches!(self, Self::Ended(end) if end.outcome == Outcome::Unknown)
    }
}

fn end(outcome: Outcome, why: Why, text: &str, detail: Vec<u8>) -> End {
    let mut end = End::new(outcome, why, clip(text));
    end.detail = detail.into();
    end
}

/// The end of a sending of which nobody knows what became.
pub(super) fn uncertain(text: &str) -> End {
    end(Outcome::Unknown, Why::Unspecified, text, Vec::new())
}

/// The end of an action of which the computer gave no answer, in time where `late`.
pub(super) fn unanswered(outcome: Outcome, late: bool, text: &str) -> End {
    let why = if late {
        Why::NoAnswer
    } else {
        Why::Unspecified
    };
    end(outcome, why, text, Vec::new())
}

pub(super) fn done(detail: Vec<u8>) -> End {
    End::done(Bytes::from(detail))
}

/// The kind's own failure.
pub(super) fn failed(detail: &impl Message, text: &str) -> End {
    end(Outcome::Failed, Why::Kind, text, detail.encode_to_vec())
}

/// Of arguments that break the kind's rules: nothing was done.
pub(super) fn invalid(text: &str) -> Report {
    Report::NotStarted(Why::Invalid, clip(text))
}

pub(super) fn stopped(why: Stop, detail: Vec<u8>) -> End {
    let why = match why {
        Stop::Cancel => Why::Stopped,
        Stop::Halt => Why::Halt,
    };
    end(Outcome::Stopped, why, "it was stopped", detail)
}

/// The end of a `start`.
pub(super) fn of_command(outcome: command::Outcome) -> End {
    match outcome {
        command::Outcome::Ended { end, stopped: why } => {
            let detail = end.encode_to_vec();
            match why {
                Some(why) => stopped(why, detail),
                None => done(detail),
            }
        }
        command::Outcome::Failed(reason) => {
            let text = match reason {
                StartFailureReason::Folder => "the folder cannot be entered",
                StartFailureReason::NoRoom => "the computer has no room",
                StartFailureReason::Unspecified => "it did not start",
            };
            let reason = reason.into();
            failed(&StartFailure { reason }, text)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_holds_only_the_start_of_a_long_message() {
        let ended = uncertain(&"é".repeat(10_000));

        assert_eq!(ended.text.chars().count(), 200);
    }
}
