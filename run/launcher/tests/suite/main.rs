//! The suite `launcher` of adam-conformance for `adam.launcher.v1beta2`, against the built
//! program with real boxes.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]

use std::process::ExitCode;

use adam_conformance::suite::{self, Subject};

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().is_some_and(|word| word == "probe-v2") {
        return match suite::probe_v2::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(problem) => {
                eprintln!("{problem}");
                ExitCode::FAILURE
            }
        };
    }
    let only = words
        .iter()
        .find(|word| !word.starts_with('-'))
        .map_or("", String::as_str);
    let subject = Subject {
        program: env!("CARGO_BIN_EXE_adam-launcher").into(),
        arguments: Vec::new(),
        settings: Vec::new(),
        command_box: false,
        folder_shell: None,
        model: None,
        model_key: None,
        call: None,
    };
    let checks = suite::named("launcher-v1beta2").expect("there is such a suite");
    let failed = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime starts")
        .block_on(suite::run(checks, &subject, only));
    if failed == Some(0) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
