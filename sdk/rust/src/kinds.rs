//! The messages of the common kinds as types of the SDK. `command` and `files` are here; the others
//! follow.

pub mod command;
pub mod files;
pub mod tools;

/// The messages of the common kinds as the Link contract has them: what [`Link::words`] brings as
/// the arguments of an action and takes as values and ends. A part of such a link names a kind and
/// its actions by the modules above, and reads and writes the bytes with these.
///
/// [`Link::words`]: crate::link::Link::words
pub mod messages {
    pub use adam_kinds::{command, files, tools};
}
