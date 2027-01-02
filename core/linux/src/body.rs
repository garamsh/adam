//! What the core does for a host that speaks the Body contract: the reading of a spec, and of the calls `GetInfo`,
//! `Halt`, `Resume` and `GetStatus`.

mod listen;
mod service;
pub mod spec;
mod unknown;

pub use service::{kinds, serve};
