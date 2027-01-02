// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! The program `adam-core` against the suite of the core, which every core has to pass.

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;

/// The program of `adam-conformance`, built now if it is not.
fn conformance() -> PathBuf {
    let built = Command::new(env!("CARGO"))
        .args(["build", "--locked", "-p", "adam-conformance"])
        .arg("--message-format=json")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let messages = String::from_utf8(built.stdout).unwrap();
    let program = messages.lines().find_map(|line| {
        let message: Value = serde_json::from_str(line).ok()?;
        (message["target"]["name"] == "adam-conformance")
            .then(|| message["executable"].as_str().map(PathBuf::from))?
    });
    program.unwrap()
}

#[test]
fn the_core_passes_the_suite_of_the_core() {
    let suite = Command::new(conformance())
        .args(["suite", "core", "--", env!("CARGO_BIN_EXE_adam-core")])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&suite.stdout);
    let failed: Vec<_> = said.lines().filter(|l| !l.starts_with("ok")).collect();
    assert!(
        suite.status.success(),
        "{failed:#?}\n{}",
        String::from_utf8_lossy(&suite.stderr)
    );
}
