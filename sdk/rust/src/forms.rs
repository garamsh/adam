//! The types of `forms/`.

pub(crate) use generated::adam::sdk::{command, files};

#[expect(dead_code, reason = "the generator writes these")]
mod generated {
    include!(concat!(env!("OUT_DIR"), "/forms.rs"));
}
