//! What the core has on its disk, and the one rule of it: nothing is sent before it is there. What a
//! method returns to be sent comes out only after its write is committed.
//!
//! Room is set aside on the disk in two files, which the journal gives up when the disk is full:
//! one that the end of an open action may use, and a smaller one that only a halt or a cancel may
//! use. Until both are back, every write that is neither is refused.

pub mod actions;
pub mod brains;
pub mod events;
pub mod forget;
pub mod halt;
mod reserve;
pub mod spec;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use prost::Message;
use rusqlite::{Connection, ErrorCode, Transaction, TransactionBehavior};

use crate::key::RepeatKey;
use crate::stop::Write;
#[cfg(feature = "stop-points")]
use crate::stop::{Side, StopFile, Stops};
use adam_contract::plugin::v1alpha1::{Input, Running};
use reserve::Reserve;

/// The layout of the tables. A journal of another is not opened.
const VERSION: i64 = 3;
/// The one before, which is brought to this one.
const BEFORE: i64 = 2;

const ACTION: &str = "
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
    told INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    ended BLOB,
    ask_again INTEGER NOT NULL,
    settled INTEGER NOT NULL
";

/// The layout 2. What 3 has beside it is in `forget.rs`.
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
CREATE TABLE action (ACTION_COLUMNS);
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
CREATE TABLE spec (revision INTEGER NOT NULL, content BLOB NOT NULL);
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

/// An action of which the connection promised that this sending never starts. Its brain may send it
/// again under the same key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unstarted {
    /// The brain.
    pub brain: String,
    /// The action's key.
    pub key: RepeatKey,
}

/// An action that was heard to run for the first time, for its brain.
#[derive(Clone, Debug, PartialEq)]
pub struct Started {
    /// The brain.
    pub brain: String,
    /// The action's key.
    pub key: RepeatKey,
    /// What the connection said of it.
    pub running: Running,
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
    /// Sendings that are closed as "not started", for their brains.
    pub not_started: Vec<Unstarted>,
    /// Actions that run, for their brains.
    pub started: Vec<Started>,
}

/// For how long the key of a host's call stands for it, when nothing else is said.
pub const KEYS_KEPT: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How a journal is opened.
pub struct Options {
    /// Bytes set aside for ends.
    pub reserve_bytes: u64,
    /// Bytes set aside for halts and cancels alone.
    pub stop_reserve_bytes: u64,
    /// For how long the key of a host's call stands for it.
    pub keys_kept: Duration,
    /// Told of each write. `None`: the body's `stop/core/stop-at` file says where to stop.
    #[cfg(feature = "stop-points")]
    pub stops: Option<Box<dyn Stops>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            reserve_bytes: 32 * 1024 * 1024,
            stop_reserve_bytes: 4 * 1024 * 1024,
            keys_kept: KEYS_KEPT,
            #[cfg(feature = "stop-points")]
            stops: None,
        }
    }
}

/// What a write may use of the room set aside.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Room {
    /// None: it is refused while any is given up.
    Ordinary,
    /// The room for ends.
    Ends,
    /// All of it.
    Stops,
}

/// What is told of the writes, for the stop points. Without the feature it is nothing.
struct Points {
    #[cfg(feature = "stop-points")]
    stops: Box<dyn Stops>,
}

#[cfg_attr(
    not(feature = "stop-points"),
    expect(
        unused_variables,
        clippy::unused_self,
        reason = "only a stop point is told"
    )
)]
impl Points {
    fn before(&self, site: Write) {
        #[cfg(feature = "stop-points")]
        self.stops.at(site, Side::Before);
    }

    fn after(&self, site: Write) {
        #[cfg(feature = "stop-points")]
        self.stops.at(site, Side::After);
    }

    /// Takes the room of `reserve` again where it was given up.
    fn take(&self, reserve: &Reserve) -> Result<(), JournalError> {
        if reserve.held() {
            return Ok(());
        }
        self.before(Write::ReserveTake);
        reserve.take()?;
        self.after(Write::ReserveTake);
        Ok(())
    }

    /// Gives the room of `reserve` up. Says whether there was any.
    fn give_up(&self, reserve: &Reserve) -> Result<bool, JournalError> {
        if !reserve.has_file() {
            return Ok(false);
        }
        self.before(Write::ReserveRelease);
        reserve.release()?;
        self.after(Write::ReserveRelease);
        Ok(true)
    }
}

