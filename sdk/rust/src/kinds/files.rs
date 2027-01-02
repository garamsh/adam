//! The kind `files`: the files of a computer. A digest is the SHA-256 of a file's whole content.

use adam_contract::files::v1beta1 as wire;
use bytes::Bytes;
use prost::{DecodeError, Message};

/// The name of the kind.
pub const KIND: &str = "adam.garam.sh/files/v1beta1";
/// The action that reads a file, or a part of it.
pub const READ: &str = "read";
/// The action that writes the whole content of a file.
pub const WRITE: &str = "write";

/// The digest of a file's whole content.
pub type Digest = [u8; 32];

/// The arguments of `read`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Read {
    /// Which file.
    pub path: String,
    /// The first byte wanted.
    pub offset: u64,
    /// The most bytes wanted. 0: to the end, as far as the device gives.
    pub max_bytes: u64,
}

impl Read {
    /// The bytes of the arguments.
    #[must_use]
    pub fn encode(&self) -> Bytes {
        let read = wire::Read {
            path: self.path.clone(),
            offset: self.offset,
            max_bytes: self.max_bytes,
        };
        read.encode_to_vec().into()
    }

    /// Reads the arguments.
    ///
    /// # Errors
    ///
    /// When they are no `read`.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let read = wire::Read::decode(bytes)?;
        Ok(Self {
            path: read.path,
            offset: read.offset,
            max_bytes: read.max_bytes,
        })
    }
}

/// What a `read` that ended `done` gives.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Content {
    /// The bytes asked for.
    pub content: Bytes,
    /// Of the whole file.
    pub digest: Bytes,
    /// Bytes in the whole file.
    pub size: u64,
}

impl Content {
    /// The bytes of the detail of an end.
    #[must_use]
    pub fn encode(&self) -> Bytes {
        let end = wire::ReadEnd {
            content: self.content.clone(),
            digest: self.digest.clone(),
            size: self.size,
        };
        end.encode_to_vec().into()
    }

    /// Reads the detail of an end.
    ///
    /// # Errors
    ///
    /// When it is none of a `read`.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let end = wire::ReadEnd::decode(bytes)?;
        Ok(Self {
            content: end.content,
            digest: end.digest,
            size: end.size,
        })
    }
}

/// The arguments of `write`. It changes the file only when it is at `from`, and a file that is
/// already at `to` ends `done`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Write {
    /// Which file.
    pub path: String,
    /// The digest that has to be there now, or nothing when no file may be.
    pub from: Option<Digest>,
    /// The digest of `content`.
    pub to: Digest,
    /// The whole content.
    pub content: Bytes,
}

impl Write {
    /// The bytes of the arguments.
    #[must_use]
    pub fn encode(&self) -> Bytes {
        let from = match self.from {
            Some(digest) => wire::write::From::Digest(Bytes::copy_from_slice(&digest)),
            None => wire::write::From::Absent(true),
        };
        let write = wire::Write {
            path: self.path.clone(),
            from: Some(from),
            to: Bytes::copy_from_slice(&self.to),
            content: self.content.clone(),
        };
        write.encode_to_vec().into()
    }

    /// Reads the arguments.
    ///
    /// # Errors
    ///
    /// When they are no `write`, or a digest of it is none.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let write = wire::Write::decode(bytes)?;
        #[expect(
            deprecated,
            reason = "prost has no other way to make an error of one's own"
        )]
        let digest = |bytes: &[u8]| {
            Digest::try_from(bytes).map_err(|_| DecodeError::new("a digest has 32 bytes"))
        };
        let from = match write.from {
            Some(wire::write::From::Digest(from)) => Some(digest(&from)?),
            Some(wire::write::From::Absent(_)) | None => None,
        };
        Ok(Self {
            path: write.path,
            from,
            to: digest(&write.to)?,
            content: write.content,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_of_a_new_file_and_of_an_old_one_read_back() {
        for from in [None, Some([1; 32])] {
            let write = Write {
                path: "a.txt".to_owned(),
                from,
                to: [2; 32],
                content: Bytes::from_static(b"hello"),
            };
            assert_eq!(Write::decode(&write.encode()).unwrap(), write);
        }
    }
}
