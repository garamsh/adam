//! What the core has on its disk: the state that the records of `core/decide` make, in SQLite. A record is there
//! for good when [`Store::write`] has returned, and of a write that failed nothing is there.
//!
//! Room is set aside on the disk in two files, which the store gives up when the disk is full: one that the end of
//! an action may use, and one that only a halt and a stop may use. Until both are back, nothing new is taken.

mod events;
mod forget;
mod memory;
mod reserve;
mod stop;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use adam_core_decide::{ActionId, End, Erasure, Event, InputWhat, Opened, Record};
use adam_link::Message as _;
use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior};

pub(crate) use events::repeat_key;
pub use events::{Found, Keep};
pub use forget::{Asked, Forgetting};
use reserve::Reserve;

/// The layout of the tables. A store of another is not opened.
const VERSION: i64 = 2;

const FILE: &str = "core.db";

/// Where v0.1 kept its body, in the same folder.
const OLD_BODY: &str = "core/journal.db";

const SCHEMA: &str = "
-- `halted_by` and `reason` are of the halt numbered `halted`.
CREATE TABLE body (
    halted INTEGER NOT NULL,
    resumed INTEGER NOT NULL,
    halted_by TEXT NOT NULL DEFAULT '',
    reason TEXT NOT NULL DEFAULT ''
);
INSERT INTO body (halted, resumed) VALUES (0, 0);
-- No row until the body is configured.
CREATE TABLE spec (
    one INTEGER PRIMARY KEY CHECK (one = 0),
    revision INTEGER NOT NULL,
    bytes BLOB NOT NULL,
    -- How long events are kept, as the spec says it.
    max_bytes INTEGER NOT NULL,
    max_age_ms INTEGER NOT NULL
);
-- What happened, written with what made it happen. A number is never given twice.
CREATE TABLE event (id INTEGER PRIMARY KEY AUTOINCREMENT, ns INTEGER NOT NULL, data BLOB NOT NULL);
-- The bytes of all that are kept.
CREATE TABLE kept (bytes INTEGER NOT NULL);
INSERT INTO kept VALUES (0);
CREATE TABLE unit (name TEXT PRIMARY KEY, mark INTEGER NOT NULL);
CREATE TABLE device (
    unit TEXT NOT NULL,
    place INTEGER NOT NULL,
    name TEXT NOT NULL,
    kind BLOB NOT NULL,
    PRIMARY KEY (unit, place)
);
-- Read in the order of the rowid, which is the order in which the actions were opened.
CREATE TABLE action (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    unit TEXT NOT NULL,
    device TEXT NOT NULL,
    retry INTEGER NOT NULL,
    ends_with_device INTEGER NOT NULL,
    stop INTEGER NOT NULL,
    -- The action that it serves. NULL: none.
    under_origin INTEGER,
    under_number INTEGER,
    takes_pieces INTEGER NOT NULL,
    sender TEXT NOT NULL,
    -- The thing keeps something of it for its sender.
    keeps INTEGER NOT NULL,
    -- Its sender was told that nobody can tell, and whether the state of the sender holds that.
    unknown INTEGER NOT NULL,
    settled INTEGER NOT NULL,
    -- SHA-256 of what it asks for.
    digest BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
-- How an action of a part that remembers ended, until the state of the part holds it. `what`: the
-- adam.link Report that says it.
CREATE TABLE ending (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    retry INTEGER NOT NULL,
    unit TEXT NOT NULL,
    keeps INTEGER NOT NULL,
    what BLOB NOT NULL,
    -- SHA-256 of what the action asked for.
    digest BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
-- What a part says to the owner in an action that has not ended. `say`: the action's arguments.
CREATE TABLE speech (
    origin INTEGER NOT NULL,
    number INTEGER NOT NULL,
    brain TEXT NOT NULL,
    say BLOB NOT NULL,
    PRIMARY KEY (origin, number)
);
-- The units that may keep something of actions of a part.
CREATE TABLE memory_unit (part TEXT NOT NULL, unit TEXT NOT NULL, PRIMARY KEY (part, unit));
-- Each call that forgot, with what of its conversation is left on this disk while `wiped` is not set:
-- events up to `events_up_to`, and the keys of inputs up to `last_input`. `asked`: the brain as it was named.
CREATE TABLE forgotten (
    key TEXT PRIMARY KEY,
    asked TEXT NOT NULL,
    brain TEXT NOT NULL,
    origin INTEGER NOT NULL,
    last_input INTEGER NOT NULL,
    events_up_to INTEGER NOT NULL,
    wiped INTEGER NOT NULL
);
-- What is still to be erased of memories that are forgotten.
CREATE TABLE erasure (
    origin INTEGER NOT NULL,
    unit TEXT NOT NULL,
    part TEXT NOT NULL,
    PRIMARY KEY (origin, unit)
);
-- What is kept of a part that remembers.
CREATE TABLE memory (
    part TEXT PRIMARY KEY,
    origin INTEGER NOT NULL,
    last_input INTEGER NOT NULL,
    last_record INTEGER NOT NULL,
    -- The highest number of an action that it has sent: none is started again under it or a lower one.
    last_action INTEGER NOT NULL
);
-- The keys of the last inputs of a part, each with the digest of what was said under it.
CREATE TABLE key (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,
    digest BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
-- What a part has not taken in. `what`: 0 said, with its bytes in `data`, 1 cancel, 2 halted, 3 a late
-- end, with its adam.link Report in `data`.
CREATE TABLE input (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    key TEXT NOT NULL,
    ns INTEGER NOT NULL,
    source TEXT NOT NULL,
    trusted INTEGER NOT NULL,
    what INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
-- The snapshot of a part and the records after it.
CREATE TABLE state (
    part TEXT NOT NULL,
    number INTEGER NOT NULL,
    snapshot INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY (part, number)
);
";

/// Why the store did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// No room. The same call works when there is room again.
    #[error("the disk is full")]
    Full,
    /// The store cannot be read or written, or what is in it makes no sense. The body stops; it is not repaired
    /// by guessing.
    #[error("the store is broken: {0}")]
    Broken(String),
    /// The folder holds the body of a version before 0.2, which this core does not read. Nothing of it is touched.
    #[error(
        "{} holds the body of an earlier version of adam ({}), which this one does not read: give it another folder, or \
         move what is in this one away",
        .0.display(), OLD_BODY
    )]
    OldBody(PathBuf),
    /// The store in the folder is of another layout, so of another version of adam. Nothing of it is touched.
    #[error(
        "the store in {} has the layout {found}, and this core reads the layout {VERSION} only: another version of \
         adam made it. Nothing of it was touched. Give the core a new folder, or move what is in this one away",
        .folder.display()
    )]
    OtherLayout { folder: PathBuf, found: i64 },
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DiskFull) => Self::Full,
            _ => Self::Broken(error.to_string()),
        }
    }
}

