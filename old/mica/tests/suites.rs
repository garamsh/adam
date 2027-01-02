//! The `command` and `files` suites of `adam-conformance`, against the built plugin and the fake
//! node API.

#[path = "fake_node/mod.rs"]
mod fake_node;

use std::error::Error;
use std::path::PathBuf;

use serde_json::Value;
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
        let message: Value = serde_json::from_str(line).ok()?;
        (message["target"]["name"] == "adam-conformance")
            .then(|| message["executable"].as_str().map(PathBuf::from))?
    });
    Ok(program.ok_or("cargo named no program")?)
}

async fn passes(suite: &str) -> Test {
    let conformance = conformance().await?;
    // The folders of the checks are made here: on a disk, since the plugin refuses to keep its
    // memory in memory, and with a short path, since sockets are made in them.
    let checks = TempDir::new_in("/var/tmp")?;
    let token = checks.path().join("token");
    let endpoint = fake_node::start(checks.path()).await?;
    std::fs::write(&token, &endpoint.token)?;
    let settings = [
        format!("url={}", endpoint.url),
        format!("namespace={}", endpoint.namespace),
        format!("sandbox={}", endpoint.name),
        format!("token_file={}", token.display()),
        "folder={folder}".to_owned(),
    ];

    let mut command = Command::new(conformance);
    command.args(["suite", suite]);
    for setting in &settings {
        command.args(["--setting", setting]);
    }
    let ran = command
        .args(["--", env!("CARGO_BIN_EXE_adam-mica")])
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

#[tokio::test]
async fn the_plugin_passes_the_command_suite() -> Test {
    passes("command").await
}

#[tokio::test]
async fn the_plugin_passes_the_files_suite() -> Test {
    passes("files").await
}
