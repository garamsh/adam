//! The fake core against the cases that every core has to pass.

use std::process::Command;

const PROGRAM: &str = env!("CARGO_BIN_EXE_adam-conformance");

#[test]
fn the_fake_core_passes_the_cases_of_the_core() {
    let suite = Command::new(PROGRAM)
        .args(["suite", "core", "--", PROGRAM, "fake", "core"])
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

#[test]
fn a_rule_that_no_fake_can_break_is_refused() {
    for part in [&["core", "--dir", "/nowhere"][..], &["plugin", "brain"]] {
        let fake = Command::new(PROGRAM)
            .arg("fake")
            .args(part)
            .args(["--broken", "no-such-rule"])
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&fake.stderr);
        assert_eq!(fake.status.code(), Some(2), "{said}");
        assert!(said.contains("no-such-rule"), "{said}");
    }
}
