//! A box runs one program apart from the machine and keeps on the disk what becomes of it, so that a
//! launcher that was started anew can tell.
//!
//! A box has a folder, its [`Record`]. The supervisor is the first process in the box: it makes the
//! start mark in the record, starts the program only when it made it, and writes the end there.

mod apart;
mod filter;
mod maker;
mod memory;
mod place;
mod record;
pub mod stop;
mod supervise;
mod sys;
mod wall;

use std::num::NonZeroU64;
use std::os::fd::BorrowedFd;
use std::time::Duration;

pub use filter::{FAMILIES, filter};
pub use maker::{BoxError, Maker, Tools, memory, own_session};
pub use place::{leads, link_in, open_behind_no_link};
pub use record::{Cause, End, Record, RecordError, State, Status};

/// The group of the user's processes in which boxes and the core share the processor by weight.
const SLICE: &str = "adam.slice";

/// The first argument of the program that is a box's supervisor: on it the program calls
/// [`supervise`] and does nothing else.
pub const VERB: &str = "supervise";

/// Where programs of a box with a gateway find it, on the box's own loopback.
pub const PROXY_ADDRESS: &str = "127.0.0.1:3128";

/// The most processes and threads of a box.
pub const MAX_TASKS: u32 = 4096;

/// Where a box has its supervisor. Nothing else is put at, over or below it.
const SUPERVISOR_PATH: &str = "/run/adam/supervisor";

pub use supervise::{alone, end_all, supervise};
pub use wall::{HOME_TARGET, Program, RUN_FOLDER, Wall, WallError, machine_files};

/// One thing a box holds.
#[derive(Debug)]
pub struct Mount<'a> {
    /// Where the box sees it.
    pub target: String,
    /// What is there.
    pub content: Content<'a>,
}

/// What a [`Mount`] puts at its target.
#[derive(Debug)]
pub enum Content<'a> {
    /// An open file or folder. The box gets this one, whatever its name leads to by now.
    Open {
        /// The file.
        file: BorrowedFd<'a>,
        /// Whether the box may change it.
        writable: bool,
    },
    /// A small read-only file of this content.
    Data(Vec<u8>),
    /// A symbolic link to this.
    Link(String),
}

/// Where the output of a program goes.
#[derive(Clone, Copy, Debug)]
pub struct Output<'a> {
    /// The file that gets standard output and standard error.
    pub file: BorrowedFd<'a>,
    /// How many bytes go to it; the others are counted.
    pub most: u64,
}

/// What a box holds and runs. The caller keeps its files and may close them after [`Maker::start`].
#[derive(Debug, Default)]
pub struct Spec<'a> {
    /// Put in in this order, over the empty root of the box.
    pub mounts: Vec<Mount<'a>>,
    /// The program and its arguments. A name without a slash is looked up in the `PATH` of
    /// `environment`.
    pub command: Vec<String>,
    /// All of the program's, each `NAME=value`.
    pub environment: Vec<String>,
    /// Where it starts, as the box sees it.
    pub directory: String,
    /// Ends the time in which it may start.
    pub start_within: Option<Duration>,
    /// The program's descriptors, from 0 on.
    pub inherit: Vec<BorrowedFd<'a>>,
    /// When set, standard output and standard error are not in `inherit`: they follow it.
    pub output: Option<Output<'a>>,
    /// A Unix socket in the box to which connections to [`PROXY_ADDRESS`] go.
    pub gateway: Option<String>,
    /// Kept open by the supervisor for as long as the box lives; they reach no program.
    pub held: Vec<BorrowedFd<'a>>,
    /// The most memory in bytes.
    pub max_memory: Option<NonZeroU64>,
    /// The weight against other boxes; 100 when not set.
    pub cpu_weight: Option<u32>,
}
