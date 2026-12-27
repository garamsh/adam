//! The `files` actions against a node API that runs them on this machine.

#[path = "support/fake.rs"]
mod fake;

use std::error::Error;
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use adam_contract::files::v1alpha1::write::From as Before;
use adam_contract::files::v1alpha1::{EntryType, FailureReason, List, Read, Remove, Search, Write};
use adam_mica::files::{Error as FileError, MAX_CONTENT_BYTES};
use adam_mica::{Computer, Settings};
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;

type Test = Result<(), Box<dyn Error>>;

struct Unit {
    computer: Computer,
    folder: PathBuf,
    _keep: TempDir,
}

async fn unit() -> Result<Unit, Box<dyn Error>> {
    // On a disk: the connection refuses a state folder in memory, which `/tmp` often is.
    let keep = TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
    let folder = keep.path().canonicalize()?;
    let endpoint = fake::start(&folder).await?;
    let state = format!("{}/.adam", folder.display());
    let computer = Computer::connect(&Settings {
        endpoint,
        folder: None,
        state: Some(state),
    })
    .await?;
    Ok(Unit {
        computer,
        folder,
        _keep: keep,
    })
}

fn digest(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

fn write(path: &str, from: Before, content: &str) -> Write {
    Write {
        path: path.into(),
        to: digest(content.as_bytes()).into(),
        content: content.to_owned().into_bytes().into(),
        from: Some(from),
    }
}

fn from(content: &str) -> Before {
    Before::Digest(digest(content.as_bytes()).into())
}

fn reason<T: std::fmt::Debug>(result: Result<T, FileError>) -> FailureReason {
    match result {
        Err(FileError::Failed(failure)) => failure.reason(),
        other => unreachable!("not a failure of the kind: {other:?}"),
    }
}

#[tokio::test]
async fn a_new_file_is_made_once_and_overwrites_nothing() -> Test {
    let unit = unit().await?;
    let new = write("deep/new", Before::Absent(true), "one\n");

    let first = unit.computer.write("k-1", &new).await?;
    let again = unit.computer.write("k-1", &new).await?;
    let other = write("deep/new", Before::Absent(true), "two\n");
    let refused = unit.computer.write("k-2", &other).await;

    assert!(!first.was_there);
    assert!(again.was_there);
    assert_eq!(reason(refused), FailureReason::OtherContent);
    assert_eq!(std::fs::read(unit.folder.join("deep/new"))?, b"one\n");
    assert_eq!(std::fs::read_dir(unit.folder.join("deep"))?.count(), 1);
    Ok(())
}

#[tokio::test]
async fn a_new_file_is_not_put_into_a_folder_of_its_name() -> Test {
    let unit = unit().await?;
    std::fs::create_dir(unit.folder.join("taken"))?;

    let refused = unit
        .computer
        .write("k-1", &write("taken", Before::Absent(true), "x"))
        .await;

    assert_eq!(reason(refused), FailureReason::WrongType);
    assert_eq!(std::fs::read_dir(unit.folder.join("taken"))?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn a_file_changes_only_from_the_content_that_was_seen() -> Test {
    let unit = unit().await?;
    let file = unit.folder.join("file");
    for (before, after) in [
        ("a\nb\nc\n", "a\nB\nc"),
        ("a\nB\nc", ""),
        ("", "\0\u{1}\n\n"),
    ] {
        std::fs::write(&file, before)?;
        let change = write("file", from(before), after);
        assert!(!unit.computer.write("k-1", &change).await?.was_there);
        assert!(unit.computer.write("k-1", &change).await?.was_there);
        assert_eq!(std::fs::read(&file)?, after.as_bytes());
    }

    std::fs::write(&file, "someone else's")?;
    let refused = unit
        .computer
        .write("k-2", &write("file", from("a"), "b"))
        .await;

    assert_eq!(reason(refused), FailureReason::OtherContent);
    assert_eq!(std::fs::read(&file)?, b"someone else's");
    Ok(())
}

#[tokio::test]
async fn a_path_through_a_link_is_refused_with_where_it_leads() -> Test {
    let unit = unit().await?;
    std::fs::create_dir(unit.folder.join("real"))?;
    std::fs::write(unit.folder.join("real/file"), "x")?;
    symlink("real", unit.folder.join("link"))?;
    let path = "link/file".to_owned();

    let leads_to = format!("{}/real/file", unit.folder.display());
    let results = [
        unit.computer
            .read(&Read {
                path: path.clone(),
                ..Read::default()
            })
            .await
            .map(drop),
        unit.computer
            .write("k-1", &write(&path, from("x"), "y"))
            .await
            .map(drop),
        unit.computer
            .remove(&Remove {
                path: path.clone(),
                digest: digest(b"x").into(),
            })
            .await
            .map(drop),
    ];

    for result in results {
        let Err(FileError::Failed(failure)) = result else {
            unreachable!("a link was passed: {result:?}");
        };
        assert_eq!(failure.reason(), FailureReason::Link);
        assert_eq!(failure.leads_to, leads_to);
    }
    assert_eq!(std::fs::read(unit.folder.join("real/file"))?, b"x");
    Ok(())
}

#[tokio::test]
async fn a_read_gives_the_part_wanted_and_the_digest_of_the_whole() -> Test {
    let unit = unit().await?;
    std::fs::write(unit.folder.join("file"), "0123456789")?;

    let part = unit
        .computer
        .read(&Read {
            path: "file".into(),
            offset: 3,
            max_bytes: 4,
        })
        .await?;
    let missing = unit
        .computer
        .read(&Read {
            path: "nothing".into(),
            ..Read::default()
        })
        .await;

    assert_eq!(&part.content[..], b"3456");
    assert_eq!(part.size, 10);
    assert_eq!(part.digest[..], digest(b"0123456789")[..]);
    assert_eq!(reason(missing), FailureReason::NotFound);
    Ok(())
}

#[tokio::test]
async fn a_file_is_removed_only_with_the_digest_that_was_seen() -> Test {
    let unit = unit().await?;
    let file = unit.folder.join("-f it's");
    std::fs::write(&file, "kept")?;
    let remove = |content: &str| Remove {
        path: "-f it's".into(),
        digest: digest(content.as_bytes()).into(),
    };

    let refused = unit.computer.remove(&remove("seen")).await;
    assert!(file.exists());
    let removed = unit.computer.remove(&remove("kept")).await?;
    let gone = unit.computer.remove(&remove("kept")).await?;

    assert_eq!(reason(refused), FailureReason::OtherContent);
    assert!(!removed.was_gone && gone.was_gone && !file.exists());
    Ok(())
}

#[tokio::test]
async fn a_listing_is_sorted_and_a_search_is_relative() -> Test {
    let unit = unit().await?;
    std::fs::create_dir_all(unit.folder.join("tree/b"))?;
    std::fs::write(unit.folder.join("tree/b/x"), "12")?;
    std::fs::write(unit.folder.join("tree/a"), "1")?;

    let list = unit
        .computer
        .list(&List {
            path: "tree".into(),
        })
        .await?;
    let found = unit
        .computer
        .search(&Search {
            path: "tree".into(),
            pattern: "**/x".into(),
        })
        .await?;

    let entries: Vec<(&str, EntryType, u64)> = list
        .entries
        .iter()
        .map(|e| {
            (
                e.path.rsplit('/').next().unwrap_or_default(),
                e.r#type(),
                e.size,
            )
        })
        .collect();
    assert_eq!(
        entries,
        [("a", EntryType::File, 1), ("b", EntryType::Folder, 0)]
    );
    assert_eq!(found.paths, ["b/x"]);
    Ok(())
}

#[tokio::test]
async fn arguments_that_break_the_rules_do_nothing() -> Test {
    let unit = unit().await?;
    let climbing = write("a/../b", Before::Absent(true), "x");
    let mut lying = write("b", Before::Absent(true), "x");
    lying.to = digest(b"y").into();
    let mut large = write("b", Before::Absent(true), "x");
    large.content = vec![0; MAX_CONTENT_BYTES as usize + 1].into();

    for refused in [&climbing, &lying] {
        let result = unit.computer.write("k-1", refused).await;
        assert!(matches!(result, Err(FileError::Invalid(_))), "{result:?}");
    }
    assert_eq!(
        reason(unit.computer.write("k-1", &large).await),
        FailureReason::TooLarge
    );
    assert!(!unit.folder.join("b").exists());
    Ok(())
}
