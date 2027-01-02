//! The suites of the kinds that the sandbox brings, run against it.

use std::collections::BTreeMap;
use std::path::Path;

use adam_conformance_link::part::Part;
use adam_conformance_link::suite::{command, files};

fn sandbox() -> Part {
    Part {
        program: Path::new(env!("CARGO_BIN_EXE_adam-sandbox")).to_owned(),
        arguments: Vec::new(),
        settings: BTreeMap::new(),
        folder_shell: None,
    }
}

fn passes(checks: &[command::Check]) {
    let part = sandbox();
    let failed: Vec<String> = checks
        .iter()
        .filter_map(|check| {
            let why = check.pass(&part).err()?;
            Some(format!("{}: {}", check.name, why.0))
        })
        .collect();
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn the_command_suite_passes() {
    passes(&command::CHECKS);
}

#[test]
fn the_files_suite_passes() {
    passes(&files::CHECKS);
}
