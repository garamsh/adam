//! The core of a body. It knows no kind, no brain and no connection by name. So far its journal,
//! which is what it keeps on the disk and what may be sent once it is there; the devices of a run,
//! against which each action is checked; what waits to be written to a plugin; when a plugin is
//! started and ended; and the program that starts them and keeps their sessions.

#![deny(clippy::print_stderr, reason = "see `log::line`")]

pub mod body;
pub mod checkers;
pub mod devices;
pub mod host;
pub mod journal;
pub mod key;
pub mod log;
pub mod queue;
pub mod run;
pub mod stop;
pub mod supervise;
