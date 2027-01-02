//! The contracts of Adam as Rust types, made from the .proto files in `contract/proto/`, and the packages of
//! the common kinds.

pub mod kind;
pub mod unknown;

mod generated {
    #![expect(
        clippy::allow_attributes,
        clippy::allow_attributes_without_reason,
        clippy::large_enum_variant,
        reason = "the generator writes these"
    )]
    include!(concat!(env!("OUT_DIR"), "/contract.rs"));
}

pub use generated::adam::{
    body, checker, command, core, files, keyboard, launcher, microphone, monitor, plugin, pointer,
    pool, speaker, start, text, tools,
};

/// The serialized descriptors of every contract and common kind, with their options.
pub const DESCRIPTORS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/contract.binpb"));
