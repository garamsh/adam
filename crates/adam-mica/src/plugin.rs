//! The connection toward the core: it registers one computer as a unit with a `command` and a
//! `files` device, does the actions the core sends, and reports what became of them.
//!
//! The session loop never waits for the computer: every call to it runs in a task of its own.

mod follower;
mod report;
mod settings;
mod unit;

use adam_contract::kind::{Package, PackageError};
use adam_contract::plugin::v1alpha1::{Hello, Role};
use adam_sdk::session::{CONTRACT, Session, SessionError};
use adam_sdk::start::Inherited;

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
    /// The session with the core failed.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// A kind's package cannot be read.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// The runtime failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Runs the plugin until the core is lost. Commands go on in the computer after that.
pub async fn run(inherited: Inherited) -> Result<(), PluginError> {
    let settings = settings::read(&inherited.info)?;
    let mut packages = Package::common()?;
    packages.retain(|package| unit::KINDS.contains(&package.version.name.as_str()));
    let hello = Hello {
        contract: CONTRACT.to_owned(),
        program: "adam-mica".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        role: Role::Connection.into(),
        kinds: packages.iter().map(|p| p.version.clone()).collect(),
        features: Vec::new(),
    };
    let session = Session::open(inherited.main, inherited.halt, hello, packages).await?;
    match unit::serve(session, &inherited.info.plugin, settings).await {
        Err(PluginError::Session(SessionError::CoreLost)) => Ok(()),
        served => served,
    }
}
