//! The stop points are for test builds only.

use std::error::Error;
use std::path::Path;

use tokio::process::Command;

/// Only a build with stop points reads it.
const TRACE: &[u8] = b"/run/adam/stop/stop-at";

fn holds(program: &Path) -> std::io::Result<bool> {
    let bytes = std::fs::read(program)?;
    Ok(bytes.windows(TRACE.len()).any(|part| part == TRACE))
}

#[tokio::test]
async fn only_a_build_with_the_feature_has_stop_points() -> Result<(), Box<dyn Error>> {
    // A build folder of its own: the program beside the tests has the feature. It is kept for the
    // next build, so it is not among the temporary folders.
    let temporary = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let target = temporary.with_file_name("without-stop-points");
    let built = Command::new(env!("CARGO"))
        .args([
            "build",
            "--locked",
            "-p",
            "adam-mica-link",
            "--bin",
            "adam-mica-link",
        ])
        .arg("--target-dir")
        .arg(&target)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .status()
        .await?;
    assert!(built.success(), "the ordinary build: {built}");

    assert!(holds(Path::new(env!("CARGO_BIN_EXE_adam-mica-link")))?);
    assert!(!holds(&target.join("debug/adam-mica-link"))?);
    Ok(())
}
