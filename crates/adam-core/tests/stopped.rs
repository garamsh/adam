//! A core that stops itself at the place its `stop-at` file names, and is killed there: what a real
//! death leaves on the disk.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;
use std::process::{Child, Command};

use adam_contract::body::v1alpha1::{ActionSent, event::Data};
use adam_contract::core::v1alpha1::Identity;
use adam_core::host::{Events, Found};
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

/// Starts the ignored test of this name, which has its journal in `folder`.
fn start(name: &str, folder: &Path) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored"])
        .env(FOLDER, folder)
        .spawn()
        .unwrap()
}

/// Has that test stop itself at the place `at`, and kills it there.
fn killed_at(at: &str, name: &str, folder: &Path) {
    let file = folder.join("stop/core/stop-at");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, at).unwrap();
    let mut core = start(name, folder);
    let pid = Pid::from_raw(core.id().try_into().unwrap());
    let status = waitpid(pid, Some(WaitPidFlag::WUNTRACED)).unwrap();
    assert!(
        matches!(status, WaitStatus::Stopped(..)),
        "{at}: the core did not stop: {status:?}"
    );
    core.kill().unwrap();
    core.wait().unwrap();
    std::fs::remove_file(&file).unwrap();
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
        killed_at(at, "a_core_that_is_told_where_to_stop", folder.path());

        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        for (name, kept) in [("first", first), ("second", second)] {
            let key = key(&mut journal, name);
            assert_eq!(journal.state_of("llm", &key).unwrap(), kept, "{at}: {name}");
        }
    }
}

fn sent(journal: &mut Journal) -> u64 {
    let sent = Data::ActionSent(ActionSent::default());
    journal.happened("llm", sent).unwrap()
}

/// Not a test of its own: the process of the test below.
#[test]
#[ignore = "run by an_action_whose_event_a_death_kept_back_leaves_a_gap"]
fn a_core_that_sends_two_actions() {
    let folder = std::env::var_os(FOLDER).expect("started by the test");
    let mut journal = Journal::open(Path::new(&folder), Options::default()).unwrap();
    for name in ["first", "second"] {
        let key = key(&mut journal, name);
        intend(&mut journal, &key);
        sent(&mut journal);
    }
    journal.close();
}

#[test]
fn an_action_whose_event_a_death_kept_back_leaves_a_gap() {
    let program = "a_core_that_sends_two_actions";
    // A reader that has seen the last event asks for the next.
    let next = |folder: &Path, seen| {
        let mut journal = Journal::open(folder, Options::default()).unwrap();
        sent(&mut journal);
        journal.kept_events().after(seen, 10).unwrap()
    };

    let folder = tempfile::tempdir().unwrap();
    killed_at("intent.after 2", program, folder.path());
    let found = next(folder.path(), 1);
    assert!(matches!(found, Found::Expired { after: 2 }), "{found:?}");

    let folder = tempfile::tempdir().unwrap();
    assert!(start(program, folder.path()).wait().unwrap().success());
    let found = next(folder.path(), 2);
    let Found::Kept(events) = found else {
        panic!("a core that ended in order left a gap: {found:?}");
    };
    assert_eq!(events[0].id, 3);
}
