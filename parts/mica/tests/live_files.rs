//! The `files` actions on a real MICA computer. Run by hand, with `--features live`.

#![cfg(feature = "live")]

mod real_computer;

use std::error::Error;

use adam_mica_link::files::Error as FileError;
use adam_sdk::kinds::messages::files::write::From as Before;
use adam_sdk::kinds::messages::files::{FailureReason, List, Read, Remove, Search, Write};
use bytes::Bytes;
use sha2::{Digest as _, Sha256};

fn digest(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

fn write(path: String, from: Before, content: &str) -> (Write, Bytes) {
    let change = Write {
        path,
        to: digest(content.as_bytes()),
        from: Some(from),
    };
    (change, content.to_owned().into_bytes().into())
}

fn reason<T: std::fmt::Debug>(result: Result<T, FileError>) -> Result<FailureReason, String> {
    match result {
        Err(FileError::Failed(failure)) => Ok(failure.reason()),
        other => Err(format!("not a failure of the kind: {other:?}")),
    }
}

#[tokio::test]
async fn the_files_actions_hold_on_a_real_computer() -> Result<(), Box<dyn Error>> {
    let unit = real_computer::connect("files").await?;
    let at = |path: &str| format!("{}/{path}", unit.folder);
    let computer = &unit.computer;

    let new = write(at("deep/new"), Before::Absent(true), "a\nb\n");
    assert!(
        !computer
            .write("k-1", &new.0, new.1.clone())
            .await?
            .was_there
    );
    assert!(
        computer
            .write("k-1", &new.0, new.1.clone())
            .await?
            .was_there
    );
    let user = unit.sh("id -u").await?;
    let user = user.trim();
    let owners = unit.sh("stat -c '%u %a' deep deep/new").await?;
    assert_eq!(owners, format!("{user} 700\n{user} 644\n"));
    let other = write(at("deep/new"), Before::Absent(true), "x");
    assert_eq!(
        reason(computer.write("k-2", &other.0, other.1.clone()).await)?,
        FailureReason::OtherContent
    );
    let folder = write(at("deep"), Before::Absent(true), "x");
    assert_eq!(
        reason(computer.write("k-3", &folder.0, folder.1.clone()).await)?,
        FailureReason::WrongType
    );

    unit.sh("chmod 750 deep/new").await?;
    let from = Before::Digest(digest(b"a\nb\n"));
    let change = write(at("deep/new"), from.clone(), "a\nB\nno newline");
    assert!(
        !computer
            .write("k-4", &change.0, change.1.clone())
            .await?
            .was_there
    );
    assert!(
        computer
            .write("k-4", &change.0, change.1.clone())
            .await?
            .was_there
    );
    let mut seen = "a\nB\nno newline";
    for (key, next) in [("e-1", ""), ("e-2", "\n\nx\n"), ("e-3", "a\nB\nno newline")] {
        let step = write(
            at("deep/new"),
            Before::Digest(digest(seen.as_bytes())),
            next,
        );
        assert!(
            !computer
                .write(key, &step.0, step.1.clone())
                .await?
                .was_there
        );
        seen = next;
    }
    let stale = write(at("deep/new"), from, "z");
    assert_eq!(
        reason(computer.write("k-5", &stale.0, stale.1.clone()).await)?,
        FailureReason::OtherContent
    );
    // The rights and the owner of a file stay.
    let kept = unit.sh("stat -c '%u %a' deep/new && cat deep/new").await?;
    assert_eq!(kept, format!("{user} 750\na\nB\nno newline"));

    unit.sh("ln -s deep link && mkdir -p tree/b/c && : >tree/b/c/x && : >tree/x")
        .await?;
    for path in ["link/new", "link"] {
        let read = Read {
            path: at(path),
            ..Read::default()
        };
        let Err(FileError::Failed(failure)) = computer.read(&read).await else {
            return Err(format!("{path} was read").into());
        };
        assert_eq!(failure.reason(), FailureReason::Link, "{path}");
    }
    let through = write(at("link/made"), Before::Absent(true), "x");
    assert_eq!(
        reason(computer.write("k-6", &through.0, through.1.clone()).await)?,
        FailureReason::Link
    );
    let listed = computer.list(&List { path: at("link") }).await;
    assert_eq!(reason(listed)?, FailureReason::Link);
    let listed = computer
        .list(&List {
            path: at("nothing"),
        })
        .await;
    assert_eq!(reason(listed)?, FailureReason::NotFound);
    let listed = computer.list(&List { path: at("tree/x") }).await;
    assert_eq!(reason(listed)?, FailureReason::WrongType);

    for (pattern, paths) in [
        ("**/x", vec!["b/c/x", "x"]),
        ("*", vec!["b", "x"]),
        ("b/*/x", vec!["b/c/x"]),
    ] {
        let search = Search {
            path: at("tree"),
            pattern: pattern.into(),
        };
        assert_eq!(computer.search(&search).await?.paths, paths, "{pattern}");
    }

    let remove = Remove {
        path: at("deep/new"),
        digest: digest(b"a\nB\nno newline"),
    };
    assert!(!computer.remove(&remove).await?.was_gone);
    assert!(computer.remove(&remove).await?.was_gone);
    assert_eq!(unit.sh("ls -A deep").await?, "");

    unit.end().await
}
