//! What is kept for each brain: the start of its keys, its inputs, and its state, which the core
//! never reads.

use adam_contract::plugin::v1alpha1::{HostCancel, HostSaid, Input, input::What};
use bytes::Bytes;
use prost::Message;
use rusqlite::{OptionalExtension, Transaction};
use sha2::{Digest, Sha256};

use super::actions::{Ending, any_open, ends_of, of_brain, settle};
use super::{BrainInput, Journal, JournalError, Room, add_input, read_number, stored};
use crate::key::RepeatKey;
use crate::stop::Write;

/// What the layout 4 has beside that of 3: whether the state of a brain may hold something untrusted. One
/// from before it may.
pub(super) const TAINTED: &str = "ALTER TABLE brain ADD COLUMN tainted INTEGER NOT NULL DEFAULT 1;";

const SAY: i64 = 1;
const CANCEL: i64 = 2;

/// How long a host's key stands for its call.
const HOST_KEY_NS: i64 = 7 * 24 * 60 * 60 * 1_000_000_000;

/// What a brain starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    /// Every repeat key of the brain begins with it.
    pub key_prefix: String,
    /// The number the next record has to have.
    pub next_record: u64,
    /// Its state may hold something untrusted that it read.
    pub tainted: bool,
}

/// All that is kept for a brain.
#[derive(Debug, PartialEq)]
pub struct Kept {
    /// Where its keys and records go on.
    pub start: Start,
    /// The last record the snapshot stands for, and the snapshot.
    pub snapshot: Option<(u64, Bytes)>,
    /// The records after it, in order.
    pub records: Vec<(u64, Bytes)>,
    /// The inputs its state does not hold, in order.
    pub inputs: Vec<Input>,
    /// The ends its state does not hold.
    pub ends: Vec<Ending>,
}

/// What a call of the host came to.
#[derive(Debug, PartialEq)]
pub enum Taken {
    /// It is on the disk as a new input, to send now.
    New(BrainInput),
    /// It was taken before, under this number.
    Before(u64),
    /// The key stands for another call.
    OtherContent,
    /// No brain of this name has started.
    NoSuchBrain,
}

/// A call of the host that a key stands for.
#[derive(Clone, Copy, Debug)]
pub enum HostCall {
    /// A `Say`.
    Say,
    /// A `Cancel`.
    Cancel,
}

/// One whole write of a brain's state.
#[derive(Clone, Debug)]
pub enum StateWrite {
    /// A record.
    Record {
        /// Its number.
        number: u64,
        /// What the brain wrote.
        content: Bytes,
        /// The inputs it holds.
        held_inputs: Vec<u64>,
        /// The keys whose end it holds, and those the brain gives up.
        settled_keys: Vec<RepeatKey>,
    },
    /// A snapshot that stands for all records up to one.
    Snapshot {
        /// The last record it stands for.
        up_to: u64,
        /// What the brain wrote.
        content: Bytes,
    },
}

/// Whether a write of a state is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stored {
    /// It is on the disk.
    Yes,
    /// A number was used for other content, is not the next, or is too large to be one.
    WrongNumber,
    /// A settled key is not one of this brain's. A fault of the brain, for which the contract has
    /// no word of its own.
    ForeignKey,
    /// A settled key is of an action that is open.
    OpenKey,
}

impl Journal {
    /// The start of a brain. A brain that is new gets a key prefix, which is on the disk before this
    /// returns.
    pub fn brain_start(&mut self, brain: &str) -> Result<Start, JournalError> {
        self.brain_start_in(brain, Room::Ordinary)
    }

    /// The same for a stop of a brain that has not started yet, which a full disk has room for.
    pub fn brain_start_to_stop(&mut self, brain: &str) -> Result<Start, JournalError> {
        self.brain_start_in(brain, Room::Stops)
    }

    fn brain_start_in(&mut self, brain: &str, room: Room) -> Result<Start, JournalError> {
        let tx = self.db.transaction()?;
        if let Some(start) = start_of(&tx, brain)? {
            return Ok(start);
        }
        drop(tx);
        let prefix = new_prefix()?;
        self.write(Write::BrainStart, room, |tx| {
            tx.execute(
                "INSERT INTO brain VALUES (?1, ?2, 1, 1, 0)",
                (brain, &prefix),
            )?;
            Ok(Start {
                key_prefix: prefix.clone(),
                next_record: 1,
                tainted: false,
            })
        })
    }

    /// Takes what the host said to a brain that has started.
    pub fn host_said(
        &mut self,
        brain: &str,
        key: &str,
        asked: &[u8],
        said: &HostSaid,
        now_ns: i64,
    ) -> Result<Taken, JournalError> {
        let digest = digest_of(asked);
        self.write(Write::HostSaid, Room::Ordinary, |tx| {
            take(
                tx,
                SAY,
                key,
                &digest,
                brain,
                What::Said(said.clone()),
                now_ns,
            )
        })
    }

