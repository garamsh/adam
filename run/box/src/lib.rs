//! A box runs one program apart from the machine and keeps on the disk what becomes of it, so that a
//! launcher that was started anew can tell.
//!
//! A box has a folder, its [`Record`]. The supervisor is the first process in the box: it makes the
//! start mark in the record, starts the program only when it made it, and writes the end there.

mod memory;
mod record;
pub mod stop;

pub use record::{Cause, End, Record, RecordError, State, Status};

/// The group of the user's processes in which boxes and the core share the processor by weight.
const SLICE: &str = "adam.slice";
