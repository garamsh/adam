//! An example part, written with the SDK alone: a connection to one pretend computer. It names no
//! message of the contracts.
//!
//! It runs the script `wait` until it is stopped, and prints any other script back and ends.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use adam_sdk::connection::{Action, Became, Connection, Event, Program, Reporter, Sending};
use adam_sdk::device::{Kind, Offer, Reach, Unit};
use adam_sdk::end::{End, Outcome, Reason};
use adam_sdk::key::Key;
use adam_sdk::kinds::command::{self, How, Ran, Start};
use adam_sdk::link::Link;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// What the computer remembers of the actions it was given. It outlives the part, as a disk does.
pub type Memory = Arc<Mutex<BTreeMap<Key, Option<End>>>>;

fn remember(memory: &Memory, key: &Key, end: Option<End>) {
    let mut memory = memory.lock().unwrap_or_else(PoisonError::into_inner);
    memory.insert(key.clone(), end);
}

fn recall(memory: &Memory, key: &Key) -> Option<Option<End>> {
    let memory = memory.lock().unwrap_or_else(PoisonError::into_inner);
    memory.get(key).cloned()
}

/// The part's one entry: its connection and what it was given. It ends when the core is lost.
pub async fn run(link: Link, memory: Memory) -> Result<(), Failure> {
    let program = Program {
        name: "example".to_owned(),
        version: "0".to_owned(),
        kinds: vec![Kind::common(command::KIND)?],
    };
    let mut connection = Connection::open(link, program).await?;
    let reporter = connection.reporter();
    connection
        .register(Unit {
            name: "desk".to_owned(),
            own: "example".to_owned(),
            mark: vec![7; 16].into(),
            reach: Reach::Elsewhere,
            devices: vec![Offer {
                name: "desk.shell".to_owned(),
                kind: command::KIND.to_owned(),
                ..Offer::default()
            }],
        })
        .await?;
    let mut running: Vec<Sending> = Vec::new();
    loop {
        match connection.next().await? {
            Event::Act(action) => act(&reporter, &memory, action, &mut running).await?,
            Event::Halt { epoch } => {
                for sending in running.drain(..) {
                    stop(&reporter, &memory, &sending, Reason::Halt).await?;
                }
                connection.halt_done(epoch, Vec::new()).await?;
            }
            Event::AskOpen { sendings, .. } => {
                for open in sendings {
                    let became = match recall(&memory, &open.sending.key) {
                        None => Became::NotStarted,
                        Some(Some(end)) => Became::Ended(end),
                        Some(None) => {
                            running.push(open.sending.clone());
                            Became::Running
                        }
                    };
                    reporter.answer(&open.sending, became).await?;
                }
            }
            _ => {}
        }
    }
}

async fn act(
    reporter: &Reporter,
    memory: &Memory,
    action: Action,
    running: &mut Vec<Sending>,
) -> Result<(), Failure> {
    let start = Start::decode(&action.arguments)?;
    let sending = action.sending;
    // Before anything runs, so that a part that is killed here does not start it twice.
    remember(memory, &sending.key, None);
    reporter.running(&sending, Default::default()).await?;
    command::write_output(reporter, &sending, 0, start.script.as_bytes()).await?;
    if start.script == "wait" {
        running.push(sending);
        return Ok(());
    }
    let ran = Ran {
        how: How::Exit(0),
        output_bytes: start.script.len() as u64,
        head: start.script.into(),
        ..Ran::default()
    };
    let end = End::done(ran.encode());
    remember(memory, &sending.key, Some(end.clone()));
    reporter.ended(&sending, end).await?;
    Ok(())
}

async fn stop(
    reporter: &Reporter,
    memory: &Memory,
    sending: &Sending,
    why: Reason,
) -> Result<(), Failure> {
    let end = End::new(Outcome::Cancelled, why, "it was stopped");
    remember(memory, &sending.key, Some(end.clone()));
    reporter.ended(sending, end).await?;
    Ok(())
}
