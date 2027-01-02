//! The connection to one tool server, as a device of the kind `tools`. It keeps the server's list
//! of tools and turns one call into one end.

mod server;
mod service;
mod settings;

use adam_sdk::connection::{Connection, Program};
use adam_sdk::device::{Kind, KindError};
use adam_sdk::given::Given;
use adam_sdk::kinds::tools;
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;

pub use settings::Settings;

/// Why the connection ended.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The SDK lacks the kind.
    #[error(transparent)]
    Kind(#[from] KindError),
    /// The session with the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The server can never be reached with these settings.
    #[error("the tool server's settings: {0}")]
    Server(String),
}

/// Serves the tool server of `given` over `link` until the core is lost.
///
/// # Errors
///
/// When the session with the core fails, or no server can be reached with these settings.
pub async fn run(link: Link, given: &Given, settings: Settings) -> Result<(), Error> {
    let server = server::Server::new(&settings)?;
    let program = Program {
        name: "adam-tools".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let connection = Connection::open(link, program, vec![Kind::common(tools::KIND)?]).await?;
    match service::serve(connection, server, given.plugin.clone(), settings).await {
        Err(Error::Session(SessionError::CoreLost)) => Ok(()),
        ended => ended,
    }
}
