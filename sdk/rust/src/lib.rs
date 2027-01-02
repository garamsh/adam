//! The SDK of Adam. A part is written with [`connection`] or [`brain`] over a [`link::Link`]:
//! it names no message of the contracts, so that a change of them is made here. [`start`] is for
//! the thin program that reads what the process inherited.

pub mod brain;
pub mod channel;
pub mod connection;
mod descriptors;
pub mod device;
pub mod end;
mod forms;
pub mod frame;
pub mod given;
pub mod key;
pub mod kinds;
pub mod link;
pub mod moment;
pub mod session;
mod spoken;
pub mod start;
pub mod tunnel;
