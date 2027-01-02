//! The connection toward the core: it registers one computer as a unit with a `command` and a
//! `files` device, does the actions the core sends, and reports what became of them.
//!
//! The session loop never waits for the computer: every call to it runs in a task of its own.

mod follower;
mod report;
mod settings;
mod unit;

use adam_sdk::connection::{Connection, Program};
use adam_sdk::device::{Kind, KindError};
use adam_sdk::given::Part;
use adam_sdk::kinds::{command, files};
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;

use crate::computer::ConnectError;
pub use settings::SettingsError;

/// Why the plugin ended other than by the loss of the core.
#[derive(Debug, thiserror::Error)]
pub enum PluginError {
    /// The spec's settings cannot be used.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// The computer cannot be used.
    #[error(transparent)]
    Connect(#[from] ConnectError),
    /// The link to the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// A kind cannot be read.
    #[error(transparent)]
    Kind(#[from] KindError),
    /// The core's mark cannot be written down beside the memory of the computer.
    #[error("the mark of the memory cannot be written down: {0}")]
    Mark(crate::command::Error),
}

/// Runs the plugin until the link to the core ends. Commands go on in the computer after that.
///
/// # Errors
///
/// When the settings name no computer, the computer cannot be used, or the core does not keep the
/// contract.
pub async fn run(link: Link, part: &Part) -> Result<(), PluginError> {
    let settings = settings::read(part)?;
    let program = Program {
        name: "adam-mica".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let kinds = vec![Kind::common(command::KIND)?, Kind::common(files::KIND)?];
    let connection = Connection::open(link, program, kinds).await?;
    match unit::serve(connection, &part.name, settings).await {
        Err(PluginError::Session(SessionError::CoreLost)) => Ok(()),
        served => served,
    }
}
