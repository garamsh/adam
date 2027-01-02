//! The sandbox of a PC: a unit with a `command` device, which has the launcher open one box for each
//! script, and a `files` device, which works on the folders of those boxes itself.
//!
//! [`run`] is the whole part: it takes its link and its settings and reads nothing else.

pub mod boxes;
mod commands;
pub mod files;
mod kind;
mod service;

use std::path::PathBuf;

use adam_sdk::connection::{Connection, Program};
use adam_sdk::device::{Kind, KindError};
use adam_sdk::kinds::{command, files as files_kind};
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;

/// What the part is told at its start.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The name of the unit.
    pub unit: String,
    /// The launcher's socket for a part that may open boxes.
    pub boxes: PathBuf,
}

/// Why the part ended other than by the loss of the core.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A kind cannot be read.
    #[error(transparent)]
    Kind(#[from] KindError),
    /// The link to the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The launcher broke the contract, or has another unit now.
    #[error("the launcher {0}")]
    Launcher(String),
}

/// Runs the sandbox until the link to the core ends. What runs in boxes goes on after that. A core
/// that falls silent is waited for, over the same link.
///
/// # Errors
///
/// When the core or the launcher does not keep the contract.
pub async fn run(link: Link, settings: Settings) -> Result<(), Error> {
    let program = Program {
        name: "adam-sandbox".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let kinds = vec![
        Kind::common(command::KIND)?,
        Kind::common(files_kind::KIND)?,
    ];
    let connection = Connection::open(link, program, kinds).await?;
    match service::serve(connection, settings).await {
        Err(Error::Session(SessionError::CoreLost)) => Ok(()),
        served => served,
    }
}
