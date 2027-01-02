//! What a body's launcher keeps and decides: what is started, what it is given, and what stays on
//! the disk, so that a launcher that was started anew can go on.

mod commands;
mod disk;
mod environment;
mod given;
mod identity;
mod layout;
mod machine;
mod mounts;
mod outside;
mod programs;

pub use commands::{BoxName, CommandError, Commands};
pub use disk::DiskError;
pub use environment::{CA_TARGET, EnvironmentError, Reach, Secret, command, plugin};
pub use given::{BodyPrograms, Given, GivenError, Source};
pub use identity::{agent_folder, own_mark};
pub use layout::Layout;
pub use machine::{Held, Machine, MachineError};
pub use mounts::{Mounts, trusted};
pub use outside::{UnknownProgram, program_of};
pub use programs::{ProgramError, Programs};
