//! The first conversation of a body with its real programs: the Rust launcher, this core, the text brain, the sandbox
//! and the part of the host. A person's text makes the model, which is a fake one, run one command and write one
//! file, and what the brain then says comes back to the host.
//!
//! What it needs is said in `harness`.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[expect(dead_code, reason = "the rows kill more than this test does")]
mod harness;

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use adam_contract::body::v1beta1::ForgetRequest;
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

/// What the conversation holds, some of which commands and the brain also write to files of their own.
const TOLD: [&str; 3] = ["from-the-command", "from-the-file", "out-42"];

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

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn a_forgotten_conversation_is_gone_from_the_body_and_the_brain_begins_anew() {
    let mut body = Body::start().await;
    // `out-42` is in what the command prints and not in what is asked.
    let asked = format!("{ASKED}\nrun echo out-$((40+2))");
    body.say("hello", &asked).await;
    body.read_until(|data| matches!(data, Data::Said(_))).await;
    for text in TOLD {
        let holding = body.holding(text);
        println!("{text} is in {holding:?}");
        assert!(!holding.is_empty(), "{text}");
    }
    // The launcher keeps the output of the command, beside what the core keeps.
    assert!(body.holding("out-42").len() > 1);

    let forget = ForgetRequest {
        key: "once".to_owned(),
        brain: String::new(),
    };
    let forgotten = body.client.forget(forget.clone()).await.unwrap();
    assert_eq!(forgotten.into_inner().units_left, Vec::<String>::new());
    for text in TOLD {
        assert_eq!(body.holding(text), Vec::<PathBuf>::new(), "{text}");
    }
    // Files that commands and the brain made stay.
    assert_eq!(
        fs::read_to_string(body.work().join("command.txt")).unwrap(),
        "from-the-command"
    );

    // Nothing of it comes back with a start, and the brain answers what is said after.
    body.kill_core().await;
    body.say("again", "run printf anew > /work/anew.txt").await;
    let seen = body.read_until(|data| matches!(data, Data::Said(_))).await;
    assert!(seen.iter().any(|data| matches!(data, Data::Forgotten(_))));
    assert_eq!(
        fs::read_to_string(body.work().join("anew.txt")).unwrap(),
        "anew"
    );
    for text in TOLD {
        assert_eq!(body.holding(text), Vec::<PathBuf>::new(), "{text}");
    }
    body.end().await;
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
    let mut calls = BTreeSet::new();
    let mut uses = 0_u32;
    for data in seen {
        match data {
            Data::ActionEnded(ended) => {
                let outcome = ended.end.as_ref().unwrap().outcome();
                assert_eq!(outcome, Outcome::Done, "{ended:?}");
                *ends.entry(ended.repeat_key).or_insert(0) += 1;
            }
            Data::Said(found) => said = Some(found),
            Data::ModelUsed(used) => {
                assert_eq!(used.brain, "mind");
                let used = used.r#use.unwrap();
                assert!(used.input_tokens > 0 && used.output_tokens > 0, "{used:?}");
                calls.insert(used.call);
                uses += 1;
            }
            _ => {}
        }
    }
    let said = said.unwrap();
    assert_eq!(
        calls.len(),
        uses as usize,
        "each call has a name of its own"
    );
    // One for each answer. Of a call that the kill cut off nobody counted.
    let asked = body.fake.requests();
    assert!(uses >= 2 && uses <= asked, "{uses} of {asked}");
    if !is_killed {
        assert_eq!(uses, asked);
    }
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
