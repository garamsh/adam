//! What the core has on its disk, and the one rule of it: nothing is sent before it is there. What a
//! method returns to be sent comes out only after its write is committed.
//!
//! A write that a halt, a cancel or the end of an open action needs has room set aside: a file the
//! journal gives up when the disk is full. Until that file is back, every other write is refused.

pub mod actions;
pub mod brains;
pub mod halt;
mod reserve;

use std::path::Path;

use prost::Message;
use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior};

use crate::stop::Write;
#[cfg(feature = "stop-points")]
use crate::stop::{Side, StopFile, Stops};
use adam_contract::plugin::v1alpha1::Input;
use reserve::Reserve;

/// The layout of the tables. A journal of another is not opened.
const VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE body (
    halt_number INTEGER NOT NULL,
    ended_up_to INTEGER NOT NULL,
    halted_by TEXT NOT NULL,
    halted_reason TEXT NOT NULL
);
INSERT INTO body VALUES (0, 0, '', '');
CREATE TABLE brain (
    name TEXT PRIMARY KEY,
    key_prefix TEXT NOT NULL UNIQUE,
    next_record INTEGER NOT NULL,
    next_input INTEGER NOT NULL
);
CREATE TABLE action (
    key TEXT PRIMARY KEY,
    brain TEXT NOT NULL,
    unit TEXT NOT NULL,
    identity BLOB NOT NULL,
    device TEXT NOT NULL,
    type TEXT NOT NULL,
    digest BLOB NOT NULL,
    sending INTEGER NOT NULL,
    looked_up INTEGER NOT NULL,
    phase INTEGER NOT NULL,
    heard INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    ended BLOB,
    ask_again INTEGER NOT NULL,
    settled INTEGER NOT NULL
);
CREATE INDEX action_unit ON action (unit);
CREATE TABLE forget (unit TEXT NOT NULL, key TEXT NOT NULL, PRIMARY KEY (unit, key));
CREATE TABLE input (
    brain TEXT NOT NULL,
    number INTEGER NOT NULL,
    body BLOB NOT NULL,
    PRIMARY KEY (brain, number)
);
CREATE TABLE host_call (
    call INTEGER NOT NULL,
    key TEXT NOT NULL,
    digest BLOB NOT NULL,
    number INTEGER NOT NULL,
    at_ns INTEGER NOT NULL,
    PRIMARY KEY (call, key)
);
CREATE TABLE record (
    brain TEXT NOT NULL,
    number INTEGER NOT NULL,
    content BLOB NOT NULL,
    PRIMARY KEY (brain, number)
);
CREATE TABLE snapshot (brain TEXT PRIMARY KEY, up_to INTEGER NOT NULL, content BLOB NOT NULL);
";

/// Why the journal did not do what it was asked. Nothing of a failed write is kept.
#[derive(Debug, thiserror::Error)]
pub enum JournalError {
    /// No room. The same call works when there is room again.
    #[error("the disk is full")]
    DiskFull,
    /// The journal cannot be read or written, or what is in it makes no sense. The body stops; it is
    /// not repaired by guessing.
    #[error("the journal is broken: {0}")]
    Broken(String),
}

impl From<rusqlite::Error> for JournalError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DiskFull) => Self::DiskFull,
            _ => Self::Broken(error.to_string()),
        }
    }
}

impl From<std::io::Error> for JournalError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Self::DiskFull,
            _ => Self::Broken(error.to_string()),
        }
    }
}

impl From<prost::DecodeError> for JournalError {
    fn from(error: prost::DecodeError) -> Self {
        Self::Broken(error.to_string())
    }
}

/// An input that is on the disk and may be sent to its brain.
#[derive(Clone, Debug, PartialEq)]
pub struct BrainInput {
    /// The brain.
    pub brain: String,
    /// The input, with its number.
    pub input: Input,
}

/// What a write lets the core send.
#[derive(Debug, Default, PartialEq)]
pub struct Effects {
    /// Ends for their brains.
    pub ends: Vec<actions::Ending>,
    /// Inputs for their brains.
    pub inputs: Vec<BrainInput>,
    /// Stops for connections, where the unit is reached.
    pub stops: Vec<actions::Stop>,
}

/// How a journal is opened.
pub struct Options {
    /// Bytes set aside for halts, cancels and ends.
    pub reserve_bytes: u64,
    /// Told of each write. `None`: the body's `stop/core/stop-at` file says where to stop.
    #[cfg(feature = "stop-points")]
    pub stops: Option<Box<dyn Stops>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            reserve_bytes: 32 * 1024 * 1024,
            #[cfg(feature = "stop-points")]
            stops: None,
        }
    }
}

/// Whether a write may use the room set aside.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    Ordinary,
    SetAside,
}

