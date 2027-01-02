//! Rows of docs/architecture/failure.md, "What has to pass", with the real programs: one of them is killed while a
//! command runs, or the disk of the body is full. The command and the write of a file take place once, and what was said is not lost.
//!
//! What it needs is said in `harness`.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::Outcome;

#[expect(dead_code, reason = "the rows look at no file that the body keeps")]
mod harness;

use harness::Body;

/// The command says that it runs, and adds its line only after what is killed has been killed.
const FIRST: &str =
    "run printf s >> /work/started; sleep 10; printf 'once\\n' >> /work/command.txt";

/// Said while the command runs. The model writes the file once it has these words.
const SECOND: &str = r#"call write {"path":"/work/second.txt","content":"said-in-between"}"#;

enum Target {
    Core,
    Launcher,
    Sandbox,
    Brain,
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_core() {
    row(Target::Core).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_launcher() {
    row(Target::Launcher).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_sandbox() {
    row(Target::Sandbox).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_brain() {
    row(Target::Brain).await;
}

/// The size of the filesystem in memory that the body of the row "disk full" is in.
const SMALL_DISK: u64 = 1 << 30;

/// The folder that the filesystem is mounted on, said to the run that is inside.
const ON_SMALL_DISK: &str = "ADAM_CORE_LINUX_TEST_SMALL_DISK";

#[test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
fn the_disk_is_full() {
    // Nothing is filled but a filesystem that was mounted for this run, which bubblewrap does without being root.
    let disk = tempfile::tempdir().unwrap();
    let status = Command::new("bwrap")
        .args(["--dev-bind", "/", "/", "--size"])
        .arg(SMALL_DISK.to_string())
        .arg("--tmpfs")
        .arg(disk.path())
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "--nocapture", "on_a_small_disk"])
        .env(ON_SMALL_DISK, disk.path())
        .status()
        .unwrap();
    assert!(status.success());
}

/// Takes all the room that is left on the filesystem of `path`.
fn fill(path: &Path) {
    let mut file = File::create(path).unwrap();
    let mut size = 1 << 20;
    while size > 0 {
        if file.write_all(&vec![1; size]).is_err() {
            size /= 2;
        }
    }
}

/// Not a row of its own: the run inside the small filesystem.
#[tokio::test]
#[ignore = "run by the_disk_is_full"]
async fn on_a_small_disk() {
    // A run of all the ignored tests comes here with no filesystem of its own, and has nothing to fill.
    let Some(disk) = std::env::var_os(ON_SMALL_DISK) else {
        return;
    };
    let disk = Path::new(&disk);
    let mut body = Body::start_in(disk).await;
    body.say("first", FIRST).await;
    started(&body).await;

    let filler = disk.join("filler");
    fill(&filler);
    let refused = body.try_say("second", SECOND).await;
    assert!(refused.is_err(), "new input was taken on a full disk");
    // The command ends while the disk is full.
    let command = body.work().join("command.txt");
    let ended = async {
        while !command.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(30), ended).await;
    waited.expect("the command did not go on");
    fs::remove_file(&filler).unwrap();

    // Who said it says it again once there is room.
    let again = async {
        while body.try_say("second", SECOND).await.is_err() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(30), again).await;
    waited.expect("no input is taken though there is room");
    through(&mut body, true).await;
    body.end().await;
}

async fn started(body: &Body) {
    let started = body.work().join("started");
    let running = async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(60), running).await;
    waited.expect("the command did not start");
}

async fn row(target: Target) {
    let mut body = Body::start().await;
    body.say("first", FIRST).await;
    started(&body).await;
    body.say("second", SECOND).await;

    match &target {
        Target::Core => body.kill_core().await,
        Target::Launcher => body.kill_launcher().await,
        Target::Sandbox => body.kill_part("adam-sandbox"),
        Target::Brain => body.kill_part("adam-brain-llm"),
    }

    // A sandbox that is gone offers no file to write, and the model is told that.
    through(&mut body, !matches!(target, Target::Sandbox)).await;
    body.end().await;
}

/// Sees both inputs answered, and the command and the write done once. With `must_write`, the write has to be done.
async fn through(body: &mut Body, must_write: bool) {
    // Until both inputs are answered and every action that was sent has an end.
    let (mut sent, mut answered) = (BTreeSet::new(), BTreeSet::new());
    let mut ends = BTreeMap::<String, Vec<(String, Outcome)>>::new();
    let mut types = BTreeMap::new();
    body.read_until(|data| {
        match data {
            Data::ActionSent(action) => {
                let content = action.content.as_ref().unwrap();
                types.insert(action.repeat_key.clone(), content.r#type.clone());
                sent.insert(action.repeat_key.clone());
            }
            Data::ActionEnded(ended) => {
                let end = ended.end.as_ref().unwrap();
                ends.entry(ended.repeat_key.clone())
                    .or_default()
                    .push((types[&ended.repeat_key].clone(), end.outcome()));
            }
            Data::Said(said) => {
                answered.extend(said.say.iter().flat_map(|say| say.answers.clone()));
            }
            _ => {}
        }
        answered.len() == 2 && sent.iter().all(|key| ends.contains_key(key))
    })
    .await;
    // A command that still runs has the time to end.
    tokio::time::sleep(Duration::from_secs(15)).await;

    assert!(ends.values().all(|ends| ends.len() == 1), "{ends:?}");
    let read = |file: &str| fs::read_to_string(body.work().join(file)).unwrap_or_default();
    assert_eq!(
        read("started"),
        "s",
        "the command was started again: {ends:?}"
    );
    assert_eq!(read("command.txt"), "once\n", "{ends:?}");
    let written = ends
        .values()
        .flatten()
        .any(|(what, outcome)| what == "write" && *outcome == Outcome::Done);
    assert!(written || !must_write, "{ends:?}");
    let second = if written { "said-in-between" } else { "" };
    assert_eq!(read("second.txt"), second, "{ends:?}");
}
