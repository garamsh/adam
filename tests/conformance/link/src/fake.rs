//! Stand-ins that keep the contract, and can be made to break one rule each, so that a check can be shown to
//! notice. [`brain`] is one to try a body with, and [`model`] a model's API for a brain that asks one.

pub mod brain;
pub mod core;
pub mod device;
pub mod model;
pub mod skills;
pub mod user;
