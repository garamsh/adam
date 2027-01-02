//! The `files` actions against a node API that runs them on this machine.

mod fake_node;
#[path = "shared/scratch.rs"]
mod scratch;

use std::error::Error;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use adam_mica_link::api::{Endpoint, Exec, NodeApi};
use adam_mica_link::files::{Error as FileError, MAX_CONTENT_BYTES};
use adam_mica_link::{Computer, ConnectError, Settings};
use adam_sdk::kinds::messages::files::write::From as Before;
use adam_sdk::kinds::messages::files::{
    EntryType, FailureReason, List, Read, Remove, Search, Write, WriteEnd,
};
use bytes::Bytes;
use scratch::Scratch;
use sha2::{Digest as _, Sha256};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

type Test = Result<(), Box<dyn Error>>;

struct Unit {
    computer: Computer,
    folder: PathBuf,
    _keep: Scratch,
}

async fn unit() -> Result<Unit, Box<dyn Error>> {
    // On a disk: the connection refuses a state folder in memory, which `/tmp` often is.
    let keep = Scratch::new()?;
    let folder = keep.path().canonicalize()?;
    let endpoint = fake_node::start(&folder).await?;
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

/// A change and its content as one call.
trait WriteChange {
    async fn write_change(&self, key: &str, change: (Write, Bytes)) -> Result<WriteEnd, FileError>;
}

impl WriteChange for Computer {
    async fn write_change(&self, key: &str, change: (Write, Bytes)) -> Result<WriteEnd, FileError> {
        self.write(key, &change.0, change.1).await
    }
}

fn digest(content: &[u8]) -> Vec<u8> {
    Sha256::digest(content).to_vec()
}

fn write(path: &str, from: Before, content: &str) -> (Write, Bytes) {
    let change = Write {
        path: path.into(),
        to: digest(content.as_bytes()),
        from: Some(from),
    };
    (change, content.to_owned().into_bytes().into())
}

fn from(content: &str) -> Before {
    Before::Digest(digest(content.as_bytes()))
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

    let first = unit.computer.write("k-1", &new.0, new.1.clone()).await?;
    let again = unit.computer.write("k-1", &new.0, new.1.clone()).await?;
    let other = write("deep/new", Before::Absent(true), "two\n");
    let refused = unit.computer.write("k-2", &other.0, other.1.clone()).await;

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
        .write_change("k-1", write("taken", Before::Absent(true), "x"))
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
        assert!(
            !unit
                .computer
                .write("k-1", &change.0, change.1.clone())
                .await?
                .was_there
        );
        assert!(
            unit.computer
                .write("k-1", &change.0, change.1.clone())
                .await?
                .was_there
        );
        assert_eq!(std::fs::read(&file)?, after.as_bytes());
    }

    std::fs::write(&file, "someone else's")?;
    let refused = unit
        .computer
        .write_change("k-2", write("file", from("a"), "b"))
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
    let folder = "link".to_owned();
    let listed = unit
        .computer
        .list(&List {
            path: folder.clone(),
        })
        .await
        .map(drop);
    let searched = unit
        .computer
        .search(&Search {
            path: folder,
            pattern: "**/file".into(),
        })
        .await
        .map(drop);
    for result in [listed, searched] {
        let Err(FileError::Failed(failure)) = result else {
            unreachable!("a link was passed: {result:?}");
        };
        assert_eq!(failure.reason(), FailureReason::Link);
        assert_eq!(failure.leads_to, format!("{}/real", unit.folder.display()));
    }

    let results = [
        unit.computer
            .read(&Read {
                path: path.clone(),
                ..Read::default()
            })
            .await
            .map(drop),
        unit.computer
            .write_change("k-1", write(&path, from("x"), "y"))
            .await
            .map(drop),
        unit.computer
            .remove(&Remove {
                path: path.clone(),
                digest: digest(b"x"),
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

    assert_eq!(&part.1[..], b"3456");
    assert_eq!(part.0.size, 10);
    assert_eq!(part.0.digest, digest(b"0123456789"));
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
        digest: digest(content.as_bytes()),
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
    lying.0.to = digest(b"y");
    let mut large = write("b", Before::Absent(true), "x");
    large.1 = vec![0; MAX_CONTENT_BYTES as usize + 1].into();

    for refused in [&climbing, &lying] {
        let result = unit
            .computer
            .write("k-1", &refused.0, refused.1.clone())
            .await;
        assert!(matches!(result, Err(FileError::Invalid(_))), "{result:?}");
    }
    assert_eq!(
        reason(unit.computer.write("k-1", &large.0, large.1.clone()).await),
        FailureReason::TooLarge
    );
    assert!(!unit.folder.join("b").exists());
    Ok(())
}

#[tokio::test]
async fn a_new_file_is_refused_where_its_name_is_a_link() -> Test {
    let unit = unit().await?;
    std::fs::write(unit.folder.join("real"), "x")?;
    symlink("real", unit.folder.join("same"))?;
    symlink("nothing", unit.folder.join("dangling"))?;
    std::fs::create_dir(unit.folder.join("folder"))?;
    symlink("folder", unit.folder.join("to-folder"))?;

    for (name, content, target) in [
        ("same", "x", "real"),
        ("same", "y", "real"),
        ("dangling", "x", "nothing"),
        ("to-folder/new", "x", "folder/new"),
    ] {
        let refused = unit
            .computer
            .write_change("k-1", write(name, Before::Absent(true), content))
            .await;
        let Err(FileError::Failed(failure)) = refused else {
            unreachable!("a link was passed: {refused:?}");
        };
        assert_eq!(failure.reason(), FailureReason::Link);
        assert_eq!(
            failure.leads_to,
            format!("{}/{target}", unit.folder.display())
        );
    }
    Ok(())
}

/// The link can also appear after the path was looked at.
#[tokio::test]
async fn a_new_file_takes_no_name_that_became_a_link() -> Test {
    let keep = TempDir::new()?;
    let at = |name: &str| keep.path().join(name);
    std::fs::write(at("temporary"), "x")?;
    std::fs::write(at("real"), "x")?;
    symlink("real", at("name"))?;

    let out = Command::new("sh")
        .args(["-c", include_str!("../src/scripts/link-new.sh"), "sh"])
        .args([at("temporary"), at("name"), at("note")])
        .output()?;

    assert_eq!(out.stdout, b"link\n");
    Ok(())
}

#[tokio::test]
async fn a_removal_that_cannot_look_at_the_file_does_not_say_it_is_gone() -> Test {
    let unit = unit().await?;
    let closed = unit.folder.join("closed");
    std::fs::create_dir(&closed)?;
    std::fs::write(closed.join("file"), "x")?;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000))?;

    let results = [
        (
            "closed/file",
            unit.computer.remove(&removal("closed/file", "x")).await,
        ),
        (
            "closed/a/b",
            unit.computer.remove(&removal("closed/a/b", "x")).await,
        ),
    ];
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755))?;

    for (path, result) in results {
        assert!(
            matches!(&result, Err(FileError::Failed(f)) if f.reason() == FailureReason::NoRight),
            "{path}: {result:?}"
        );
    }
    assert!(closed.join("file").exists());
    Ok(())
}

