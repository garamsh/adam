//! Does the actions of the kind `files` on the folders of a unit. Commands change the same folders
//! at the same time, so a path is walked part by part from an open folder, and what a part is
//! decided to be is what is used.
//!
//! Everything here blocks on the disk.

mod content;
mod names;
mod place;
mod stop;

use adam_sdk::key::Key;
use adam_sdk::kinds::files::{Act, Done, Reason};
use rustix::io::Errno;

/// The most bytes of one read or write.
pub const MAX_CONTENT: u64 = 8 << 20;

/// Why an action was not done. Nothing was changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refused {
    /// It failed in a way the kind names.
    Failed {
        /// Which way.
        reason: Reason,
        /// One sentence.
        message: String,
    },
    /// The kind does not allow the action.
    Invalid(String),
}

impl Refused {
    fn failed(reason: Reason, message: impl Into<String>) -> Self {
        Self::Failed {
            reason,
            message: message.into(),
        }
    }
}

/// What stops the work on a path.
enum Stop {
    /// The system said it.
    System(Errno),
    /// It is decided already.
    Refused(Refused),
}

impl From<Errno> for Stop {
    fn from(errno: Errno) -> Self {
        Self::System(errno)
    }
}

impl From<Refused> for Stop {
    fn from(refused: Refused) -> Self {
        Self::Refused(refused)
    }
}

impl Stop {
    /// Whether nothing is at the name.
    fn is_missing(&self) -> bool {
        matches!(self, Self::System(Errno::NOENT))
    }

    /// Why an action on `name` failed.
    fn at(self, name: &str) -> Refused {
        let errno = match self {
            Self::Refused(refused) => return refused,
            Self::System(errno) => errno,
        };
        let reason = match errno {
            Errno::NOENT => Reason::NotFound,
            Errno::NOTDIR | Errno::ISDIR | Errno::NXIO => Reason::WrongType,
            Errno::ACCESS | Errno::PERM | Errno::ROFS => Reason::NoRight,
            Errno::NOSPC | Errno::DQUOT => Reason::NoRoom,
            _ => Reason::Unspecified,
        };
        Refused::failed(reason, format!("{name}: {errno}"))
    }
}

/// A folder that the unit was given.
#[derive(Clone, Debug)]
pub struct Root {
    /// Absolute, with no `.` or `..` part and no `/` at its end.
    pub path: String,
    /// Whether it may be changed.
    pub writable: bool,
}

/// The folders of one unit.
#[derive(Debug)]
pub struct Files {
    folder: String,
    roots: Vec<Root>,
}

impl Files {
    /// The files of a unit. A relative path starts at `folder`, and nothing outside `roots` is
    /// reached.
    pub fn new(folder: impl Into<String>, roots: Vec<Root>) -> Self {
        Self {
            folder: folder.into(),
            roots,
        }
    }

    /// Does an action. `key` is the action's, so that a write that comes again after a crash takes
    /// up what the first one left.
    ///
    /// # Errors
    ///
    /// When it was not done.
    pub fn act(&self, key: &Key, act: &Act) -> Result<Done, Refused> {
        match act {
            Act::Read {
                path,
                offset,
                max_bytes,
            } => self.read(path, *offset, *max_bytes),
            Act::Write {
                path,
                from,
                to,
                content,
            } => self.write(key, path, from, to, content),
            Act::Remove { path, digest } => self.remove(path, digest),
            Act::List { path } => self.list(path),
            Act::Search { path, pattern } => self.search(path, pattern),
        }
    }
}
