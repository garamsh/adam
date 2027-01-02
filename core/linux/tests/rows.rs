//! Rows of docs/architecture/failure.md, "What has to pass", with the real programs: one of them is killed while a
//! command runs. The command and the write of a file take place once, and what was said is not lost.
//!
//! What it needs is said in `harness`.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::time::Duration;

use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::Outcome;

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

async fn row(target: Target) {
    let mut body = Body::start().await;
    body.say("first", FIRST).await;
    let started = body.work().join("started");
    let running = async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(60), running).await;
    waited.expect("the command did not start");
    body.say("second", SECOND).await;

    match &target {
        Target::Core => body.kill_core().await,
        Target::Launcher => body.kill_launcher().await,
        Target::Sandbox => body.kill_part("adam-sandbox"),
        Target::Brain => body.kill_part("adam-brain-llm"),
    }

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
    // A sandbox that is gone offers no file to write, and the model is told that.
    assert!(written || matches!(target, Target::Sandbox), "{ends:?}");
    let second = if written { "said-in-between" } else { "" };
    assert_eq!(read("second.txt"), second, "{ends:?}");
    body.end().await;
}
