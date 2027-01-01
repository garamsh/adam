// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! The `checker` suite of `adam-conformance`, against the built plugin.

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

/// Runs the suite with this default and no rules. What it printed.
fn suite(default: &str) -> (bool, String) {
    let ran = Command::new(conformance())
        .args(["suite", "checker", "--setting"])
        .arg(format!("default={default}"))
        .args(["--", env!("CARGO_BIN_EXE_adam-rules")])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout).into_owned();
    (ran.status.success(), said)
}

#[test]
fn it_passes_the_suite_of_a_checker() {
    let (passed, said) = suite("allow");
    assert!(passed, "{said}");
}

#[test]
fn it_does_not_start_with_a_default_that_it_cannot_read() {
    let (passed, said) = suite("perhaps");
    assert!(!passed);
    assert!(said.contains("the rules cannot be read"), "{said}");
}
