//! An example part, written with the SDK alone: a connection to one pretend computer. It names no
//! message of the contracts.
//!
//! It runs the script `wait` until it is stopped, and prints any other script back and ends.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use adam_sdk::connection::{Action, Connection, Event, Program, Reporter, Sending, Unsure};
use adam_sdk::device::{Kind, Mark, Offer, Reach, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::Key;
use adam_sdk::kinds::command::{self, How, Ran, Start};
use adam_sdk::link::Link;

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// What the computer remembers. It outlives the part, as a disk does.
#[derive(Default)]
pub struct Disk {
    /// The name of this memory.
    mark: Option<Mark>,
    /// The actions it was given, and how those that are over ended.
    actions: BTreeMap<Key, Option<End>>,
}

/// The disk, as the part holds it.
pub type Memory = Arc<Mutex<Disk>>;

fn disk(memory: &Memory) -> MutexGuard<'_, Disk> {
    memory.lock().unwrap_or_else(PoisonError::into_inner)
}

fn remember(memory: &Memory, key: &Key, end: Option<End>) {
    disk(memory).actions.insert(key.clone(), end);
}

/// The part's one entry: its connection and what it was given. It ends when the core is lost.
pub async fn run(link: Link, memory: Memory) -> Result<(), Failure> {
    let program = Program {
        name: "example".to_owned(),
        version: "0".to_owned(),
    };
    let gives = vec![Kind::common(command::KIND)?];
    let mut connection = Connection::open(link, program, gives).await?;
    let reporter = connection.reporter();
    let mark = disk(&memory).mark.clone();
    connection
        .register(Unit {
            name: "desk".to_owned(),
            mark,
            reach: Reach::Elsewhere,
            devices: vec![Offer {
                number: 1,
                name: "shell".to_owned(),
                kind: command::KIND.to_owned(),
                ..Offer::default()
            }],
            ..Unit::default()
        })
        .await?;
    let mut running: Vec<Sending> = Vec::new();
    loop {
        match connection.next().await? {
            Event::Registered { mark, .. } => {
                let mut disk = disk(&memory);
                if disk.mark.as_ref() != Some(&mark) {
                    // Another core's memory, or none: what is here is of no use any more.
                    disk.actions.clear();
                    disk.mark = Some(mark);
                }
            }
            Event::Act(action) => act(&reporter, &memory, action, &mut running).await?,
            Event::Stop { sending, why } => {
                running.retain(|other| other != &sending);
                stop(&reporter, &memory, &sending, why).await?;
            }
            Event::Halt { epoch } => {
                for sending in running.drain(..) {
                    stop(&reporter, &memory, &sending, Why::Halt).await?;
                }
                connection.stopped(epoch, Unsure::default()).await?;
            }
            Event::Ask { sending, .. } => {
                let known = disk(&memory).actions.get(sending.key()).cloned();
                match known {
                    None => reporter.not_started(&sending, Why::Unspecified, "").await?,
                    Some(Some(end)) => reporter.ended(&sending, end).await?,
                    // It waits until it is stopped, before a new start as after it.
                    Some(None) => {
                        reporter.running(&sending, Default::default()).await?;
                        running.push(sending);
                    }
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
    remember(memory, sending.key(), None);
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
    remember(memory, sending.key(), Some(end.clone()));
    reporter.ended(&sending, end).await?;
    Ok(())
}

async fn stop(
    reporter: &Reporter,
    memory: &Memory,
    sending: &Sending,
    why: Why,
) -> Result<(), Failure> {
    let end = End::new(Outcome::Stopped, why, "it was stopped");
    remember(memory, sending.key(), Some(end.clone()));
    reporter.ended(sending, end).await?;
    Ok(())
}
