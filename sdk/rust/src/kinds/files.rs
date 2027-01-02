//! The kind `files`: the files of a computer. A digest is the SHA-256 of a file's whole content.

use adam_contract::files::v1beta1 as wire;
use bytes::Bytes;
use prost::{DecodeError, Message};

/// The kind's name.
pub const KIND: &str = "adam.garam.sh/files/v1beta1";
/// The action type that reads a file or a part of it.
pub const READ: &str = "read";
/// The action type that brings a file from one content to another.
pub const WRITE: &str = "write";
/// The action type that removes a file.
pub const REMOVE: &str = "remove";
/// The action type that lists a folder.
pub const LIST: &str = "list";
/// The action type that finds files below a folder by their path.
pub const SEARCH: &str = "search";

/// What a `files` device says of itself at registration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Values {
    /// What a relative path starts from.
    pub folder: String,
    /// The largest content of one read or write.
    pub max_content_bytes: u64,
}

impl Values {
    /// The values of the device.
    pub fn encode(&self) -> Bytes {
        let values = wire::Values {
            folder: self.folder.clone(),
            max_content_bytes: self.max_content_bytes,
        };
        values.encode_to_vec().into()
    }
}

/// What has to be at a path before a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum From {
    /// A file with this digest.
    Digest(Bytes),
    /// Nothing.
    Absent,
    /// It is not said, or said wrongly. No write is done from it.
    Unsaid,
}

/// The arguments of an action of the kind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Act {
    /// `read`.
    Read {
        /// Which file.
        path: String,
        /// The first byte wanted.
        offset: u64,
        /// The most bytes wanted, 0 for as many as one read holds.
        max_bytes: u64,
    },
    /// `write`.
    Write {
        /// Which file.
        path: String,
        /// What has to be there now.
        from: From,
        /// The digest of the content.
        to: Bytes,
        /// The whole new content.
        content: Bytes,
    },
    /// `remove`.
    Remove {
        /// Which file.
        path: String,
        /// Its digest.
        digest: Bytes,
    },
    /// `list`.
    List {
        /// Which folder.
        path: String,
    },
    /// `search`.
    Search {
        /// Where to start.
        path: String,
        /// A glob against the path below it.
        pattern: String,
    },
}

impl Act {
    /// Reads the arguments of an action. `None` when the kind has no action of this type.
    ///
    /// # Errors
    ///
    /// When the bytes are no arguments of the action.
    pub fn decode(action: &str, bytes: &[u8]) -> Result<Option<Self>, DecodeError> {
        Ok(Some(match action {
            READ => {
                let read = wire::Read::decode(bytes)?;
                Self::Read {
                    path: read.path,
                    offset: read.offset,
                    max_bytes: read.max_bytes,
                }
            }
            WRITE => {
                let write = wire::Write::decode(bytes)?;
                let from = match write.from {
                    Some(wire::write::From::Digest(digest)) => From::Digest(digest),
                    Some(wire::write::From::Absent(true)) => From::Absent,
                    Some(wire::write::From::Absent(false)) | None => From::Unsaid,
                };
                Self::Write {
                    path: write.path,
                    from,
                    to: write.to,
                    content: write.content,
                }
            }
            REMOVE => {
                let remove = wire::Remove::decode(bytes)?;
                Self::Remove {
                    path: remove.path,
                    digest: remove.digest,
                }
            }
            LIST => Self::List {
                path: wire::List::decode(bytes)?.path,
            },
            SEARCH => {
                let search = wire::Search::decode(bytes)?;
                Self::Search {
                    path: search.path,
                    pattern: search.pattern,
                }
            }
            _ => return Ok(None),
        }))
    }
}

/// What an entry of a folder is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryType {
    /// A socket, a device or another thing.
    #[default]
    Other,
    /// A regular file.
    File,
    /// A folder.
    Folder,
    /// A symbolic link.
    Link,
}

/// One entry of a folder.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Entry {
    /// Absolute.
    pub path: String,
    /// What it is.
    pub entry_type: EntryType,
    /// Bytes, for a file.
    pub size: u64,
}

/// The detail of the end of an action that was done.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Done {
    /// Of a `read`.
    Read {
        /// The bytes from the offset on.
        content: Bytes,
        /// Of the whole file, from the same read.
        digest: Bytes,
        /// Bytes in the whole file.
        size: u64,
    },
    /// Of a `write`.
    Write {
        /// The file was at the new content already.
        was_there: bool,
    },
    /// Of a `remove`.
    Remove {
        /// Nothing was there.
        was_gone: bool,
    },
    /// Of a `list`.
    List {
        /// Sorted by path.
        entries: Vec<Entry>,
        /// There are more.
        cut: bool,
    },
    /// Of a `search`.
    Search {
        /// Relative to the folder searched, sorted.
        paths: Vec<String>,
        /// There are more.
        cut: bool,
    },
}