/// The journal of one body. One core has it at a time.
pub struct Journal {
    db: Connection,
    reserve: Reserve,
    #[cfg(feature = "stop-points")]
    stops: Option<Box<dyn Stops>>,
}

impl Journal {
    /// Opens the journal in the body's `folder`, and makes it when there is none.
    pub fn open(folder: &Path, options: Options) -> Result<Self, JournalError> {
        std::fs::create_dir_all(folder)?;
        let mut db = Connection::open(folder.join("journal.db"))?;
        // Held for as long as the journal is open, so that a second core cannot write it.
        db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Every commit waits until it is on the disk, past the drive's own cache on macOS.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "fullfsync", true)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let found: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match found {
            0 => {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", VERSION)?;
                tx.commit()?;
            }
            VERSION => tx.commit()?,
            other => {
                return Err(JournalError::Broken(format!(
                    "it has the layout {other}, this core reads {VERSION}"
                )));
            }
        }
        let mut reserve = Reserve::new(folder.join("reserve"), options.reserve_bytes);
        // A full disk does not keep the core from starting: it still has to halt and take ends.
        match reserve.ensure() {
            Ok(()) | Err(JournalError::DiskFull) => {}
            Err(broken) => return Err(broken),
        }
        #[cfg(feature = "stop-points")]
        let stops = match options.stops {
            Some(stops) => Some(stops),
            None => Some(Box::new(StopFile::new(folder)) as Box<dyn Stops>),
        };
        Ok(Self {
            db,
            reserve,
            #[cfg(feature = "stop-points")]
            stops,
        })
    }

    /// Whether the room set aside is given up, so that nothing new is taken.
    pub fn disk_full(&self) -> bool {
        !self.reserve.held()
    }

    /// The one place that commits.
    fn write<T>(
        &mut self,
        #[cfg_attr(
            not(feature = "stop-points"),
            expect(unused_variables, reason = "only a stop point is told the place")
        )]
        site: Write,
        room: Room,
        mut work: impl FnMut(&Transaction<'_>) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        if room == Room::Ordinary {
            self.reserve.ensure()?;
        }
        #[cfg(feature = "stop-points")]
        let stops = self.stops.as_deref();
        let mut attempt = |db: &mut Connection| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = work(&tx)?;
            #[cfg(feature = "stop-points")]
            if let Some(stops) = stops {
                stops.at(site, Side::Before);
            }
            tx.commit()?;
            #[cfg(feature = "stop-points")]
            if let Some(stops) = stops {
                stops.at(site, Side::After);
            }
            Ok(value)
        };
        match attempt(&mut self.db) {
            Err(JournalError::DiskFull) if room == Room::SetAside && self.reserve.held() => {
                self.reserve.release()?;
                attempt(&mut self.db)
            }
            done => done,
        }
    }
}

/// A number as SQLite has it.
fn stored(number: u64) -> Result<i64, JournalError> {
    i64::try_from(number).map_err(|_| JournalError::Broken(format!("{number} is too large")))
}

fn read_number(number: i64) -> Result<u64, JournalError> {
    u64::try_from(number).map_err(|_| JournalError::Broken(format!("{number} is negative")))
}

/// Puts an input behind the others of its brain.
fn add_input(
    tx: &Transaction<'_>,
    brain: &str,
    mut input: Input,
) -> Result<BrainInput, JournalError> {
    let number: i64 = tx.query_row(
        "UPDATE brain SET next_input = next_input + 1 WHERE name = ?1 RETURNING next_input - 1",
        [brain],
        |row| row.get(0),
    )?;
    input.number = read_number(number)?;
    tx.execute(
        "INSERT INTO input VALUES (?1, ?2, ?3)",
        (brain, number, input.encode_to_vec()),
    )?;
    Ok(BrainInput {
        brain: brain.to_owned(),
        input,
    })
}

#[cfg(test)]
mod tests {
    use bytes::Bytes;

    use super::*;
    use crate::journal::brains::{StateWrite, Stored};

    #[test]
    fn a_write_that_sqlite_has_no_room_for_keeps_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        journal.brain_start("main").unwrap();
        let pages: i64 = journal
            .db
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap();
        journal
            .db
            .pragma_update(None, "max_page_count", pages)
            .unwrap();
        let record = StateWrite::Record {
            number: 1,
            content: Bytes::from(vec![7; 1 << 20]),
            held_inputs: Vec::new(),
            settled_keys: Vec::new(),
        };
        assert!(matches!(
            journal.write_state("main", &record),
            Err(JournalError::DiskFull)
        ));
        let kept = journal.kept("main").unwrap().unwrap();
        assert_eq!((kept.start.next_record, kept.records.len()), (1, 0));
        journal
            .db
            .pragma_update(None, "max_page_count", 1_000_000)
            .unwrap();
        assert_eq!(journal.write_state("main", &record).unwrap(), Stored::Yes);
    }
}
