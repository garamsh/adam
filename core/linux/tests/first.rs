//! The first conversation of a body with its real programs: the Rust launcher, this core, the text brain, the sandbox
//! and the part of the host. A person's text makes the model, which is a fake one, run one command and write one
//! file, and what the brain then says comes back to the host.
//!
//! What it needs is said in `harness`.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[expect(dead_code, reason = "the rows kill more than this test does")]
mod harness;

use std::collections::BTreeMap;
use std::fs;

use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::Outcome;

use harness::Body;

/// What the person says. The fake model does what each line asks, with one call each.
const ASKED: &str = concat!(
    "run printf from-the-command >> /work/command.txt\n",
    r#"call write {"path":"/work/file.txt","content":"from-the-file"}"#,
    "\n",
    r#"call read {"path":"/work/file.txt"}"#,
);

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn a_text_said_to_the_body_runs_a_command_writes_a_file_and_is_answered() {
    conversation(false).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn a_core_that_is_killed_in_between_does_the_command_and_the_write_once() {
    conversation(true).await;
}

async fn conversation(is_killed: bool) {
    let mut body = Body::start().await;
    body.say("hello", ASKED).await;

    if is_killed {
        // Between the command and what comes after it.
        body.read_until(|data| matches!(data, Data::ActionEnded(_)))
            .await;
        body.kill_core().await;
    }
    let seen = body.read_until(|data| matches!(data, Data::Said(_))).await;
    let mut ends = BTreeMap::new();
    let mut said = None;
    for data in seen {
        match data {
            Data::ActionEnded(ended) => {
                let outcome = ended.end.as_ref().unwrap().outcome();
                assert_eq!(outcome, Outcome::Done, "{ended:?}");
                *ends.entry(ended.repeat_key).or_insert(0) += 1;
            }
            Data::Said(found) => said = Some(found),
            _ => {}
        }
    }
    let said = said.unwrap();
    // The command, the write, the read and the say, each with one end.
    assert!(
        ends.len() >= 3 && ends.values().all(|ends| *ends == 1),
        "{ends:?}"
    );
    assert_eq!(said.brain, "mind");
    println!("said: {:?}", said.say);
    assert_eq!(
        fs::read_to_string(body.work().join("command.txt")).unwrap(),
        "from-the-command"
    );
    assert_eq!(
        fs::read_to_string(body.work().join("file.txt")).unwrap(),
        "from-the-file"
    );

    body.end().await;
}
