//! The SDK of Adam. A part is written with [`connection`] or [`brain`] over a [`link::Link`]:
//! it names no message of the contracts, so that a change of them is made here. [`start`] is for
//! the thin program that reads what the process inherited.
//!
//! Below these are frames, sockets and descriptors, the receiver's check, the session that puts
//! them together, and the way in for devices that a host holds.

pub mod attach;
pub mod brain;
#[doc(hidden)]
pub mod carry;
pub mod channel;
pub mod connection;
pub mod descriptors;
pub mod device;
pub mod end;
pub mod frame;
pub mod given;
pub mod key;
pub mod kinds;
pub mod link;
pub mod moment;
pub mod pool;
pub mod receive;
mod scan;
pub mod session;
pub mod start;
pub mod unapplied;