fn removal(path: &str, content: &str) -> Remove {
    Remove {
        path: path.into(),
        digest: digest(content.as_bytes()),
    }
}

#[tokio::test]
async fn a_change_of_many_lines_ends_soon() -> Test {
    let unit = unit().await?;
    let lines = |start: u32| (start..start + 100_000).map(|n| format!("{n}\n"));
    let before: String = lines(0).collect();
    let after: String = lines(100_000).collect();
    std::fs::write(unit.folder.join("file"), &before)?;

    let change = write("file", from(&before), &after);
    let started = Instant::now();
    let changed = unit
        .computer
        .write("k-1", &change.0, change.1.clone())
        .await?;

    assert!(!changed.was_there);
    assert!(started.elapsed() < Duration::from_secs(30));
    assert_eq!(std::fs::read_to_string(unit.folder.join("file"))?, after);
    Ok(())
}

#[tokio::test]
async fn a_change_too_large_to_carry_is_refused_and_not_sent() -> Test {
    let unit = unit().await?;
    let lines = |line: &str| line.repeat(MAX_CONTENT_BYTES as usize / 2);
    let (before, after) = (lines("a\n"), lines("b\n"));
    std::fs::write(unit.folder.join("file"), &before)?;

    let change = write("file", from(&before), &after);
    let changed = unit
        .computer
        .write("k-1", &change.0, change.1.clone())
        .await;

    assert_eq!(reason(changed), FailureReason::TooLarge);
    assert_eq!(std::fs::read_to_string(unit.folder.join("file"))?, before);
    Ok(())
}

