//! The words of the Link contract and the rules of a kind as Rust types, made from the .proto files in
//! `contract/proto/`. Without `std`, since a chip speaks them too.
#![no_std]

extern crate alloc;

mod generated {
    include!(concat!(env!("OUT_DIR"), "/link.rs"));
}

pub use generated::adam::kind::v1beta2 as kind;
pub use generated::adam::link::v1alpha1::*;
pub use prost::{DecodeError, Message};
