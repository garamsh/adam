//! The suites of the kinds that this connection brings, run against it and a node API of the test, which
//! the suite reaches as it reaches a computer: through a shell.

#[expect(dead_code, reason = "test support shared with the other tests")]
mod fake_node;
#[path = "shared/scratch.rs"]
mod scratch;

use std::collections::BTreeMap;
use std::error::Error;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use adam_conformance_link::part::Part;
use adam_conformance_link::suite::{command, files};
use scratch::Scratch;

type Test = Result<(), Box<dyn Error>>;

async fn passes(checks: &[command::Check]) -> Test {
    // On a disk: the connection refuses a state folder in memory, which `/tmp` often is.
    let keep = Scratch::new()?;
    let node = keep.path().canonicalize()?;
    let endpoint = fake_node::start(&node).await?;
    let token_file = node.join("token");
    std::fs::write(&token_file, &endpoint.token)?;
    let settings = [
        ("url", endpoint.url),
        ("namespace", endpoint.namespace),
        ("sandbox", endpoint.name),
        ("token_file", token_file.display().to_string()),
        ("folder", "{folder}/folder".to_owned()),
        ("state", "{folder}/state".to_owned()),
    ];
    // A computer that is reached over a network takes a while for each call.
    let shell = node.join("slow-shell");
    std::fs::write(&shell, "#!/bin/sh\nsleep 0.05\nexec /bin/sh\n")?;
    std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755))?;
    let part = Part {
        program: Path::new(env!("CARGO_BIN_EXE_adam-mica-link")).to_owned(),
        arguments: Vec::new(),
        settings: BTreeMap::from(settings.map(|(name, value)| (name.to_owned(), value))),
        folder_shell: Some(shell),
    };
    let checks = checks.to_vec();
    // A check blocks its thread, and the node answers on the others.
    let failed = tokio::task::spawn_blocking(move || {
        let of_a_computer = checks
            .iter()
            .filter(|check| !files::OF_A_BOX.contains(&check.name));
        of_a_computer
            .filter_map(|check| {
                let why = Scratch::new()
                    .map_err(Into::into)
                    .and_then(|folder| (check.run)(&part, folder.path()));
                Some(format!("{}: {}", check.name, why.err()?.0))
            })
            .collect::<Vec<_>>()
    })
    .await?;
    assert!(failed.is_empty(), "{failed:#?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn the_command_suite_passes() -> Test {
    passes(&command::CHECKS).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_files_suite_passes() -> Test {
    passes(&files::CHECKS).await
}
