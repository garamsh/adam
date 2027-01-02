//! The repeat key: the name of one action for good (`adam/core/v1beta1/action.proto`).

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

/// Most bytes of a key.
const LONGEST: usize = 64;

/// A repeat key: `[a-z0-9-]`, at most 64 bytes, so that it can be the name of a folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

/// A text that is no repeat key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a repeat key")]
pub struct NotAKey;

impl Key {
    /// The key of a step of a call that the answer in this record made. A brain written in Go
    /// makes them so too, so its log names the same actions.
    ///
    /// # Errors
    ///
    /// When the prefix makes no key.
    pub fn of_call(prefix: &str, record: u64, call: usize, step: usize) -> Result<Self, NotAKey> {
        format!("{prefix}{record}-{call}-{step}").parse()
    }

    /// The key of the text that the answer in this record says.
    ///
    /// # Errors
    ///
    /// When the prefix makes no key.
    pub fn of_text(prefix: &str, record: u64) -> Result<Self, NotAKey> {
        format!("{prefix}{record}").parse()
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether the brain with this prefix made it.
    pub fn starts_with(&self, prefix: &str) -> bool {
        self.0.starts_with(prefix)
    }
}

impl FromStr for Key {
    type Err = NotAKey;

    fn from_str(text: &str) -> Result<Self, NotAKey> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let fits = !text.is_empty() && text.len() <= LONGEST && text.bytes().all(allowed);
        fits.then(|| Self(text.to_owned())).ok_or(NotAKey)
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Borrow<str> for Key {
    fn borrow(&self) -> &str {
        &self.0
    }
}
