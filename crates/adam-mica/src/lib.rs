//! The MICA connection: the `command` and `files` kinds of one computer over MICA's node API v1.
//!
//! [`plugin`] speaks to the core; [`Computer`] does the actions on the computer.

pub mod api;
pub mod command;
mod computer;
pub mod files;
mod guest;
pub mod plugin;
mod stop;

pub use computer::{Computer, ConnectError, Settings};
