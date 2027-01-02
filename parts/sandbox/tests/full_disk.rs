//! A write on a disk with no room, which is made in a box of `bwrap` with a small tmpfs.

#![expect(
    clippy::unwrap_used,
    reason = "the box of the test is set up outside it"
)]

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use adam_sandbox::files::{Files, Refused, Root};
use adam_sdk::kinds::files::{Act, Done, From, Reason};
use sha2::{Digest as _, Sha256};

/// Set inside the box, to the folder on the small disk.
const DISK: &str = "ADAM_TEST_FULL_DISK";
const SIZE: usize = 256 << 10;

#[test]
fn a_write_on_a_full_disk_changes_nothing() {
    match env::var_os(DISK) {
        Some(disk) => on_the_disk(PathBuf::from(disk)),
        None => in_a_box(),
    }
}

/// Runs this test again with a small disk of its own.
fn in_a_box() {
    let disk = tempfile::tempdir().unwrap();
    let status = Command::new("bwrap")
        .args([
            "--dev-bind",
            "/",
            "/",
            "--size",
            &SIZE.to_string(),
            "--tmpfs",
        ])
        .arg(disk.path())
        .arg("--")
        .arg(env::current_exe().unwrap())
        .args(["--exact", "a_write_on_a_full_disk_changes_nothing"])
        .env(DISK, disk.path())
        .status()
        .unwrap();
    assert!(status.success(), "{status}");
}

fn on_the_disk(disk: PathBuf) {
    let folder = disk.to_str().unwrap().to_owned();
    let root = Root {
        path: folder.clone(),
        writable: true,
    };
    let files = Files::new(folder, vec![root]);
    let write = |from, content: Vec<u8>| {
        let act = Act::Write {
            path: "f".to_owned(),
            from,
            to: Sha256::digest(&content).to_vec().into(),
            content: content.into(),
        };
        files.act(&"k".parse().unwrap(), &act)
    };
    let old = vec![b'a'; 1024];
    let done = write(From::Absent, old.clone());
    assert_eq!(done, Ok(Done::Write { was_there: false }));

    let from = From::Digest(Sha256::digest(&old).to_vec().into());
    let refused = write(from, vec![b'b'; 2 * SIZE]);
    assert!(
        matches!(
            refused,
            Err(Refused::Failed {
                reason: Reason::NoRoom,
                ..
            })
        ),
        "{refused:?}"
    );
    assert_eq!(fs::read(disk.join("f")).unwrap(), old);
    let left = fs::read_dir(&disk).unwrap().count();
    assert_eq!(left, 1, "nothing is left beside the file");
}
