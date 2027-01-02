//! The suite of the kind that the part brings, run against it.

use std::collections::BTreeMap;
use std::path::Path;

use adam_conformance_link::part::Part;
use adam_conformance_link::suite::skills;

#[test]
fn the_skills_suite_passes() {
    let part = Part {
        program: Path::new(env!("CARGO_BIN_EXE_adam-skills")).to_owned(),
        arguments: Vec::new(),
        settings: BTreeMap::new(),
        folder_shell: None,
    };
    let failed: Vec<String> = skills::CHECKS
        .iter()
        .filter_map(|check| {
            let why = check.pass(&part).err()?;
            Some(format!("{}: {}", check.name, why.0))
        })
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
