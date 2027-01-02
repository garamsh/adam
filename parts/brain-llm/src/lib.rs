//! The brain of a body that thinks with a model behind an API.

pub mod mind;
pub mod provider;
mod serve;

pub use serve::{ServeError, serve};
