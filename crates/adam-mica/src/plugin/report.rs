//! The ends and answers as the core reads them.

use adam_contract::command::v1alpha1::{StartFailure, StartFailureReason};
use adam_contract::core::v1alpha1::{End, EndReason, Outcome};
use adam_contract::plugin::v1alpha1::action_report::Report;
use adam_sdk::frame::MAX_FRAME;
use prost::Message;

use crate::command::{self, Stop};
use crate::guest::clip;

/// What a message holds beside its report.
const BESIDE: usize = 4096;

pub(super) fn end(outcome: Outcome, reason: EndReason, message: &str, detail: Vec<u8>) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        message: clip(message),
        detail: detail.into(),
        ..End::default()
    }
}

/// The report as it is sent. An end too large for a frame would never come, so it says that.
pub(super) fn sendable(report: Report) -> Report {
    match &report {
        Report::Ended(end) if end.encoded_len() > MAX_FRAME - BESIDE => {
            uncertain("its end is too large to send")
        }
        _ => report,
    }
}

/// Whether it says that nobody knows what became of the sending.
pub(super) fn is_uncertain(report: &Report) -> bool {
    matches!(report, Report::Ended(end) if end.outcome() == Outcome::Uncertain)
}

/// The end of a sending of which nobody knows what became.
pub(super) fn uncertain(message: &str) -> Report {
    Report::Ended(end(
        Outcome::Uncertain,
        EndReason::Unknown,
        message,
        Vec::new(),
    ))
}

pub(super) fn done(detail: Vec<u8>) -> End {
    end(Outcome::Done, EndReason::Unspecified, "", detail)
}

/// The kind's own failure.
pub(super) fn failed(detail: &impl Message, message: &str) -> End {
    end(
        Outcome::Failed,
        EndReason::Kind,
        message,
        detail.encode_to_vec(),
    )
}

pub(super) fn invalid(message: &str) -> End {
    end(Outcome::Failed, EndReason::Invalid, message, Vec::new())
}

pub(super) fn stopped(why: Stop, detail: Vec<u8>) -> End {
    let reason = match why {
        Stop::Cancel => EndReason::Cancel,
        Stop::Halt => EndReason::Halt,
    };
    end(Outcome::Cancelled, reason, "it was stopped", detail)
}

/// The end of a `start`.
pub(super) fn of_command(outcome: command::Outcome) -> End {
    match outcome {
        command::Outcome::Ended { end, stopped: why } => {
            let detail = end.encode_to_vec();
            why.map_or_else(|| done(detail.clone()), |why| stopped(why, detail.clone()))
        }
        command::Outcome::Failed(reason) => {
            let message = match reason {
                StartFailureReason::Folder => "the folder cannot be entered",
                StartFailureReason::NoRoom => "the computer has no room",
                StartFailureReason::Unspecified => "it did not start",
            };
            let reason = reason.into();
            failed(&StartFailure { reason }, message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_too_large_for_a_frame_says_that_in_its_place() {
        let large = Report::Ended(done(vec![0; MAX_FRAME]));
        let small = Report::Ended(done(vec![0; 1024]));

        let Report::Ended(sent) = sendable(large) else {
            panic!("an end");
        };

        assert_eq!(sent.outcome(), Outcome::Uncertain);
        assert!(sent.encoded_len() < 1024);
        assert_eq!(sendable(small.clone()), small);
    }

    #[test]
    fn an_end_holds_only_the_start_of_a_long_message() {
        let ended = invalid(&"é".repeat(10_000));

        assert_eq!(ended.message.chars().count(), 200);
    }
}
