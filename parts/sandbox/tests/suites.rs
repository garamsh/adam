//! The suites `command` and `files` of adam-conformance, against the built program. Their fake
//! launcher closes no box; what a box holds in is tested at the launcher.

use std::path::Path;
use std::process::Command;

fn passes(suite: &str) {
    let program = Path::new(env!("CARGO_BIN_EXE_adam-sandbox"));
    // The suites start their fakes from their own program, so it is run and not linked. Cargo
    // builds no program of another package for a test.
    let mut build = Command::new(env!("CARGO"));
    build.args(["build", "--locked", "-p", "adam-conformance"]);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    assert!(build.status().is_ok_and(|status| status.success()));
    let conformance = program.with_file_name("adam-conformance");
    let ran = Command::new(conformance)
        .args(["suite", suite, "--command-box", "yes", "--"])
        .arg(program)
        .output();
    assert!(ran.is_ok(), "{ran:?}");
    let Ok(ran) = ran else { return };
    assert!(
        ran.status.success(),
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
}

#[test]
fn the_part_passes_the_suite_command() {
    passes("command");
}

#[test]
fn the_part_passes_the_suite_files() {
    passes("files");
}
