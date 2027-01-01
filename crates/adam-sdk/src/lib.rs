//! What a plugin and the core need to speak the Plugin contract: frames, sockets and descriptors,
//! what a plugin inherits, the receiver's check, what a checker reads, a session that puts them together,
//! and the way in for devices that a host holds.

pub mod attach;
#[doc(hidden)]
pub mod carry;
pub mod channel;
pub mod descriptors;
pub mod frame;
pub mod judge;
pub mod receive;
mod scan;
pub mod session;
pub mod start;
pub mod unapplied;
