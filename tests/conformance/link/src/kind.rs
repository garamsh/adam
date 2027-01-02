//! `never.seen/lamp/v1`, the kind that the suite and its fakes speak of. `proto/never_seen/lamp.proto` says
//! what it is, and here are its messages as Rust types.

use adam_link::Kind;
use sha2::{Digest, Sha256};

/// Its name.
pub const NAME: &str = "never.seen/lamp/v1";
/// Number of the action `glow`.
pub const GLOW: u32 = 1;
/// Number of the stream `asked`.
pub const ASKED: u32 = 1;

/// The package, as a part that brings the kind would send it.
pub const PACKAGE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/lamp.binpb"));

/// The arguments of `glow`.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Glow {
    /// 1 to 100.
    #[prost(uint32, tag = "1")]
    pub level: u32,
    /// How long it takes, up to 60,000.
    #[prost(uint32, tag = "2")]
    pub for_ms: u32,
}

/// An event of `asked`.
#[derive(Clone, PartialEq, prost::Message)]
pub struct Asked {
    /// As [`Glow::level`].
    #[prost(uint32, tag = "1")]
    pub level: u32,
    /// As [`Glow::for_ms`].
    #[prost(uint32, tag = "2")]
    pub for_ms: u32,
}

/// The exact version of the kind.
pub fn version() -> Kind {
    let digest = Sha256::digest(PACKAGE);
    let mut first = [0; 8];
    first.copy_from_slice(&digest[..8]);
    Kind {
        name: NAME.into(),
        minor: 0,
        digest: u64::from_le_bytes(first),
    }
}
