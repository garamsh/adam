//! The contracts of Adam as Rust types, made from the .proto files in `contract/proto/`.

pub mod unknown;

mod generated {
    #![expect(
        clippy::allow_attributes,
        clippy::allow_attributes_without_reason,
        clippy::large_enum_variant,
        dead_code,
        reason = "the generator writes these"
    )]
    include!(concat!(env!("OUT_DIR"), "/contract.rs"));
}

pub use generated::adam::{body, core, launcher, start, text};

/// The serialized descriptors of every contract, with its options.
pub const DESCRIPTORS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/contract.binpb"));
