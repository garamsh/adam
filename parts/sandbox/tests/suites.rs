//! The suites of the kinds that the sandbox brings, run against it.

use std::collections::BTreeMap;
use std::path::Path;

use adam_conformance_link::part::Part;
use adam_conformance_link::suite::command;

fn sandbox() -> Part {
    Part {
        program: Path::new(env!("CARGO_BIN_EXE_adam-sandbox")).to_owned(),
        arguments: Vec::new(),
        settings: BTreeMap::new(),
    }
}

#[test]
fn the_command_suite_passes() {
    let part = sandbox();
    let failed: Vec<String> = command::CHECKS
        .iter()
        .filter_map(|check| {
            let why = check.pass(&part).err()?;
            Some(format!("{}: {}", check.name, why.0))
        })
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}
