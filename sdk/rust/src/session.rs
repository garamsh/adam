//! Why a session with the core ended.

use std::io;

use crate::channel::ChannelError;

/// Why a session ended.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// The part asked for what cannot be said.
    #[error("not possible: {0}")]
    Misuse(&'static str),
    /// A socket or a frame failed.
    #[error(transparent)]
    Channel(#[from] ChannelError),
    /// The core did not take the plugin.
    #[error("the core refused the plugin: {0}")]
    Refused(String),
    /// The core ended or gave no sign of life in time. The plugin makes its devices neutral and
    /// ends.
    #[error("the core is lost")]
    CoreLost,
    /// The core sent something that the contract does not allow here.
    #[error("the core broke the contract: {0}")]
    Broken(&'static str),
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        Self::Channel(error.into())
    }
}
