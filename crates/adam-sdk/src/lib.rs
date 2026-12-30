//! What a plugin and the core need to speak the Plugin contract: frames, sockets and descriptors,
//! what a plugin inherits, the receiver's check, and a session that puts them together.

pub mod channel;
pub mod descriptors;
pub mod frame;
pub mod receive;
mod scan;
pub mod session;
pub mod start;
pub mod unapplied;