#[tokio::test]
async fn a_file_over_the_bound_is_read_in_part_and_not_changed() -> Test {
    let unit = unit().await?;
    let content = "a".repeat(MAX_CONTENT_BYTES as usize + 5);
    std::fs::write(unit.folder.join("large"), &content)?;

    let read = unit
        .computer
        .read(&Read {
            path: "large".into(),
            offset: 0,
            max_bytes: u64::MAX,
        })
        .await?;
    let changed = unit
        .computer
        .write_change("k-1", write("large", from(&content), "b"))
        .await;

    assert_eq!(read.1.len() as u64, MAX_CONTENT_BYTES);
    assert_eq!(read.0.size, MAX_CONTENT_BYTES + 5);
    assert_eq!(reason(changed), FailureReason::TooLarge);
    assert_eq!(std::fs::read_to_string(unit.folder.join("large"))?, content);
    Ok(())
}

#[tokio::test]
async fn a_long_listing_is_cut() -> Test {
    let unit = unit().await?;
    std::fs::create_dir(unit.folder.join("many"))?;
    for n in 0..10_001 {
        std::fs::write(unit.folder.join(format!("many/{n}")), "")?;
    }

    let list = unit
        .computer
        .list(&List {
            path: "many".into(),
        })
        .await?;

    assert_eq!(list.entries.len(), 10_000);
    assert!(list.cut);
    Ok(())
}

#[tokio::test]
async fn a_key_that_is_no_file_name_makes_nothing() -> Test {
    let unit = unit().await?;

    let written = unit
        .computer
        .write_change("../k", write("file", Before::Absent(true), "x"))
        .await;
    let forgotten = unit.computer.forget_write("../k").await;

    assert!(matches!(written, Err(FileError::Invalid(_))), "{written:?}");
    assert!(matches!(forgotten, Err(FileError::Invalid(_))));
    assert!(!unit.folder.join("file").exists());
    Ok(())
}

#[tokio::test]
async fn what_an_interrupted_write_left_is_noted_and_forgotten() -> Test {
    let unit = unit().await?;
    let closed = unit.folder.join("closed");
    std::fs::create_dir(&closed)?;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o555))?;

    let stopped = unit
        .computer
        .write_change("k-1", write("closed/file", Before::Absent(true), "x"))
        .await;
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755))?;
    assert!(stopped.is_err());
    let note = unit.folder.join(".adam/writes/k-1");
    let temporary = closed.join(".adam-k-1.tmp");
    assert_eq!(std::fs::read_to_string(&note)?, temporary.to_string_lossy());

    std::fs::write(&temporary, "x")?;
    unit.computer.forget_write("k-1").await?;

    assert!(!note.exists() && !temporary.exists());
    Ok(())
}

#[tokio::test]
async fn a_note_that_names_another_file_removes_nothing_else() -> Test {
    let unit = unit().await?;
    let kept = unit.folder.join("kept");
    std::fs::write(&kept, "x")?;
    let note = unit.folder.join(".adam/writes/k-1");
    std::fs::create_dir_all(unit.folder.join(".adam/writes"))?;
    std::fs::write(&note, kept.to_string_lossy().as_bytes())?;

    unit.computer.forget_write("k-1").await?;

    assert!(kept.exists() && !note.exists());
    Ok(())
}

#[tokio::test]
async fn a_computer_keeps_its_first_mark() -> Test {
    let unit = unit().await?;
    let settings = Settings {
        endpoint: fake_node::start(&unit.folder).await?,
        folder: None,
        state: Some(format!("{}/.adam", unit.folder.display())),
    };

    let again = Computer::connect(&settings).await?;

    assert_eq!(again.mark(), unit.computer.mark());
    Ok(())
}

#[tokio::test]
async fn a_memory_that_a_restart_would_lose_is_refused() -> Test {
    let keep = TempDir::new_in("/dev/shm")?;
    let settings = Settings {
        endpoint: fake_node::start(keep.path()).await?,
        folder: None,
        state: Some(format!("{}/.adam", keep.path().display())),
    };

    let refused = Computer::connect(&settings).await.map(drop);

    assert!(
        matches!(refused, Err(ConnectError::Unfit(_))),
        "{refused:?}"
    );
    Ok(())
}

/// A node API that answers every request with the same bytes and counts the requests.
async fn answering(answer: &'static str) -> Result<(NodeApi, Arc<AtomicUsize>), Box<dyn Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let asked = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            counted.fetch_add(1, Ordering::SeqCst);
            let mut request = [0; 4096];
            if stream.read(&mut request).await.is_ok() {
                let _ = stream.write_all(answer.as_bytes()).await;
            }
        }
    });
    let api = NodeApi::new(&Endpoint {
        url,
        namespace: "test".into(),
        name: "computer".into(),
        token: "placeholder".into(),
        token_file: None,
        ca_pem: None,
        gateway: None,
        gateway_puts_token: false,
    })?;
    Ok((api, asked))
}

