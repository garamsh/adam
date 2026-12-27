//! The ends and answers as the core reads them.

use adam_contract::command::v1alpha1::{StartFailure, StartFailureReason};
use adam_contract::core::v1alpha1::{End, EndReason, Outcome};
use adam_contract::plugin::v1alpha1::action_report::Report;
use prost::Message;

use crate::command::{self, Stop};

pub(super) fn end(outcome: Outcome, reason: EndReason, message: &str, detail: Vec<u8>) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        message: message.to_owned(),
        detail: detail.into(),
        ended_ns: 0,
    }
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
