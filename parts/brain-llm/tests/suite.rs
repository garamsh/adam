//! The suite `brain` of `adam-conformance`, against the built program and the suite's fake model.

use std::error::Error;
use std::path::PathBuf;

use tempfile::TempDir;
use tokio::process::Command;

type Test = Result<(), Box<dyn Error>>;

/// The program of `adam-conformance`, built now if it is not.
async fn conformance() -> Result<PathBuf, Box<dyn Error>> {
    let built = Command::new(env!("CARGO"))
        .args(["build", "--locked", "-p", "adam-conformance"])
        .arg("--message-format=json")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .await?;
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let messages = String::from_utf8(built.stdout)?;
    let program = messages.lines().find_map(|line| {
        let message: serde_json::Value = serde_json::from_str(line).ok()?;
        (message["target"]["name"] == "adam-conformance")
            .then(|| message["executable"].as_str().map(PathBuf::from))?
    });
    Ok(program.ok_or("cargo named no program")?)
}

#[tokio::test]
async fn the_program_passes_the_brain_suite() -> Test {
    // With a short path, since the checks make sockets in their folders.
    let checks = TempDir::new_in("/var/tmp")?;
    let ran = Command::new(conformance().await?)
        .args(["suite", "brain", "--setting", "base_url={model}", "--"])
        .arg(env!("CARGO_BIN_EXE_adam-brain-llm"))
        .env("TMPDIR", checks.path())
        .kill_on_drop(true)
        .output()
        .await?;
    assert!(
        ran.status.success(),
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    Ok(())
}