    /// Takes the host's cancel of a brain's task. On a full disk a cancel that still waits for the
    /// brain is this one.
    pub fn host_cancel(
        &mut self,
        brain: &str,
        key: &str,
        asked: &[u8],
        cancel: &HostCancel,
        now_ns: i64,
    ) -> Result<Taken, JournalError> {
        let digest = digest_of(asked);
        if self.take_all().is_err() {
            let tx = self.db.transaction()?;
            let waiting = inputs_of(&tx, brain)?
                .into_iter()
                .find(|input| matches!(input.what, Some(What::Cancel(_))));
            if let Some(input) = waiting {
                return Ok(Taken::Before(input.number));
            }
        }
        self.write(Write::HostCancel, Room::Stops, |tx| {
            take(
                tx,
                CANCEL,
                key,
                &digest,
                brain,
                What::Cancel(cancel.clone()),
                now_ns,
            )
        })
    }

    /// What a call of the host came to before, if its key stands for one. `asked` is the call as
    /// it came, which says whether this is that call again.
    pub fn host_taken(
        &mut self,
        call: HostCall,
        key: &str,
        asked: &[u8],
        now_ns: i64,
    ) -> Result<Option<Taken>, JournalError> {
        let call = match call {
            HostCall::Say => SAY,
            HostCall::Cancel => CANCEL,
        };
        let before = self
            .db
            .query_row(
                "SELECT digest, number FROM host_call WHERE call = ?1 AND key = ?2 AND at_ns >= ?3",
                (call, key, now_ns.saturating_sub(HOST_KEY_NS)),
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((taken, number)) = before else {
            return Ok(None);
        };
        Ok(Some(if is_same(&taken, &digest_of(asked)) {
            Taken::Before(read_number(number)?)
        } else {
            Taken::OtherContent
        }))
    }

    /// Whether a brain has inputs that its state does not hold.
    pub fn has_inputs(&self, brain: &str) -> Result<bool, JournalError> {
        let found = self.db.query_row(
            "SELECT EXISTS (SELECT 1 FROM input WHERE brain = ?1)",
            [brain],
            |row| row.get(0),
        )?;
        Ok(found)
    }

    /// The brain read something untrusted. It is on the disk with the next write of its state, and
    /// without one it is gone with the brain, as what was read is.
    pub fn taint(&mut self, brain: &str) {
        self.tainted.insert(brain.to_owned());
    }

    /// Stores a record or a snapshot. A record drops the inputs and keys it names in the same write.
    pub fn write_state(&mut self, brain: &str, write: &StateWrite) -> Result<Stored, JournalError> {
        let tainted = self.tainted.contains(brain);
        match write {
            StateWrite::Record {
                number,
                content,
                held_inputs,
                settled_keys,
            } => self.write(Write::Record, Room::Ordinary, |tx| {
                let stored = record(tx, brain, *number, content, held_inputs, settled_keys)?;
                mark(tx, brain, tainted && stored == Stored::Yes)?;
                Ok(stored)
            }),
            StateWrite::Snapshot { up_to, content } => {
                self.write(Write::Snapshot, Room::Ordinary, |tx| {
                    let stored = snapshot(tx, brain, *up_to, content)?;
                    mark(tx, brain, tainted && stored == Stored::Yes)?;
                    Ok(stored)
                })
            }
        }
    }

    /// All that is kept for a brain that has started.
    pub fn kept(&mut self, brain: &str) -> Result<Option<Kept>, JournalError> {
        // What it read before and did not write down is not in what it starts from.
        self.tainted.remove(brain);
        let tx = self.db.transaction()?;
        let Some(start) = start_of(&tx, brain)? else {
            return Ok(None);
        };
        let snapshot = tx
            .query_row(
                "SELECT up_to, content FROM snapshot WHERE brain = ?1",
                [brain],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let snapshot = match snapshot {
            Some((up_to, content)) => Some((read_number(up_to)?, Bytes::from(content))),
            None => None,
        };
        let mut select =
            tx.prepare("SELECT number, content FROM record WHERE brain = ?1 ORDER BY number")?;
        let rows = select.query_map([brain], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
        })?;
        let mut records = Vec::new();
        for row in rows {
            let (number, content) = row?;
            records.push((read_number(number)?, Bytes::from(content)));
        }
        Ok(Some(Kept {
            start,
            snapshot,
            records,
            inputs: inputs_of(&tx, brain)?,
            ends: ends_of(&tx, brain)?,
        }))
    }
}

pub(super) fn start_of(tx: &Transaction<'_>, brain: &str) -> Result<Option<Start>, JournalError> {
    let found = tx
        .query_row(
            "SELECT key_prefix, next_record, tainted FROM brain WHERE name = ?1",
            [brain],
            |row| {
                let next: i64 = row.get(1)?;
                Ok((row.get::<_, String>(0)?, next, row.get::<_, bool>(2)?))
            },
        )
        .optional()?;
    found
        .map(|(key_prefix, next, tainted)| {
            Ok(Start {
                key_prefix,
                next_record: read_number(next)?,
                tainted,
            })
        })
        .transpose()
}

fn mark(tx: &Transaction<'_>, brain: &str, tainted: bool) -> Result<(), JournalError> {
    if tainted {
        tx.execute(
            "UPDATE brain SET tainted = 1 WHERE name = ?1 AND tainted = 0",
            [brain],
        )?;
    }
    Ok(())
}

/// 12 random characters and `-`.
pub(super) fn new_prefix() -> Result<String, JournalError> {
    const LETTERS: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut random = [0_u8; 12];
    getrandom::fill(&mut random).map_err(|error| JournalError::Broken(error.to_string()))?;
    let mut prefix: String = random
        .iter()
        .map(|byte| char::from(LETTERS[usize::from(*byte) % LETTERS.len()]))
        .collect();
    prefix.push('-');
    Ok(prefix)
}

fn digest_of(asked: &[u8]) -> Vec<u8> {
    Sha256::digest(asked).to_vec()
}

/// Whether a call is the one that was taken under its key. What a call of a forgotten conversation said
/// is not known any more, so its key stands for it alone.
fn is_same(taken: &[u8], digest: &[u8]) -> bool {
    taken.is_empty() || taken == digest
}

fn take(
    tx: &Transaction<'_>,
    call: i64,
    key: &str,
    digest: &[u8],
    brain: &str,
    what: What,
    now_ns: i64,
) -> Result<Taken, JournalError> {
    if start_of(tx, brain)?.is_none() {
        return Ok(Taken::NoSuchBrain);
    }
    tx.execute(
        "DELETE FROM host_call WHERE at_ns < ?1",
        [now_ns.saturating_sub(HOST_KEY_NS)],
    )?;
    let before = tx
        .query_row(
            "SELECT digest, number FROM host_call WHERE call = ?1 AND key = ?2",
            (call, key),
            |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?;
    if let Some((taken, number)) = before {
        return Ok(if is_same(&taken, digest) {
            Taken::Before(read_number(number)?)
        } else {
            Taken::OtherContent
        });
    }
    let input = Input {
        number: 0,
        at_ns: now_ns,
        what: Some(what),
    };
    let added = add_input(tx, brain, input)?;
    tx.execute(
        "INSERT INTO host_call (call, key, digest, number, at_ns, brain)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (
            call,
            key,
            digest,
            stored(added.input.number)?,
            now_ns,
            brain,
        ),
    )?;
    Ok(Taken::New(added))
}

fn inputs_of(tx: &Transaction<'_>, brain: &str) -> Result<Vec<Input>, JournalError> {
    let mut select = tx.prepare("SELECT body FROM input WHERE brain = ?1 ORDER BY number")?;
    let rows = select.query_map([brain], |row| row.get::<_, Vec<u8>>(0))?;
    rows.map(|body| Ok(Input::decode(body?.as_slice())?))
        .collect()
}

fn record(
    tx: &Transaction<'_>,
    brain: &str,
    number: u64,
    content: &Bytes,
    held_inputs: &[u64],
    settled_keys: &[RepeatKey],
) -> Result<Stored, JournalError> {
    let Some(start) = start_of(tx, brain)? else {
        return Ok(Stored::WrongNumber);
    };
    // What a brain says can be any number; one that SQLite cannot hold names nothing.
    let held: Result<Vec<i64>, _> = held_inputs.iter().map(|&input| input.try_into()).collect();
    let (Ok(as_stored), Ok(held)) = (i64::try_from(number), held) else {
        return Ok(Stored::WrongNumber);
    };
    if number != start.next_record {
        let same = tx
            .query_row(
                "SELECT content = ?3 FROM record WHERE brain = ?1 AND number = ?2",
                (brain, as_stored, content.as_ref()),
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        return Ok(if same == Some(true) {
            Stored::Yes
        } else {
            Stored::WrongNumber
        });
    }
    // Looked at before anything is changed, since a refused write keeps nothing.
    for key in settled_keys {
        if !of_brain(tx, brain, key)? {
            return Ok(Stored::ForeignKey);
        }
    }
    if any_open(tx, settled_keys)? {
        return Ok(Stored::OpenKey);
    }
    tx.execute(
        "INSERT INTO record VALUES (?1, ?2, ?3)",
        (brain, as_stored, content.as_ref()),
    )?;
    tx.execute(
        "UPDATE brain SET next_record = next_record + 1 WHERE name = ?1",
        [brain],
    )?;
    for input in held {
        tx.execute(
            "DELETE FROM input WHERE brain = ?1 AND number = ?2",
            (brain, input),
        )?;
    }
    settle(tx, settled_keys)?;
    Ok(Stored::Yes)
}

fn snapshot(
    tx: &Transaction<'_>,
    brain: &str,
    up_to: u64,
    content: &Bytes,
) -> Result<Stored, JournalError> {
    let Some(start) = start_of(tx, brain)? else {
        return Ok(Stored::WrongNumber);
    };
    if up_to == 0 || up_to.checked_add(1) != Some(start.next_record) {
        return Ok(Stored::WrongNumber);
    }
    tx.execute(
        "INSERT OR REPLACE INTO snapshot VALUES (?1, ?2, ?3)",
        (brain, stored(up_to)?, content.as_ref()),
    )?;
    tx.execute(
        "DELETE FROM record WHERE brain = ?1 AND number <= ?2",
        (brain, stored(up_to)?),
    )?;
    Ok(Stored::Yes)
}