impl From<std::io::Error> for StoreError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => Self::Full,
            _ => Self::Broken(error.to_string()),
        }
    }
}

/// How much room is set aside.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    /// Bytes for ends.
    pub ends: u64,
    /// Bytes for halts and stops alone.
    pub stops: u64,
}

impl Default for Room {
    fn default() -> Self {
        Self {
            ends: 4 << 20,
            stops: 1 << 20,
        }
    }
}

/// What a write may use of the room set aside.
#[derive(Clone, Copy, PartialEq, Eq)]
enum May {
    /// None: it is refused while any is given up.
    Nothing,
    Ends,
    All,
}

fn may_use(record: &Record) -> May {
    match record {
        Record::Unit { .. }
        | Record::Opened(_)
        | Record::Resumed(_)
        | Record::Memory(_)
        | Record::State(_) => May::Nothing,
        // What stops a part gets in as a stop does; what the host says is new; a late end is an end.
        Record::Input(input) => match input.what {
            InputWhat::Said(_) => May::Nothing,
            InputWhat::Cancel | InputWhat::Halted => May::All,
            InputWhat::Late(_) => May::Ends,
        },
        // What is forgotten and erased makes room, as an end does.
        Record::Settled(_)
        | Record::Forgotten(_)
        | Record::Unknown { .. }
        | Record::Ended(_)
        | Record::Forget { .. }
        | Record::Erase(_)
        | Record::Erased { .. } => May::Ends,
        Record::Stopped(_) | Record::Halted { .. } => May::All,
    }
}

