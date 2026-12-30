//! An arm of a kind that is defined here and nowhere else, and a brain that moves it from a script. The
//! arm is simulated: it follows targets that carry a time, and goes to its safe state by itself when
//! the brain, the core or the link is gone.

use std::io;
use std::path::PathBuf;

use adam_contract::kind::{Package, PackageError};
use adam_sdk::session::SessionError;

pub mod arm;
pub mod brain;
pub mod host;

/// The messages of the kind, made from `proto/`.
pub mod kind {
    include!(concat!(env!("OUT_DIR"), "/maker.arm.v1alpha1.rs"));
}

/// The name of the kind.
pub const KIND: &str = "maker.example/arm/v1alpha1";
/// The package of the kind, as a body's spec carries it.
pub const PACKAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/arm.binpb"));

/// The package, read.
pub fn package() -> Result<Package, PackageError> {
    Package::parse(PACKAGE)
}

/// Why the arm or the brain gave up.
#[derive(Debug, thiserror::Error)]
pub enum ArmError {
    /// A file.
    #[error("{0}: {1}")]
    File(PathBuf, #[source] io::Error),
    /// The session with the core.
    #[error(transparent)]
    Session(#[from] SessionError),
    /// The package of the kind.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// A setting of the brain.
    #[error("the setting `{0}` {1}")]
    Setting(&'static str, &'static str),
    /// The core does not take the arm.
    #[error("the core refused the arm: {0}")]
    Refused(String),
}
