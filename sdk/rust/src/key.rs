//! The name of one action for good.

use std::fmt;
use std::str::FromStr;

/// Most bytes of a key as text.
const LONGEST: usize = 64;

/// The name of one action. The same action is asked for again under the same name, and no other one
/// ever has it. What is in it is not a part's to read: it is compared, written as text and read
/// back.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

/// A text that is no key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a key of an action")]
pub struct NotAKey;

impl FromStr for Key {
    type Err = NotAKey;

    fn from_str(text: &str) -> Result<Self, NotAKey> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        let fits = !text.is_empty() && text.len() <= LONGEST && text.bytes().all(allowed);
        fits.then(|| Self(text.to_owned())).ok_or(NotAKey)
    }
}

impl Key {
    /// The key of the action that the Link contract names with these two numbers, as its messages
    /// name another action: a signal its `start`.
    pub fn numbered(origin: u64, number: u64) -> Self {
        Self(format!("{origin:x}-{number:x}"))
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where the names of one brain's actions come from, for as long as its memory lasts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Origin(String);

impl Origin {
    pub(crate) fn of(prefix: &str) -> Self {
        Self(prefix.to_owned())
    }

    /// What the names of all its actions begin with.
    pub fn as_prefix(&self) -> &str {
        &self.0
    }

    /// Whether the action under `key` is one of this brain's.
    pub fn made(&self, key: &Key) -> bool {
        key.0.starts_with(&self.0)
    }
}
