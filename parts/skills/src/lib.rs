//! The skills of one source, as a device of the kind `skills`. It keeps the source's list and reads
//! one skill at a call. It writes nothing. The source is a folder or a tool server.

mod service;
mod settings;
mod source;

use adam_kinds::skills;
use adam_sdk::connection::{Connection, Program};
use adam_sdk::device::{Kind, KindError};
use adam_sdk::given;
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;

use source::Source;

pub use settings::{Invalid, Settings};

/// Why the part ended.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The SDK lacks the kind.
    #[error(transparent)]
    Kind(#[from] KindError),
    /// The session with the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The server of the source can never be reached with these settings.
    #[error(transparent)]
    Server(#[from] adam_tools::Error),
}

/// Serves the skills of `part` over `link` until the core is lost.
///
/// # Errors
///
/// When the session with the core fails.
pub async fn run(link: Link, part: &given::Part, settings: Settings) -> Result<(), Error> {
    let source = Source::open(settings.source)?;
    let program = Program {
        name: "adam-skills".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let kind = Kind::parse(skills::KIND.package)?;
    let connection = Connection::open(link, program, vec![kind]).await?;
    match service::serve(connection, source, part.name.clone()).await {
        Err(Error::Session(SessionError::CoreLost)) => Ok(()),
        ended => ended,
    }
}