impl Done {
    /// The detail of the end.
    pub fn encode(&self) -> Bytes {
        match self {
            Self::Read {
                content,
                digest,
                size,
            } => wire::ReadEnd {
                content: content.clone(),
                digest: digest.clone(),
                size: *size,
            }
            .encode_to_vec(),
            Self::Write { was_there } => wire::WriteEnd {
                was_there: *was_there,
            }
            .encode_to_vec(),
            Self::Remove { was_gone } => wire::RemoveEnd {
                was_gone: *was_gone,
            }
            .encode_to_vec(),
            Self::List { entries, cut } => wire::ListEnd {
                entries: entries.iter().map(entry).collect(),
                cut: *cut,
            }
            .encode_to_vec(),
            Self::Search { paths, cut } => wire::SearchEnd {
                paths: paths.clone(),
                cut: *cut,
            }
            .encode_to_vec(),
        }
        .into()
    }
}

fn entry(entry: &Entry) -> wire::Entry {
    let entry_type = match entry.entry_type {
        EntryType::Other => wire::EntryType::Unspecified,
        EntryType::File => wire::EntryType::File,
        EntryType::Folder => wire::EntryType::Folder,
        EntryType::Link => wire::EntryType::Link,
    };
    wire::Entry {
        path: entry.path.clone(),
        r#type: entry_type.into(),
        size: entry.size,
    }
}

/// Why an action on a file failed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Reason {
    /// None of the others; the end's sentence says it.
    #[default]
    Unspecified,
    /// Nothing is at the path.
    NotFound,
    /// What is at the path is not of the type the action needs.
    WrongType,
    /// The file is not at the content that was named. Holds the digest that is there, empty when
    /// nothing is.
    OtherContent(Bytes),
    /// The path passes a symbolic link. Holds where it leads.
    Link(String),
    /// No right to it, or it is outside what the unit was given.
    NoRight,
    /// More than one read or write holds.
    TooLarge,
    /// The disk is full.
    NoRoom,
}

impl Reason {
    /// Reads the detail of the end of an action that failed.
    ///
    /// # Errors
    ///
    /// When the bytes are no failure of a file.
    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        use wire::FailureReason as R;
        let failure = wire::Failure::decode(bytes)?;
        Ok(match failure.reason() {
            R::Unspecified => Self::Unspecified,
            R::NotFound => Self::NotFound,
            R::WrongType => Self::WrongType,
            R::OtherContent => Self::OtherContent(failure.digest),
            R::Link => Self::Link(failure.leads_to),
            R::NoRight => Self::NoRight,
            R::TooLarge => Self::TooLarge,
            R::NoRoom => Self::NoRoom,
        })
    }

    /// The detail of the end of an action that failed.
    pub fn encode(&self) -> Bytes {
        use wire::FailureReason as R;
        let mut failure = wire::Failure::default();
        let reason = match self {
            Self::Unspecified => R::Unspecified,
            Self::NotFound => R::NotFound,
            Self::WrongType => R::WrongType,
            Self::OtherContent(digest) => {
                failure.digest = digest.clone();
                R::OtherContent
            }
            Self::Link(leads_to) => {
                failure.leads_to.clone_from(leads_to);
                R::Link
            }
            Self::NoRight => R::NoRight,
            Self::TooLarge => R::TooLarge,
            Self::NoRoom => R::NoRoom,
        };
        failure.reason = reason.into();
        failure.encode_to_vec().into()
    }
}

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
        // An end in another form of the kind can read as one of this, with more than the file.
        if end.content.len() as u64 > end.size {
            #[expect(
                deprecated,
                reason = "prost has no other way to make an error of one's own"
            )]
            return Err(DecodeError::new("more content than the file has"));
        }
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
    fn a_write_that_says_nothing_of_what_is_there_is_unsaid() {
        for from in [None, Some(wire::write::From::Absent(false))] {
            let write = wire::Write {
                from,
                ..wire::Write::default()
            };
            let read = Act::decode(WRITE, &write.encode_to_vec());
            assert!(
                matches!(
                    read,
                    Ok(Some(Act::Write {
                        from: From::Unsaid,
                        ..
                    }))
                ),
                "{read:?}"
            );
        }
    }

    #[test]
    fn an_end_with_more_content_than_the_file_has_is_none() {
        let content = Content {
            content: Bytes::from_static(&[1; 32]),
            digest: Bytes::new(),
            size: 0,
        };
        assert!(Content::decode(&content.encode()).is_err());
    }

    #[test]
    fn an_action_of_another_kind_is_none() {
        assert_eq!(Act::decode("start", &[]), Ok(None));
    }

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