#[tokio::test]
async fn a_redirected_command_is_not_sent_again() -> Test {
    let (api, asked) = answering(
        "HTTP/1.1 307 Temporary Redirect\r\nLocation: /again\r\nContent-Length: 0\r\n\
         Connection: close\r\n\r\n",
    )
    .await?;

    let ran = api.run(&Exec::script("true", std::iter::empty())).await;

    assert!(ran.is_err());
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn a_command_whose_answer_has_no_exit_did_not_end() -> Test {
    let (api, _) = answering("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n").await?;

    let ran = api.run(&Exec::script("true", std::iter::empty())).await;

    assert!(ran.is_err(), "{ran:?}");
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_read_may_take_longer_than_one_wait() -> Test {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let mut request = [0; 4096];
        let _ = stream.read(&mut request).await;
        let head = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\n";
        let _ = stream.write_all(head.as_bytes()).await;
        for byte in b"abc" {
            tokio::time::sleep(Duration::from_secs(40)).await;
            let _ = stream.write_all(&[*byte]).await;
        }
    });
    let api = NodeApi::new(&Endpoint {
        url,
        namespace: "test".into(),
        name: "computer".into(),
        token: "placeholder".into(),
        token_file: None,
        ca_pem: None,
        gateway: None,
        gateway_puts_token: false,
    })?;

    let mut content = Vec::new();
    api.read("/file", |chunk| content.extend_from_slice(&chunk))
        .await?;

    assert_eq!(content, b"abc");
    Ok(())
}

/// A computer whose file actions stay in `given`, with `beside` outside it.
async fn confined() -> Result<(Unit, PathBuf, PathBuf), Box<dyn Error>> {
    let keep = Scratch::new()?;
    let folder = keep.path().canonicalize()?;
    let (given, beside) = (folder.join("given"), folder.join("beside"));
    std::fs::create_dir(&given)?;
    std::fs::create_dir(&beside)?;
    let computer = Computer::connect(&Settings {
        endpoint: fake_node::start(&folder).await?,
        folder: Some(given.display().to_string()),
        state: Some(format!("{}/.adam", folder.display())),
    })
    .await?;
    let unit = Unit {
        computer,
        folder,
        _keep: keep,
    };
    Ok((unit, given, beside))
}

#[tokio::test]
async fn a_path_outside_the_given_folder_is_refused() -> Test {
    let (unit, given, beside) = confined().await?;
    std::fs::write(beside.join("secret"), "secret")?;
    let named = beside.join("secret").display().to_string();
    let computer = &unit.computer;

    for path in ["../beside/secret", named.as_str(), "x/../../beside/secret"] {
        let read = Read {
            path: path.into(),
            ..Read::default()
        };
        assert_eq!(reason(computer.read(&read).await), FailureReason::NoRight);
        let new = write(path, Before::Absent(true), "new");
        assert_eq!(
            reason(computer.write("k-1", &new.0, new.1.clone()).await),
            FailureReason::NoRight
        );
    }
    // In the folder, however it is named, and a `..` is still not a path.
    let inside = format!("{}/a", given.display());
    computer
        .write_change("k-2", write(&inside, Before::Absent(true), "x"))
        .await?;
    let odd = Read {
        path: "x/../a".into(),
        ..Read::default()
    };
    assert!(matches!(
        computer.read(&odd).await,
        Err(FileError::Invalid(_))
    ));
    assert_eq!(std::fs::read(beside.join("secret"))?, b"secret");
    Ok(())
}

#[tokio::test]
async fn a_link_in_the_given_folder_is_judged_by_where_it_leads() -> Test {
    let (unit, given, beside) = confined().await?;
    std::fs::write(beside.join("file"), "old")?;
    std::fs::write(given.join("real"), "old")?;
    std::os::unix::fs::symlink(&beside, given.join("out"))?;
    std::os::unix::fs::symlink("real", given.join("in"))?;
    let computer = &unit.computer;

    let read = |path: &str| Read {
        path: path.into(),
        ..Read::default()
    };
    assert_eq!(
        reason(computer.read(&read("out/file")).await),
        FailureReason::NoRight
    );
    assert_eq!(
        reason(computer.read(&read("in")).await),
        FailureReason::Link
    );
    let change = write("out/file", from("old"), "new");
    assert_eq!(
        reason(computer.write("k-1", &change.0, change.1.clone()).await),
        FailureReason::NoRight
    );
    let new = write("out/new", Before::Absent(true), "new");
    assert_eq!(
        reason(computer.write("k-2", &new.0, new.1.clone()).await),
        FailureReason::NoRight
    );
    let removal = removal("out/file", "old");
    assert_eq!(
        reason(computer.remove(&removal).await),
        FailureReason::NoRight
    );
    let list = List { path: "out".into() };
    assert_eq!(reason(computer.list(&list).await), FailureReason::NoRight);
    assert_eq!(std::fs::read(beside.join("file"))?, b"old");
    assert!(!beside.join("new").exists());
    Ok(())
}

