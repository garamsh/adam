// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! The `microphone` and `speaker` suites of `adam-conformance`, against the built plugin.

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

fn passes(suite: &str, first: &str) {
    let mut command = Command::new(conformance());
    command.args(["suite", suite]);
    for setting in [
        &format!("first={first}"),
        "second=/dev/null",
        "second_after_ms=0",
        "heard={folder}/heard",
    ] {
        command.args(["--setting", setting]);
    }
    let ran = command
        .args(["--", env!("CARGO_BIN_EXE_adam-fake-sound")])
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    let failed: Vec<_> = said.lines().filter(|l| !l.starts_with("ok")).collect();
    assert!(
        ran.status.success(),
        "{failed:#?}\n{}",
        String::from_utf8_lossy(&ran.stderr)
    );
}

#[test]
fn it_passes_the_suite_of_a_microphone() {
    passes("microphone", "{folder}/sound");
}

#[test]
fn it_passes_the_suite_of_a_speaker() {
    passes("speaker", "/dev/null");
}
