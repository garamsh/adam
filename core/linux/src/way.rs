//! The ways between the core and its parts, and the loop that runs the deciding part.
//!
//! Who is at the other end of a way is settled when it is made: whoever makes it names the part, and hands the
//! other end to that part alone. Nothing that comes over a way says whose it is.
//!
//! Large pictures in shared memory would go beside a socket way, once the core has pools.

mod queue;
mod run;
mod socket;
mod start;

pub use queue::{Local, NotForgotten, Refused};
pub use run::{Configured, Remote, Run, Seen};
pub use socket::{PartSockets, read_word, write_word};
pub use start::start;