/// The store of one body. One core has it at a time.
pub struct Store {
    db: Connection,
    folder: PathBuf,
    for_ends: Reserve,
    for_stops: Reserve,
    /// The number that was left to no event, while events wait to be written.
    owed: Option<i64>,
    /// Some of those were let go of.
    lost: bool,
    /// The calls that forget and are not on the disk yet, by the origin of what they forget.
    expected: BTreeMap<u64, Forgetting>,
    /// The last event that was read in deleting what a conversation left, by the key of the call.
    emptied: BTreeMap<String, i64>,
}

impl Store {
    /// Opens the store in the body's `folder`, and makes it when there is none. With it come the records that
    /// `Core::new` begins from.
    ///
    /// # Errors
    ///
    /// When another core has the store, or it cannot be read.
    pub fn open(folder: &Path, room: Room) -> Result<(Self, Vec<Record>), StoreError> {
        std::fs::create_dir_all(folder)?;
        stop::watch(&folder.join("stop").join("core"));
        let path = folder.join(FILE);
        let length = |path: &Path| std::fs::metadata(path).map_or(0, |file| file.len());
        // A new store beside an old body would look like that body with nothing in it.
        if !path.exists() && folder.join(OLD_BODY).exists() {
            return Err(StoreError::OldBody(folder.to_owned()));
        }
        // SQLite would take it for a new store, and the body would not be halted any more.
        if length(&path) == 0 && length(&folder.join(format!("{FILE}-wal"))) > 0 {
            return Err(StoreError::Broken(format!(
                "{FILE} is empty and its log is not"
            )));
        }
        let mut db = Connection::open(path)?;
        // A store that is refused below is left as it is, its log too.
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        // Held for as long as the store is open, so that a second core cannot write it.
        db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        let found: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if found != 0 && found != VERSION {
            let folder = folder.to_owned();
            return Err(StoreError::OtherLayout { folder, found });
        }
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // What is deleted is written over, so that a conversation that is forgotten is not left in a free page.
        db.pragma_update(None, "secure_delete", true)?;
        // Every commit waits until it is on the disk, past the drive's own cache on macOS.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "fullfsync", true)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        // Read again: another core may have made the store in the meantime.
        if tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? == 0 {
            tx.execute_batch(SCHEMA)?;
            tx.pragma_update(None, "user_version", VERSION)?;
        }
        // What was said in an action that is not open any more will not be heard to its end.
        tx.execute(
            "DELETE FROM speech WHERE NOT EXISTS (SELECT 1 FROM action WHERE action.origin = speech.origin
            AND action.number = speech.number)",
            [],
        )?;
        let records = read(&tx)?;
        stop::at("open.before");
        tx.commit()?;
        stop::at("open.after");
        let store = Self {
            db,
            folder: folder.to_owned(),
            for_ends: Reserve::new(folder.join("reserve"), room.ends),
            for_stops: Reserve::new(folder.join("reserve-stops"), room.stops),
            owed: None,
            lost: false,
            expected: BTreeMap::new(),
            emptied: BTreeMap::new(),
        };
        // A full disk does not keep the core from starting: it still has to halt and take ends.
        match store.take_room() {
            Ok(()) | Err(StoreError::Full) => Ok((store, records)),
            Err(error) => Err(error),
        }
    }

    /// Writes one record.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room for it. Nothing of it is there then.
    pub fn write(&mut self, record: &Record) -> Result<(), StoreError> {
        self.write_with(record, &[]).map(|_| ())
    }

    /// As [`Store::write`], with the events of what happened to actions in the same write where the disk has
    /// room for both. `false` says that the record is written and the events are not: the room that is set
    /// aside is a record's alone.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room for the record, or when it is the record of an action that says
    /// something to the owner and there is no room for what it says: such an action does not go out without it.
    /// The same for letting go of one whose end says it. Neither is there then.
    pub fn write_with(&mut self, record: &Record, happened: &[Event]) -> Result<bool, StoreError> {
        let may = may_use(record);
        match may {
            May::Nothing => self.take_room()?,
            // What is set aside for stops is never an end's: without it an end waits.
            May::Ends => self.for_stops.take()?,
            May::All => {}
        }
        let expected = self.expected.clone();
        let change = |tx: &Transaction<'_>| {
            apply(tx, record)?;
            forget::taken_out(tx, &expected, record)
        };
        if !happened.is_empty() {
            let all = |tx: &Transaction<'_>| {
                events::happened(tx, happened)?;
                change(tx)
            };
            let both = self.attempt(stop::RECORD_AND_EVENTS, Events::Written, &all);
            if !matches!(both, Err(StoreError::Full)) {
                return both.map(|()| true);
            }
            if let Record::Opened(opened) = record {
                for event in happened {
                    if events::says(&self.db, event, opened.id)? {
                        return both.map(|()| true);
                    }
                }
            }
            // Letting go of it is the last that holds what it was saying, until its end is written.
            if let Record::Settled(id) = record
                && happened
                    .iter()
                    .any(|event| matches!(event, Event::Ended { id: of, .. } if of == id))
                && events::is_being_said(&self.db, *id)?
            {
                return both.map(|()| true);
            }
        }
        // The events stay with who writes. Should they be lost with it, a reader sees that it does not have all.
        let events = if happened.is_empty() {
            Events::AsBefore
        } else {
            Events::Waiting
        };
        let mut done = self.attempt(stop::RECORD, events, &change);
        if may != May::Nothing
            && matches!(done, Err(StoreError::Full))
            && self.for_ends.release()?
        {
            done = self.attempt(stop::RECORD, events, &change);
        }
        if may == May::All && matches!(done, Err(StoreError::Full)) && self.for_stops.release()? {
            done = self.attempt(stop::RECORD, events, &change);
        }
        done.map(|()| happened.is_empty())
    }

    /// Writes the events of what happened to actions that no record goes with.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room for them.
    pub fn happened(&mut self, happened: &[Event]) -> Result<(), StoreError> {
        self.take_room()?;
        self.attempt(stop::EVENTS, Events::Written, &|tx| {
            events::happened(tx, happened)
        })
    }

    /// Events that were to be written are let go of: a reader is to see that it does not have all.
    pub fn lose(&mut self) {
        self.lost = true;
    }

    /// Whether room that is set aside is given up, for want of room: nothing new is taken then.
    pub fn is_full(&self) -> bool {
        !(self.for_stops.held() && self.for_ends.held())
    }

    /// Takes again the room that was given up, where there is room for it now.
    ///
    /// # Errors
    ///
    /// When the disk fails in another way than being full.
    pub fn reclaim(&self) -> Result<(), StoreError> {
        match self.take_room() {
            Err(StoreError::Full) => Ok(()),
            done => done,
        }
    }

    /// The spec in force, as it was given, and its revision.
    ///
    /// # Errors
    ///
    /// When the store cannot be read.
    pub fn spec(&self) -> Result<Option<(u64, Vec<u8>)>, StoreError> {
        let found = self
            .db
            .query_row("SELECT revision, bytes FROM spec", [], |row| {
                Ok((row.get::<_, i64>(0)?.cast_unsigned(), row.get(1)?))
            })
            .optional()?;
        Ok(found)
    }

    /// At most `most` of the events after `after`, in their order. 0: from the oldest one kept.
    ///
    /// # Errors
    ///
    /// When the store cannot be read.
    pub fn events(&self, after: u64, most: u32) -> Result<Found, StoreError> {
        events::after(&self.db, after, most)
    }

    /// The number of the newest event. 0: there was none.
    ///
    /// # Errors
    ///
    /// When the store cannot be read.
    pub fn last_event(&self) -> Result<u64, StoreError> {
        events::last(&self.db)
    }

    /// Puts a spec in the place of the one in force.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room for it. The one before stays then.
    pub fn set_spec(&mut self, revision: u64, bytes: &[u8], keep: Keep) -> Result<(), StoreError> {
        self.take_room()?;
        self.attempt(stop::SPEC, Events::AsBefore, &|tx| {
            tx.execute(
                "INSERT OR REPLACE INTO spec VALUES (0, ?1, ?2, ?3, ?4)",
                (
                    revision.cast_signed(),
                    bytes,
                    keep.max_bytes.cast_signed(),
                    keep.max_age_ms.cast_signed(),
                ),
            )?;
            events::spec(tx, revision)
        })
    }

    /// One try at writing. SQLite calls a full quota a failed read or write, so the disk is asked before it is
    /// settled what room may be given up.
    fn attempt(
        &mut self,
        at: stop::Write,
        events: Events,
        change: &Change<'_>,
    ) -> Result<(), StoreError> {
        match self.commit(at, events, change) {
            Err(StoreError::Broken(_)) if reserve::no_room(&self.folder) => Err(StoreError::Full),
            done => done,
        }
    }

    /// The room for stops first: it is the one that must not be missing.
    fn take_room(&self) -> Result<(), StoreError> {
        self.for_stops.take()?;
        Ok(self.for_ends.take()?)
    }

    fn commit(
        &mut self,
        at: stop::Write,
        events: Events,
        change: &Change<'_>,
    ) -> Result<(), StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if events == Events::Written {
            settle(&tx, self.owed, self.lost)?;
        }
        change(&tx)?;
        let owed = match (events, self.owed) {
            (Events::Written, _) | (Events::AsBefore, None) => None,
            (Events::Waiting, owed) | (Events::AsBefore, owed) => {
                Some(events::leave_last(&tx, owed)?)
            }
        };
        stop::at(at.before);
        tx.commit()?;
        stop::at(at.after);
        self.owed = owed;
        if events == Events::Written {
            self.lost = false;
        }
        Ok(())
    }
}

