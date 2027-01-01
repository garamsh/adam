//! What the fake core keeps: one file that is written anew with each change, and the events. It is
//! safe against the death of the core and not against that of the machine, and plays no full disk.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use adam_contract::body::v1alpha1::{Event, HaltState};
use adam_contract::core::v1alpha1::{End, EndReason, Identity, Outcome};
use adam_contract::plugin::v1alpha1::Input;
use prost::Message;
use tokio::sync::watch;

use crate::boxes::write_whole;

/// All that has to outlive the core.
#[derive(Clone, PartialEq, Message)]
pub struct Disk {
    /// The spec, serialized.
    #[prost(bytes = "vec", tag = "1")]
    pub spec: Vec<u8>,
    /// Its revision.
    #[prost(uint64, tag = "2")]
    pub revision: u64,
    /// The newest halt.
    #[prost(message, optional, tag = "3")]
    pub halt: Option<HaltState>,
    /// What is kept for each brain.
    #[prost(btree_map = "string, message", tag = "4")]
    pub brains: BTreeMap<String, Brain>,
    /// The actions, by key.
    #[prost(btree_map = "string, message", tag = "5")]
    pub actions: BTreeMap<String, Action>,
    /// The keys that a unit may forget, and that unit.
    #[prost(btree_map = "string, string", tag = "6")]
    pub forget: BTreeMap<String, String>,
    /// What was last behind the name of each unit.
    #[prost(btree_map = "string, message", tag = "7")]
    pub identities: BTreeMap<String, Identity>,
    /// The conversations that were forgotten, by the host's key for it.
    #[prost(btree_map = "string, message", tag = "8")]
    pub forgotten: BTreeMap<String, Forgotten>,
    /// What units have yet to delete.
    #[prost(message, repeated, tag = "9")]
    pub erase: Vec<Erase>,
}

/// A conversation that was forgotten.
#[derive(Clone, PartialEq, Message)]
pub struct Forgotten {
    /// The brain as the call named it.
    #[prost(string, tag = "1")]
    pub named: String,
    /// The brain.
    #[prost(string, tag = "2")]
    pub brain: String,
    /// The start of its keys.
    #[prost(string, tag = "3")]
    pub prefix: String,
    /// Its events are emptied too.
    #[prost(bool, tag = "4")]
    pub wiped: bool,
}

/// What a unit has yet to delete of a conversation.
#[derive(Clone, PartialEq, Message)]
pub struct Erase {
    /// The unit.
    #[prost(string, tag = "1")]
    pub unit: String,
    /// The start of the keys.
    #[prost(string, tag = "2")]
    pub prefix: String,
    /// The keys of what may still run there.
    #[prost(string, repeated, tag = "3")]
    pub running: Vec<String>,
}

/// What is kept for a brain.
#[derive(Clone, PartialEq, Message)]
pub struct Brain {
    /// The start of its keys.
    #[prost(string, tag = "1")]
    pub prefix: String,
    /// The snapshot.
    #[prost(bytes = "vec", tag = "2")]
    pub snapshot: Vec<u8>,
    /// The last record that it stands for. 0: there is none.
    #[prost(uint64, tag = "3")]
    pub snapshot_up_to: u64,
    /// The records after it.
    #[prost(btree_map = "uint64, bytes", tag = "4")]
    pub records: BTreeMap<u64, Vec<u8>>,
    /// The number of the last record.
    #[prost(uint64, tag = "5")]
    pub last_record: u64,
    /// The inputs that its state does not hold.
    #[prost(message, repeated, tag = "6")]
    pub inputs: Vec<Input>,
    /// The number of the last input.
    #[prost(uint64, tag = "7")]
    pub last_input: u64,
    /// The host's keys, with what was asked under each.
    #[prost(btree_map = "string, message", tag = "8")]
    pub host_keys: BTreeMap<String, Asked>,
    /// The units that got an action of it.
    #[prost(string, repeated, tag = "9")]
    pub units: Vec<String>,
}

/// A call of the host.
#[derive(Clone, PartialEq, Message)]
pub struct Asked {
    /// The call, serialized. Empty when its conversation is forgotten.
    #[prost(bytes = "vec", tag = "1")]
    pub request: Vec<u8>,
    /// The input it became.
    #[prost(uint64, tag = "2")]
    pub input: u64,
}

/// How far an action is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, prost::Enumeration)]
#[repr(i32)]
pub enum Stage {
    /// The core decided to send it, and has heard neither an end nor "not started".
    Open = 0,
    /// Its last sending never ran.
    NotStarted = 1,
    /// It has its end.
    Ended = 2,
}

