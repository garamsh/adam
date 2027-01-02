//! Every kind of these tests, as the core reads it.

use adam_core_decide::Kind;

use crate::package::package;

const SOURCES: [&str; 4] = [
    include_str!("../never_seen/hose.proto"),
    include_str!("../never_seen/limb.proto"),
    include_str!("../never_seen/where.proto"),
    include_str!("../never_seen/wish.proto"),
];

pub fn kinds() -> Vec<Kind> {
    let packages = SOURCES.map(|source| package(source).unwrap());
    packages
        .iter()
        .map(|kind| Kind::parse(kind).unwrap())
        .collect()
}