/// What one write does with the events of what happened to actions.
#[derive(Clone, Copy, PartialEq)]
enum Events {
    /// It writes all that wait.
    Written,
    /// Its own wait, from now on if none did.
    Waiting,
    /// It has none of its own.
    AsBefore,
}

/// What is done with a gap left for events, in the write that brings them.
fn settle(tx: &Transaction<'_>, owed: Option<i64>, lost: bool) -> Result<(), StoreError> {
    if lost {
        events::leave_gap(tx)?;
    } else if let Some(gap) = owed {
        events::give_back(tx, gap)?;
    }
    Ok(())
}

/// What one write does to the tables.
type Change<'a> = dyn Fn(&Transaction<'_>) -> Result<(), StoreError> + 'a;

/// Changes the state as the record says. A record that the core gives again after a full disk can be older than
/// one that is written, so no number goes back.
fn apply(tx: &Transaction<'_>, record: &Record) -> Result<(), StoreError> {
    // Before the tables change: an event says what is new.
    events::record(tx, record)?;
    match record {
        Record::Unit {
            unit,
            mark,
            devices,
        } => {
            tx.execute(
                "INSERT OR REPLACE INTO unit VALUES (?1, ?2)",
                (unit, mark.cast_signed()),
            )?;
            tx.execute("DELETE FROM device WHERE unit = ?1", [unit])?;
            for (place, (name, kind)) in (0_i64..).zip(devices) {
                tx.execute(
                    "INSERT INTO device VALUES (?1, ?2, ?3, ?4)",
                    (unit, place, name, kind.encode_to_vec()),
                )?;
            }
        }
        Record::Forgotten(unit) => {
            tx.execute("DELETE FROM device WHERE unit = ?1", [unit])?;
            tx.execute("DELETE FROM unit WHERE name = ?1", [unit])?;
        }
        Record::Opened(opened) => {
            memory::acted(tx, opened.id, &opened.unit)?;
            // It is sent again after an end that said that it never started.
            forget_action(tx, "ending", opened.id)?;
            tx.execute(
                "INSERT OR REPLACE INTO action VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?9, ?10, ?11, 0, 0, ?12)",
                (
                    opened.id.origin.cast_signed(),
                    opened.id.number.cast_signed(),
                    &opened.unit,
                    &opened.device,
                    opened.retry,
                    opened.ends_with_device,
                    opened.under.map(|under| under.origin.cast_signed()),
                    opened.under.map(|under| under.number.cast_signed()),
                    opened.takes_pieces,
                    &opened.by,
                    opened.keeps,
                    opened.digest,
                ),
            )?;
        }
        Record::Stopped(id) => {
            tx.execute(
                "UPDATE action SET stop = 1 WHERE origin = ?1 AND number = ?2",
                (id.origin.cast_signed(), id.number.cast_signed()),
            )?;
        }
        Record::Settled(id) => {
            // The core lets go of it, so what it was saying is not heard to its end.
            forget_action(tx, "speech", *id)?;
            forget_action(tx, "action", *id)?;
            forget_action(tx, "ending", *id)?;
        }
        Record::Unknown { id, is_settled } => {
            tx.execute(
                "UPDATE action SET unknown = 1, settled = max(settled, ?3)
                WHERE origin = ?1 AND number = ?2",
                (id.origin.cast_signed(), id.number.cast_signed(), is_settled),
            )?;
        }
        Record::Ended(end) => ended(tx, end)?,
        Record::Forget { memory, erasure } => {
            memory::forget(tx, memory, erasure.origin)?;
            forget_speech(tx, erasure.origin)?;
            // A crash before the stops are written does not leave them running.
            tx.execute(
                "UPDATE action SET stop = 1 WHERE origin = ?1",
                [erasure.origin.cast_signed()],
            )?;
            erase(tx, erasure)?;
        }
        // A forgetting that the disk refused comes as this one once a newer memory is written.
        Record::Erase(erasure) => {
            forget_speech(tx, erasure.origin)?;
            tx.execute(
                "DELETE FROM ending WHERE origin = ?1",
                [erasure.origin.cast_signed()],
            )?;
            erase(tx, erasure)?;
        }
        Record::Erased { unit, origin } => {
            tx.execute(
                "DELETE FROM erasure WHERE origin = ?1 AND unit = ?2",
                (origin.cast_signed(), unit),
            )?;
        }
        Record::Memory(kept) => memory::memory(tx, kept)?,
        Record::Input(input) => memory::input(tx, input)?,
        Record::State(state) => memory::state(tx, state)?,
        Record::Halted { number, by, reason } => {
            // One that the disk did not take at first can come behind a later one.
            tx.execute(
                "UPDATE body SET halted = ?1, halted_by = ?2, reason = ?3 WHERE halted < ?1",
                (number.cast_signed(), by, reason),
            )?;
            tx.execute("UPDATE action SET stop = 1", [])?;
        }
        Record::Resumed(number) => {
            tx.execute(
                "UPDATE body SET resumed = max(resumed, ?1)",
                [number.cast_signed()],
            )?;
        }
    }
    Ok(())
}

