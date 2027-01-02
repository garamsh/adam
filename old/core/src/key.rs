//! The repeat key, which names one action for good.

use std::fmt;

/// Most bytes of a repeat key.
pub const MAX_KEY: usize = 64;

/// A repeat key: `[a-z0-9-]`, not empty, at most [`MAX_KEY`] bytes, so that it can be the name of a
/// folder.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RepeatKey(String);

/// The text is not a repeat key.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("a repeat key is 1 to {MAX_KEY} bytes of a-z, 0-9 and `-`")]
pub struct NotAKey;

impl RepeatKey {
    /// Reads a key.
    pub fn parse(text: &str) -> Result<Self, NotAKey> {
        let allowed = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
        if text.is_empty() || text.len() > MAX_KEY || !text.bytes().all(allowed) {
            return Err(NotAKey);
        }
        Ok(Self(text.to_owned()))
    }

    /// The key as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Length of what all keys of one conversation begin with: 12 characters and `-`.
const PREFIX: usize = 13;

/// What a key has in common with all others of its conversation.
pub fn prefix_of(key: &str) -> &str {
    key.get(..PREFIX).unwrap_or(key)
}

impl fmt::Display for RepeatKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_could_leave_its_folder_is_refused() {
        assert!(RepeatKey::parse("ab3-9").is_ok());
        assert!(RepeatKey::parse(&"a".repeat(MAX_KEY)).is_ok());
        for text in ["", "a/b", "..", "A", "a b", &"a".repeat(MAX_KEY + 1)] {
            assert_eq!(RepeatKey::parse(text), Err(NotAKey), "{text:?}");
        }
    }
}
