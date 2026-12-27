//! A core that stops itself at the place its `stop-at` file names, and is killed there: what a real
//! death leaves on the disk.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;
use std::process::Command;

use adam_contract::core::v1alpha1::Identity;
use adam_core::journal::actions::{Known, Request};
use adam_core::journal::{Journal, Options};
use adam_core::key::RepeatKey;
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;

const FOLDER: &str = "ADAM_CORE_TEST_FOLDER";

fn key(journal: &mut Journal, name: &str) -> RepeatKey {
    let prefix = journal.brain_start("llm").unwrap().key_prefix;
    RepeatKey::parse(&format!("{prefix}{name}")).unwrap()
}

fn intend(journal: &mut Journal, key: &RepeatKey) {
    let identity = Identity::default();
    let request = Request {
        brain: "llm",
        key,
        unit: "desk",
        identity: &identity,
        device: "desk.command",
        action_type: "start",
        content: b"make",
        end_can_be_looked_up: true,
        intent: true,
    };
    journal.intend(&[request]).unwrap();
}

/// Not a test of its own: the process that the test below starts, stops and kills.
#[test]
#[ignore = "run by a_core_killed_at_a_stop_point_keeps_what_was_committed"]
fn a_core_that_is_told_where_to_stop() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let mut journal = Journal::open(Path::new(&folder), Options::default()).unwrap();
    for name in ["first", "second"] {
        let key = key(&mut journal, name);
        intend(&mut journal, &key);
    }
}

#[test]
fn a_core_killed_at_a_stop_point_keeps_what_was_committed() {
    for (at, first, second) in [
        ("intent.before 1", Known::NotStarted, Known::NotStarted),
        ("intent.after 1", Known::NotKnownYet, Known::NotStarted),
        ("intent.before 2", Known::NotKnownYet, Known::NotStarted),
        ("intent.after 2", Known::NotKnownYet, Known::NotKnownYet),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("stop/core/stop-at");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, at).unwrap();
        let mut core = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_core_that_is_told_where_to_stop", "--ignored"])
            .env(FOLDER, folder.path())
            .spawn()
            .unwrap();
        let pid = Pid::from_raw(core.id().try_into().unwrap());
        let status = waitpid(pid, Some(WaitPidFlag::WUNTRACED)).unwrap();
        assert!(
            matches!(status, WaitStatus::Stopped(..)),
            "{at}: the core did not stop: {status:?}"
        );
        core.kill().unwrap();
        core.wait().unwrap();

        std::fs::remove_file(&file).unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        for (name, kept) in [("first", first), ("second", second)] {
            let key = key(&mut journal, name);
            assert_eq!(journal.state_of("llm", &key).unwrap(), kept, "{at}: {name}");
        }
    }
}