/// Nothing that a forgotten memory was saying is kept.
fn forget_speech(tx: &Transaction<'_>, origin: u64) -> Result<(), StoreError> {
    tx.execute(
        "DELETE FROM speech WHERE origin = ?1",
        [origin.cast_signed()],
    )?;
    Ok(())
}

fn forget_action(tx: &Transaction<'_>, table: &str, id: ActionId) -> Result<(), StoreError> {
    tx.execute(
        &format!("DELETE FROM {table} WHERE origin = ?1 AND number = ?2"),
        (id.origin.cast_signed(), id.number.cast_signed()),
    )?;
    Ok(())
}

/// The end takes the place of the action.
fn ended(tx: &Transaction<'_>, end: &End) -> Result<(), StoreError> {
    forget_action(tx, "action", end.id)?;
    let report = adam_link::Report {
        what: Some(end.what.clone()),
        ..adam_link::Report::default()
    };
    tx.execute(
        "INSERT OR REPLACE INTO ending VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            end.id.origin.cast_signed(),
            end.id.number.cast_signed(),
            end.retry,
            &end.unit,
            end.keeps,
            report.encode_to_vec(),
            end.digest,
        ),
    )?;
    Ok(())
}

fn erase(tx: &Transaction<'_>, erasure: &Erasure) -> Result<(), StoreError> {
    for unit in &erasure.units {
        tx.execute(
            "INSERT OR IGNORE INTO erasure VALUES (?1, ?2, ?3)",
            (erasure.origin.cast_signed(), unit, &erasure.part),
        )?;
    }
    Ok(())
}