/// An action and what the core knows of it.
#[derive(Clone, PartialEq, Message)]
pub struct Action {
    /// The brain it came from.
    #[prost(string, tag = "1")]
    pub brain: String,
    /// The unit it goes to.
    #[prost(string, tag = "2")]
    pub unit: String,
    /// The device's name.
    #[prost(string, tag = "3")]
    pub device: String,
    /// Its type.
    #[prost(string, tag = "4")]
    pub r#type: String,
    /// The bytes of its content.
    #[prost(bytes = "vec", tag = "5")]
    pub content: Vec<u8>,
    /// The number of its last sending.
    #[prost(uint32, tag = "6")]
    pub sending: u32,
    /// How far it is.
    #[prost(enumeration = "Stage", tag = "7")]
    pub stage: i32,
    /// This sending was heard to run.
    #[prost(bool, tag = "8")]
    pub heard: bool,
    /// Its end.
    #[prost(message, optional, tag = "9")]
    pub end: Option<End>,
    /// It ended `uncertain` for want of an answer, and may still run.
    #[prost(bool, tag = "10")]
    pub ask_again: bool,
    /// The brain was told that it runs after all.
    #[prost(bool, tag = "11")]
    pub told_late: bool,
    /// The brain's state holds the end.
    #[prost(bool, tag = "12")]
    pub settled: bool,
    /// Why it is to be stopped, if it is.
    #[prost(enumeration = "EndReason", tag = "13")]
    pub stop: i32,
    /// Its end can be looked up.
    #[prost(bool, tag = "14")]
    pub lookup: bool,
    /// It has to be on the disk before it is sent.
    #[prost(bool, tag = "15")]
    pub intent: bool,
}

impl Action {
    /// Whether an answer can still change what is known of it.
    pub fn is_unanswered(&self) -> bool {
        self.stage() == Stage::Open || (self.stage() == Stage::Ended && self.ask_again)
    }

    /// Whether something of it may run now.
    pub fn may_run(&self) -> bool {
        self.is_unanswered()
            || self.end.as_ref().is_some_and(|end| {
                let settled = matches!(
                    end.reason(),
                    EndReason::NoAnswer | EndReason::AwayTooLong | EndReason::MemoryLost
                );
                end.outcome() == Outcome::Uncertain && !settled
            })
    }

    /// Whether it is to be stopped.
    pub fn is_stopped(&self) -> bool {
        self.stop() != EndReason::Unspecified
    }
}

/// Reads what a core before this one kept.
pub fn load(path: &Path) -> io::Result<Disk> {
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Disk::default()),
        bytes => bytes?,
    };
    Disk::decode(bytes.as_slice()).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
}

/// Writes all of it. What need not outlive the core is left out.
pub fn save(path: &Path, disk: &Disk) -> io::Result<()> {
    let mut disk = disk.clone();
    disk.actions
        .retain(|_, action| action.intent || action.stage() != Stage::Open);
    write_whole(path, &disk.encode_to_vec())
}

/// The events, on the disk and in the memory.
#[derive(Debug)]
pub struct Events {
    path: PathBuf,
    kept: Mutex<Vec<Event>>,
    last: watch::Sender<u64>,
}

impl Events {
    /// Reads those of the cores before.
    pub fn load(path: &Path) -> io::Result<Self> {
        let bytes = match fs::read(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => Vec::new(),
            bytes => bytes?,
        };
        let mut rest = bytes.as_slice();
        let mut kept: Vec<Event> = Vec::new();
        let mut whole = 0;
        while let Ok(event) = Event::decode_length_delimited(&mut rest) {
            whole = bytes.len() - rest.len();
            kept.push(event);
            if rest.is_empty() {
                break;
            }
        }
        if whole < bytes.len() {
            // The core died in the middle of the last one.
            write_whole(path, &bytes[..whole])?;
        }
        let last = kept.last().map_or(0, |event| event.id);
        Ok(Self {
            path: path.to_owned(),
            kept: Mutex::new(kept),
            last: watch::Sender::new(last),
        })
    }

    /// The number of the last one.
    pub fn last(&self) -> u64 {
        *self.last.borrow()
    }

    /// Hears of each new one.
    pub fn watch(&self) -> watch::Receiver<u64> {
        self.last.subscribe()
    }

    /// Adds one and gives it its number.
    pub fn add(&self, mut event: Event) -> io::Result<()> {
        let id = self.last() + 1;
        event.id = id;
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?
            .write_all(&event.encode_length_delimited_to_vec())?;
        self.kept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(event);
        self.last.send_replace(id);
        Ok(())
    }

    /// Changes what is kept, in its place.
    pub fn change(&self, change: impl Fn(&mut Event)) -> io::Result<()> {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = kept.clone();
        changed.iter_mut().for_each(change);
        let whole = changed
            .iter()
            .flat_map(Message::encode_length_delimited_to_vec);
        write_whole(&self.path, &whole.collect::<Vec<u8>>())?;
        *kept = changed;
        Ok(())
    }

    /// Those after a cursor.
    pub fn after(&self, cursor: u64) -> Vec<Event> {
        let kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        let from = kept.partition_point(|event| event.id <= cursor);
        kept[from..].to_vec()
    }
}
