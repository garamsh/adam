//! The way to a model's API. The brain calls [`Provider`]; what stands behind it speaks to one
//! provider's API and asks nothing again by itself.

pub mod address;
pub mod anthropic;
pub mod door;
pub mod retry;

use std::future::Future;
use std::time::Duration;

use adam_sdk::brain::Cause;
use serde::{Deserialize, Serialize};

/// One part of a turn that the brain wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Block {
    /// Words.
    Text(String),
    /// What came of a call.
    Result {
        /// The [`Call::id`] it answers.
        call: String,
        /// What the model is told.
        text: String,
        /// The call did not do what it was asked.
        failed: bool,
    },
}

/// One turn of the conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Turn {
    /// A turn that the brain wrote: inputs, results and notes.
    Brain(Vec<Block>),
    /// A turn of the model.
    Model {
        /// [`Reply::raw`] as it came, which is sent back unchanged. Without it the turn is made of
        /// `text` and `calls`, as where a summary stands before it.
        raw: Option<String>,
        /// Its words.
        text: String,
        /// Its calls.
        calls: Vec<Call>,
    },
}

/// A tool that the model may call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tool {
    /// The name the model calls it by.
    pub name: String,
    /// When to use it.
    pub description: String,
    /// The JSON Schema of its input, as JSON text.
    pub schema: String,
}

/// One request to a model. The same request is sent as the same bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    /// The model's name, as the provider knows it.
    pub model: String,
    /// What the model is told before the conversation, or empty.
    pub system: String,
    /// The tools it may call.
    pub tools: Vec<Tool>,
    /// The conversation.
    pub turns: Vec<Turn>,
    /// The most tokens of the answer.
    pub max_tokens: u32,
    /// The model's window, by which a request that is too long is told.
    pub window: u32,
}

/// One call of a tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Call {
    /// The name of this call, which its result repeats.
    pub id: String,
    /// The tool.
    pub name: String,
    /// The input, as the JSON text the model wrote. It need not fit the tool's schema, and in an
    /// answer that was cut off it need not be JSON.
    pub input: String,
}

/// Why an answer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Stop {
    /// It is whole.
    Done,
    /// It was cut off at a limit of its length.
    CutOff,
    /// The model refused, or the provider's filter stopped it.
    Refused,
}

/// A whole answer of a model.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    /// The provider's answer as the provider takes it back.
    pub raw: String,
    /// Its words.
    pub text: String,
    /// Its calls, in the order the model gave.
    pub calls: Vec<Call>,
    /// Why it ended.
    pub stop: Stop,
}

/// What a call used, as the provider counted it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Tokens of the request that no cache held.
    pub input: u64,
    /// Tokens written to the cache.
    pub cache_write: u64,
    /// Tokens read from the cache.
    pub cache_read: u64,
    /// Tokens of the answer.
    pub output: u64,
}

/// What the brain does next about a failed call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// Asking again can help.
    Retry {
        /// The time the API named.
        after: Option<Duration>,
    },
    /// An answer that cannot be taken. The same request tends to bring the same answer, so it is
    /// asked again only a few times.
    Unreadable,
    /// It is not asked again.
    Rejected,
    /// The provider refused the key. A person is needed.
    KeyRefused,
    /// The request is too long for the model.
    TooLong,
    /// The box's gateway does not let the address be reached. A person is needed.
    Blocked,
}

/// A failed call. Its reason is written down and reported, so it holds no key and none of the
/// provider's words, which may name one.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{reason}")]
pub struct Failure {
    /// What to do.
    pub kind: FailureKind,
    /// Why there is no answer, as far as a status, a type or a code tells it.
    pub cause: Cause,
    /// In one sentence.
    pub reason: String,
}

/// A model that can be asked.
pub trait Provider {
    /// Asks for one answer and returns it whole. `used` holds what the provider has counted so
    /// far, also when the call fails or the future is dropped before it ends, which is how a call
    /// is given up.
    ///
    /// # Errors
    ///
    /// When there is no whole answer.
    fn answer(
        &self,
        request: &Request,
        used: &mut Usage,
    ) -> impl Future<Output = Result<Reply, Failure>>;
}
