//! The kind `text`: where words to a person go.

use adam_contract::text::v1beta1 as wire;
use bytes::Bytes;
use prost::{DecodeError, Message};

use crate::brain::Cause;

/// The name of the kind.
pub const KIND: &str = "adam.garam.sh/text/v1beta1";
/// The action that says a text.
pub const SAY: &str = "say";

/// What a text is said for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Purpose {
    /// It answers what a person said.
    #[default]
    Answer,
    /// It tells what became of the work, as after a stop.
    Report,
}

/// The arguments of `say`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Say {
    /// The words.
    pub text: String,
    /// What for.
    pub purpose: Purpose,
    /// The numbers of the inputs that it answers.
    pub answers: Vec<u64>,
    /// Why there is no more work, where a model's API is the reason.
    pub cause: Option<Cause>,
}

impl Say {
    /// The bytes of the arguments.
    #[must_use]
    pub fn encode(&self) -> Bytes {
        let purpose = match self.purpose {
            Purpose::Answer => wire::Purpose::Answer,
            Purpose::Report => wire::Purpose::Report,
        };
        let cause = match self.cause {
            None => wire::Cause::Unspecified,
            Some(Cause::KeyRefused) => wire::Cause::KeyRefused,
            Some(Cause::BalanceEmpty) => wire::Cause::BalanceEmpty,
            Some(Cause::UsageLimit) => wire::Cause::UsageLimit,
            Some(Cause::Other) => wire::Cause::Other,
        };
        let say = wire::Say {
            text: self.text.clone(),
            purpose: purpose.into(),
            answers: self.answers.clone(),
            cause: cause.into(),
        };
        say.encode_to_vec().into()
    }

    /// Reads the arguments.
    ///
    /// # Errors
    ///
    /// When they are no `say`.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let say = wire::Say::decode(bytes)?;
        let purpose = match say.purpose() {
            wire::Purpose::Report => Purpose::Report,
            wire::Purpose::Answer | wire::Purpose::Unspecified => Purpose::Answer,
        };
        let cause = match say.cause() {
            wire::Cause::Unspecified => None,
            wire::Cause::KeyRefused => Some(Cause::KeyRefused),
            wire::Cause::BalanceEmpty => Some(Cause::BalanceEmpty),
            wire::Cause::UsageLimit => Some(Cause::UsageLimit),
            wire::Cause::Other => Some(Cause::Other),
        };
        Ok(Self {
            text: say.text,
            purpose,
            answers: say.answers,
            cause,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_with_a_cause_reads_back() {
        let say = Say {
            text: "I stopped.".to_owned(),
            purpose: Purpose::Report,
            answers: vec![3, 4],
            cause: Some(Cause::UsageLimit),
        };
        assert_eq!(Say::decode(&say.encode()).unwrap(), say);
    }
}
