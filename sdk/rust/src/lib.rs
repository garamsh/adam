//! The SDK of Adam. A part is written with [`connection`] or [`brain`] over a [`link::Link`]:
//! it names no message of the contracts, so that a change of them is made here. [`start`] is for
//! the thin program that reads what the process inherited.
//!
//! Below these is the session of the contract that is spoken today, in `adam-sdk-old`.

pub mod brain;
pub mod connection;
pub mod device;
pub mod end;
pub mod given;
pub mod key;
pub mod kinds;
pub mod link;
pub mod moment;
mod spoken;
pub mod start;
pub mod tunnel;

pub use adam_sdk_old::{channel, pool, session};
