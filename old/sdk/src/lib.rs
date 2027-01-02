//! The SDK of the contract between a plugin and the core (`adam.plugin`), which the parts and the core of
//! v0.1 speak: frames, sockets and descriptors, the receiver's check, the session that puts them
//! together, and the way in for devices that a host holds. It goes when the new body takes the place
//! of the old one.

pub mod attach;
#[doc(hidden)]
pub mod carry;
pub mod channel;
pub mod descriptors;
pub mod frame;
pub mod link;
pub mod pool;
pub mod receive;
mod scan;
pub mod session;
pub mod start;
pub mod unapplied;
