//! The messages of the kinds `command` and `files` as they cross the link, to and from the types
//! that the rest of the part works with.

use adam_sdk::kinds::files::{Act, Done, Entry, EntryType, From, Reason};
use adam_sdk::kinds::messages::files as wire;
use bytes::Bytes;
use prost::{DecodeError, Message};

/// Reads the arguments of an action on files. A write has no content yet: it comes in pieces.
/// `None` when the kind has no action of this name.
pub(crate) fn act(action: &str, bytes: Bytes) -> Result<Option<Act>, DecodeError> {
    use adam_sdk::kinds::files::{LIST, READ, REMOVE, SEARCH, WRITE};
    Ok(Some(match action {
        READ => {
            let read = wire::Read::decode(bytes)?;
            Act::Read {
                path: read.path,
                offset: read.offset,
                max_bytes: read.max_bytes,
            }
        }
        WRITE => {
            let write = wire::Write::decode(bytes)?;
            let from = match write.from {
                Some(wire::write::From::Digest(digest)) => From::Digest(digest.into()),
                Some(wire::write::From::Absent(true)) => From::Absent,
                Some(wire::write::From::Absent(false)) | None => From::Unsaid,
            };
            Act::Write {
                path: write.path,
                from,
                to: write.to.into(),
                content: Bytes::new(),
            }
        }
        REMOVE => {
            let remove = wire::Remove::decode(bytes)?;
            Act::Remove {
                path: remove.path,
                digest: remove.digest.into(),
            }
        }
        LIST => Act::List {
            path: wire::List::decode(bytes)?.path,
        },
        SEARCH => {
            let search = wire::Search::decode(bytes)?;
            Act::Search {
                path: search.path,
                pattern: search.pattern,
            }
        }
        _ => return Ok(None),
    }))
}

/// The bytes that a done action gives, which are the content of a read, and the detail of its end.
pub(crate) fn done(done: Done) -> (Bytes, Bytes) {
    let mut given = Bytes::new();
    let detail = match done {
        Done::Read {
            content,
            digest,
            size,
        } => {
            given = content;
            let digest = digest.into();
            wire::ReadEnd { digest, size }.encode_to_vec()
        }
        Done::Write { was_there } => wire::WriteEnd { was_there }.encode_to_vec(),
        Done::Remove { was_gone } => wire::RemoveEnd { was_gone }.encode_to_vec(),
        Done::List { entries, cut } => {
            let entries = entries.into_iter().map(entry).collect();
            wire::ListEnd { entries, cut }.encode_to_vec()
        }
        Done::Search { paths, cut } => wire::SearchEnd { paths, cut }.encode_to_vec(),
    };
    (given, detail.into())
}

fn entry(entry: Entry) -> wire::Entry {
    let entry_type = match entry.entry_type {
        EntryType::Other => wire::EntryType::Unspecified,
        EntryType::File => wire::EntryType::File,
        EntryType::Folder => wire::EntryType::Folder,
        EntryType::Link => wire::EntryType::Link,
    };
    wire::Entry {
        path: entry.path,
        r#type: entry_type.into(),
        size: entry.size,
    }
}

/// The detail of the end of an action on files that failed.
pub(crate) fn failure(reason: Reason) -> Bytes {
    use wire::FailureReason as R;
    let mut failure = wire::Failure::default();
    let reason = match reason {
        Reason::Unspecified => R::Unspecified,
        Reason::NotFound => R::NotFound,
        Reason::WrongType => R::WrongType,
        Reason::OtherContent(digest) => {
            failure.digest = digest.into();
            R::OtherContent
        }
        Reason::Link(leads_to) => {
            failure.leads_to = leads_to;
            R::Link
        }
        Reason::NoRight => R::NoRight,
        Reason::TooLarge => R::TooLarge,
        Reason::NoRoom => R::NoRoom,
    };
    failure.reason = reason.into();
    failure.encode_to_vec().into()
}