/// The journal of one body. One core has it at a time.
pub struct Journal {
    db: Connection,
    log: events::Log,
    folder: PathBuf,
    for_ends: Reserve,
    for_stops: Reserve,
    points: Points,
    /// Whether something new was refused for want of room, and no room was seen since.
    refused: bool,
    /// `Options::keys_kept` in nanoseconds.
    keys_kept_ns: i64,
    /// The sendings that a connection said run, since it last registered their unit.
    answered: BTreeSet<(String, RepeatKey, u32)>,
    /// How far the outputs that flow got, as far as it was told. Not on the disk, since none goes on
    /// after the core.
    reached: BTreeMap<RepeatKey, u64>,
}

impl Journal {
    /// Opens the journal in the body's `folder`, and makes it when there is none.
    pub fn open(folder: &Path, options: Options) -> Result<Self, JournalError> {
        std::fs::create_dir_all(folder)?;
        let path = folder.join("journal.db");
        let length = |path: &Path| std::fs::metadata(path).map_or(0, |file| file.len());
        // SQLite would take it for a new journal, and the body would not be halted any more.
        if length(&path) == 0 && length(&folder.join("journal.db-wal")) > 0 {
            return Err(JournalError::Broken(
                "journal.db is empty and its log is not".to_owned(),
            ));
        }
        let points = Points {
            #[cfg(feature = "stop-points")]
            stops: options
                .stops
                .unwrap_or_else(|| Box::new(StopFile::new(folder))),
        };
        let mut db = Connection::open(path)?;
        // Held for as long as the journal is open, so that a second core cannot write it.
        db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Every commit waits until it is on the disk, past the drive's own cache on macOS.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "fullfsync", true)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        let found: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match found {
            0 | BEFORE => {
                if found == 0 {
                    tx.execute_batch(&SCHEMA.replace("ACTION_COLUMNS", ACTION))?;
                }
                tx.execute_batch(forget::TABLES)?;
                tx.pragma_update(None, "user_version", VERSION)?;
                points.before(Write::Schema);
                tx.commit()?;
                points.after(Write::Schema);
            }
            VERSION => tx.commit()?,
            other => {
                return Err(JournalError::Broken(format!(
                    "it has the layout {other}, this core reads {VERSION}"
                )));
            }
        }
        // What is deleted is overwritten where that takes no more writes. The rest goes when a
        // conversation is forgotten.
        db.pragma_update(None, "secure_delete", "FAST")?;
        // The actions that need no intent. They are never on the disk.
        db.pragma_update(None, "temp_store", "MEMORY")?;
        db.execute_batch(&format!("CREATE TEMP TABLE passing ({ACTION})"))?;
        let mut journal = Self {
            db,
            log: events::Log::open(folder),
            folder: folder.to_owned(),
            for_ends: Reserve::new(folder.join("reserve"), options.reserve_bytes),
            for_stops: Reserve::new(folder.join("reserve-stops"), options.stop_reserve_bytes),
            points,
            refused: false,
            keys_kept_ns: i64::try_from(options.keys_kept.as_nanos()).unwrap_or(i64::MAX),
            answered: BTreeSet::new(),
            reached: BTreeMap::new(),
        };
        // A full disk does not keep the core from starting: it still has to halt and take ends.
        journal.take_room_again()?;
        Ok(journal)
    }

    /// Ends the journal in order, after the event of everything it holds. After an end without this,
    /// readers of the events are told that some may be missing.
    pub fn close(self) {
        self.log.close();
    }

    /// Fails the write of every halt with this reason, for tests.
    #[cfg(test)]
    pub(crate) fn refuse_halts_that_say(&self, reason: &str) {
        let trigger = format!(
            "CREATE TEMP TRIGGER refused BEFORE UPDATE ON body WHEN NEW.halted_reason = '{reason}'
             BEGIN SELECT RAISE(FAIL, 'refused'); END"
        );
        self.db.execute_batch(&trigger).unwrap();
    }

    /// Takes halts again after [`Journal::refuse_halts_that_say`].
    #[cfg(test)]
    pub(crate) fn take_halts_again(&self) {
        self.db.execute_batch("DROP TRIGGER refused").unwrap();
    }

    /// Whether nothing new is taken for want of room: it was refused, or room set aside is given up.
    pub fn disk_full(&self) -> bool {
        self.refused || !(self.for_ends.held() && self.for_stops.held())
    }

    /// Takes the room set aside again where it was given up and there is room for it now, and looks
    /// whether there is room for something new.
    ///
    /// # Errors
    ///
    /// When the disk fails otherwise than by having no room.
    pub fn take_room_again(&mut self) -> Result<(), JournalError> {
        self.refused = self.refused && reserve::no_room(&self.folder);
        match self.take_all() {
            Err(JournalError::DiskFull) => Ok(()),
            done => done,
        }
    }

    /// The room for stops first: it is the one that must not be missing.
    fn take_all(&self) -> Result<(), JournalError> {
        self.points.take(&self.for_stops)?;
        self.points.take(&self.for_ends)
    }

    /// The one place that commits what the core is told.
    fn write<T>(
        &mut self,
        site: Write,
        room: Room,
        work: impl FnMut(&Transaction<'_>) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        let done = self.write_into(site, room, work);
        if room == Room::Ordinary {
            self.refused = matches!(done, Err(JournalError::DiskFull));
        }
        done
    }

    fn write_into<T>(
        &mut self,
        site: Write,
        room: Room,
        mut work: impl FnMut(&Transaction<'_>) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        match room {
            Room::Ordinary => self.take_all()?,
            // What is set aside for stops is never an end's: without it an end waits.
            Room::Ends => self.points.take(&self.for_stops)?,
            Room::Stops => {}
        }
        let points = &self.points;
        let mut attempt = |db: &mut Connection| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let value = work(&tx)?;
            points.before(site);
            tx.commit()?;
            points.after(site);
            Ok(value)
        };
        let mut done = attempt(&mut self.db);
        if room != Room::Ordinary
            && matches!(done, Err(JournalError::DiskFull))
            && points.give_up(&self.for_ends)?
        {
            done = attempt(&mut self.db);
        }
        if room == Room::Stops
            && matches!(done, Err(JournalError::DiskFull))
            && points.give_up(&self.for_stops)?
        {
            done = attempt(&mut self.db);
        }
        // SQLite calls a full quota a failed read or write, so the disk is asked.
        match done {
            Err(JournalError::Broken(_)) if reserve::no_room(&self.folder) => {
                Err(JournalError::DiskFull)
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
    use adam_contract::plugin::v1alpha1::HostSaid;

    #[test]
    fn a_commit_waits_for_the_disk() {
        let folder = tempfile::tempdir().unwrap();
        let journal = Journal::open(folder.path(), Options::default()).unwrap();
        let full: i64 = journal
            .db
            .query_row("PRAGMA synchronous", [], |row| row.get(0))
            .unwrap();
        assert_eq!(full, 2);
    }

    #[test]
    fn a_key_that_names_no_open_sending_is_not_kept_as_answered() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let key = RepeatKey::parse("nobody-1").unwrap();
        journal
            .running("unit", &key, 1, &Running::default(), 1)
            .unwrap();
        assert!(journal.answered.is_empty());
    }

    #[test]
    fn a_journal_of_another_layout_is_not_opened() {
        let folder = tempfile::tempdir().unwrap();
        let journal = Journal::open(folder.path(), Options::default()).unwrap();
        journal
            .db
            .pragma_update(None, "user_version", VERSION + 1)
            .unwrap();
        drop(journal);
        assert!(matches!(
            Journal::open(folder.path(), Options::default()),
            Err(JournalError::Broken(_))
        ));
    }

    #[test]
    fn a_journal_of_the_layout_before_keeps_its_conversation_and_can_forget_it() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let prefix = journal.brain_start("main").unwrap().key_prefix;
        let said = HostSaid::default();
        journal.host_said("main", "say", b"said", &said, 1).unwrap();
        // Back to what the layout 2 was, with a key that a connection has yet to let go of.
        let undo = format!(
            "DROP TABLE kept_by; DROP TABLE still_running; DROP TABLE forgotten;
             ALTER TABLE host_call DROP COLUMN brain;
             INSERT INTO forget VALUES ('desk', '{prefix}1');
             PRAGMA user_version = {BEFORE};"
        );
        journal.db.execute_batch(&undo).unwrap();
        drop(journal);

        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let kept = journal.kept("main").unwrap().unwrap();
        assert_eq!(
            (kept.start.key_prefix.as_str(), kept.inputs.len()),
            (prefix.as_str(), 1)
        );
        let forgotten = journal.forget("main", "forget", "main").unwrap();
        assert_eq!(journal.units_left(&forgotten.key_prefix).unwrap(), ["desk"]);
        // Its digest is gone too, though nothing said whose call it was.
        let digest: Vec<u8> = journal
            .db
            .query_row("SELECT digest FROM host_call", [], |row| row.get(0))
            .unwrap();
        assert_eq!(digest, []);
        drop(journal);
        // And the next start does not do it again.
        Journal::open(folder.path(), Options::default()).unwrap();
    }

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
