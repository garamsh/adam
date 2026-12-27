//! The MICA connection's computer side: the `files` kind of one computer over MICA's node API v1.
//!
//! What speaks to the core is not here: a caller hands each action to [`Computer`] and reports what
//! it answers.

pub mod api;
mod computer;
pub mod files;

pub use computer::{Computer, ConnectError, Settings};