/// The fewest records that make the state, in an order in which `core/decide` takes them: a unit before its
/// actions, and a halt before the single stops.
fn read(tx: &Transaction<'_>) -> Result<Vec<Record>, StoreError> {
    let mut records = Vec::new();
    let (halted, resumed, by, reason): (i64, i64, String, String) = tx.query_row(
        "SELECT halted, resumed, halted_by, reason FROM body",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    if halted != 0 {
        records.push(Record::Halted {
            number: halted.cast_unsigned(),
            by,
            reason,
        });
        records.push(Record::Resumed(resumed.cast_unsigned()));
    }

    let mut units = tx.prepare("SELECT name, mark FROM unit ORDER BY name")?;
    let mut devices = tx.prepare("SELECT name, kind FROM device WHERE unit = ?1 ORDER BY place")?;
    let mut rows = units.query([])?;
    while let Some(row) = rows.next()? {
        let unit: String = row.get(0)?;
        let mark: i64 = row.get(1)?;
        let mut of_unit = Vec::new();
        let mut rows = devices.query([&unit])?;
        while let Some(row) = rows.next()? {
            let kind: Vec<u8> = row.get(1)?;
            let kind = adam_link::Kind::decode(kind.as_slice())
                .map_err(|error| StoreError::Broken(error.to_string()))?;
            of_unit.push((row.get(0)?, kind));
        }
        records.push(Record::Unit {
            unit,
            mark: mark.cast_unsigned(),
            devices: of_unit,
        });
    }

    let mut actions = tx.prepare(
        "SELECT origin, number, unit, device, retry, ends_with_device, stop, under_origin, under_number, takes_pieces,
        sender, keeps, unknown, settled, digest
        FROM action ORDER BY rowid",
    )?;
    let mut rows = actions.query([])?;
    let mut stopped = Vec::new();
    let mut unknown = Vec::new();
    while let Some(row) = rows.next()? {
        let id = ActionId {
            origin: row.get::<_, i64>(0)?.cast_unsigned(),
            number: row.get::<_, i64>(1)?.cast_unsigned(),
        };
        records.push(Record::Opened(Opened {
            id,
            unit: row.get(2)?,
            device: row.get(3)?,
            retry: row.get(4)?,
            ends_with_device: row.get(5)?,
            under: row
                .get::<_, Option<i64>>(7)?
                .zip(row.get::<_, Option<i64>>(8)?)
                .map(|(origin, number)| ActionId {
                    origin: origin.cast_unsigned(),
                    number: number.cast_unsigned(),
                }),
            takes_pieces: row.get(9)?,
            by: row.get(10)?,
            keeps: row.get(11)?,
            digest: row.get(14)?,
        }));
        if row.get(12)? {
            let is_settled = row.get(13)?;
            unknown.push(Record::Unknown { id, is_settled });
        }
        if row.get(6)? {
            stopped.push(Record::Stopped(id));
        }
    }
    records.extend(stopped);
    records.extend(unknown);
    memory::read(tx, &mut records)?;
    // After the memories that they are of.
    endings(tx, &mut records)?;
    erasures(tx, &mut records)?;
    Ok(records)
}

fn endings(tx: &Transaction<'_>, records: &mut Vec<Record>) -> Result<(), StoreError> {
    let mut all = tx.prepare(
        "SELECT origin, number, retry, unit, keeps, what, digest FROM ending ORDER BY origin, number",
    )?;
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        let what: Vec<u8> = row.get(5)?;
        let what = adam_link::Report::decode(what.as_slice())
            .map_err(|error| StoreError::Broken(error.to_string()))?
            .what
            .ok_or_else(|| StoreError::Broken("an end that says nothing".to_owned()))?;
        records.push(Record::Ended(End {
            id: ActionId {
                origin: row.get::<_, i64>(0)?.cast_unsigned(),
                number: row.get::<_, i64>(1)?.cast_unsigned(),
            },
            retry: row.get(2)?,
            unit: row.get(3)?,
            keeps: row.get(4)?,
            digest: row.get(6)?,
            what,
        }));
    }
    Ok(())
}

fn erasures(tx: &Transaction<'_>, records: &mut Vec<Record>) -> Result<(), StoreError> {
    let mut all = tx.prepare("SELECT origin, unit, part FROM erasure ORDER BY origin, unit")?;
    let mut rows = all.query([])?;
    let mut found: Vec<Erasure> = Vec::new();
    while let Some(row) = rows.next()? {
        let origin = row.get::<_, i64>(0)?.cast_unsigned();
        let unit: String = row.get(1)?;
        match found.last_mut().filter(|last| last.origin == origin) {
            Some(last) => last.units.push(unit),
            None => found.push(Erasure {
                part: row.get(2)?,
                origin,
                units: vec![unit],
            }),
        }
    }
    records.extend(found.into_iter().map(Record::Erase));
    Ok(())
}
