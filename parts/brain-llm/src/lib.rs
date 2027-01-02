//! The brain of a body that thinks with a model behind an API.

pub mod mind;
pub mod provider;
mod serve;
mod settings;

pub use serve::{ServeError, serve};
pub use settings::{SettingsError, given};