/// What is left of a folder that was swapped for a link after the connection looked at it.
#[tokio::test]
async fn the_scripts_that_change_a_folder_hold_to_the_given_one() -> Test {
    let keep = TempDir::new()?;
    let folder = keep.path().canonicalize()?;
    let (given, beside) = (folder.join("given"), folder.join("beside"));
    std::fs::create_dir(&given)?;
    std::fs::create_dir(&beside)?;
    std::fs::write(beside.join("file"), "old")?;
    std::fs::write(beside.join(".tmp"), "new")?;
    std::os::unix::fs::symlink(&beside, given.join("swapped"))?;
    let at = |name: &str| given.join("swapped").join(name);
    let hex: String = digest(b"old").iter().map(|b| format!("{b:02x}")).collect();

    let sh = |script: &str, arguments: [&std::ffi::OsStr; 4]| {
        std::process::Command::new("sh")
            .args(["-c", script, "sh"])
            .args(arguments)
            .output()
    };
    let removed = sh(
        include_str!("../src/scripts/remove.sh"),
        [
            at("file").as_ref(),
            hex.as_ref(),
            given.as_ref(),
            "".as_ref(),
        ],
    )?;
    let linked = sh(
        include_str!("../src/scripts/link-new.sh"),
        [
            at(".tmp").as_ref(),
            at("new").as_ref(),
            folder.join("note").as_ref(),
            given.as_ref(),
        ],
    )?;

    assert_eq!(String::from_utf8(removed.stdout)?, "right\n");
    assert_eq!(String::from_utf8(linked.stdout)?, "outside\n");
    assert!(beside.join("file").exists() && !beside.join("new").exists());
    Ok(())
}

#[tokio::test]
async fn a_file_that_changes_during_a_read_is_read_again() -> Test {
    let unit = unit().await?;
    std::fs::write(unit.folder.join("file"), "aaaaaaaa")?;
    std::fs::write(unit.folder.join("file.changes"), "1")?;
    let read = Read {
        path: "file".into(),
        ..Read::default()
    };

    let end = unit.computer.read(&read).await?;

    // The write came into the first read, which gave a half of each.
    assert_eq!(
        std::fs::read_to_string(unit.folder.join("file.changes"))?,
        "0"
    );
    assert_eq!(end.1, &b"bbbbbbbb"[..]);
    assert_eq!(end.0.digest, digest(b"bbbbbbbb"));
    Ok(())
}

#[tokio::test]
async fn a_read_of_a_file_that_goes_on_changing_fails() -> Test {
    let unit = unit().await?;
    std::fs::write(unit.folder.join("file"), "aaaaaaaa")?;
    std::fs::write(unit.folder.join("file.changes"), "100")?;
    // A part that no write of the first read reached is no more the file's than the rest.
    let read = Read {
        path: "file".into(),
        max_bytes: 2,
        ..Read::default()
    };

    let failed = unit.computer.read(&read).await;

    assert!(matches!(failed, Err(FileError::Changing)), "{failed:?}");
    Ok(())
}

#[tokio::test]
async fn a_file_that_an_exec_cannot_read_is_read_twice_over_the_node_api() -> Test {
    let unit = unit().await?;
    let file = unit.folder.join("file");
    std::fs::write(&file, "aaaaaaaa")?;
    std::fs::write(unit.folder.join("file.closed"), "")?;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000))?;
    assert!(std::fs::read(&file).is_err(), "not to be run as root");
    let read = Read {
        path: "file".into(),
        ..Read::default()
    };

    let still = unit.computer.read(&read).await?;
    std::fs::write(unit.folder.join("file.changes"), "1")?;
    let changed = unit.computer.read(&read).await?;

    assert_eq!(still.1, &b"aaaaaaaa"[..]);
    assert_eq!(changed.1, &b"bbbbbbbb"[..]);
    Ok(())
}
