//! What the core has on its disk: the state that the records of `core/decide` make, in SQLite. A record is there
//! for good when [`Store::write`] has returned, and of a write that failed nothing is there.
//!
//! Room is set aside on the disk in two files, which the store gives up when the disk is full: one that the end of
//! an action may use, and one that only a halt and a stop may use. Until both are back, nothing new is taken.

mod events;
mod memory;
mod reserve;

use std::path::{Path, PathBuf};

use adam_core_decide::{ActionId, InputWhat, Opened, Record};
use adam_link::Message as _;
use rusqlite::{Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior};

pub use events::{Found, Keep};
use reserve::Reserve;

/// The layout of the tables. A store of another is not opened.
const VERSION: i64 = 1;

const FILE: &str = "core.db";

const SCHEMA: &str = "
CREATE TABLE body (halted INTEGER NOT NULL, resumed INTEGER NOT NULL);
INSERT INTO body VALUES (0, 0);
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
    PRIMARY KEY (origin, number)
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
-- What a part has not taken in. `what`: 0 said, with its bytes in `data`, 1 cancel, 2 halted.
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
        // What stops a part gets in as a stop does; what the host says is new.
        Record::Input(input) => match input.what {
            InputWhat::Said(_) => May::Nothing,
            InputWhat::Cancel | InputWhat::Halted => May::All,
        },
        // A forgotten unit makes room, as an end does.
        Record::Settled(_) | Record::Forgotten(_) => May::Ends,
        Record::Stopped(_) | Record::Halted(_) => May::All,
    }
}

/// The store of one body. One core has it at a time.
pub struct Store {
    db: Connection,
    folder: PathBuf,
    for_ends: Reserve,
    for_stops: Reserve,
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
        let path = folder.join(FILE);
        let length = |path: &Path| std::fs::metadata(path).map_or(0, |file| file.len());
        // SQLite would take it for a new store, and the body would not be halted any more.
        if length(&path) == 0 && length(&folder.join(format!("{FILE}-wal"))) > 0 {
            return Err(StoreError::Broken(format!(
                "{FILE} is empty and its log is not"
            )));
        }
        let mut db = Connection::open(path)?;
        // Held for as long as the store is open, so that a second core cannot write it.
        db.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // Every commit waits until it is on the disk, past the drive's own cache on macOS.
        db.pragma_update(None, "synchronous", "FULL")?;
        db.pragma_update(None, "fullfsync", true)?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Exclusive)?;
        match tx.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? {
            0 => {
                tx.execute_batch(SCHEMA)?;
                tx.pragma_update(None, "user_version", VERSION)?;
            }
            VERSION => {}
            other => {
                return Err(StoreError::Broken(format!(
                    "it has the layout {other}, this core reads {VERSION}"
                )));
            }
        }
        let records = read(&tx)?;
        tx.commit()?;
        let store = Self {
            db,
            folder: folder.to_owned(),
            for_ends: Reserve::new(folder.join("reserve"), room.ends),
            for_stops: Reserve::new(folder.join("reserve-stops"), room.stops),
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
        let may = may_use(record);
        match may {
            May::Nothing => self.take_room()?,
            // What is set aside for stops is never an end's: without it an end waits.
            May::Ends => self.for_stops.take()?,
            May::All => {}
        }
        let change = |tx: &Transaction<'_>| apply(tx, record);
        let mut done = self.attempt(&change);
        if may != May::Nothing
            && matches!(done, Err(StoreError::Full))
            && self.for_ends.release()?
        {
            done = self.attempt(&change);
        }
        if may == May::All && matches!(done, Err(StoreError::Full)) && self.for_stops.release()? {
            done = self.attempt(&change);
        }
        done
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
        self.attempt(&|tx| {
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
    fn attempt(&mut self, change: &Change<'_>) -> Result<(), StoreError> {
        match self.commit(change) {
            Err(StoreError::Broken(_)) if reserve::no_room(&self.folder) => Err(StoreError::Full),
            done => done,
        }
    }

    /// The room for stops first: it is the one that must not be missing.
    fn take_room(&self) -> Result<(), StoreError> {
        self.for_stops.take()?;
        Ok(self.for_ends.take()?)
    }

    fn commit(&mut self, change: &Change<'_>) -> Result<(), StoreError> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        change(&tx)?;
        Ok(tx.commit()?)
    }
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
            memory::acted(tx, opened.id)?;
            tx.execute(
                "INSERT OR REPLACE INTO action VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, ?8, ?9)",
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
            tx.execute(
                "DELETE FROM action WHERE origin = ?1 AND number = ?2",
                (id.origin.cast_signed(), id.number.cast_signed()),
            )?;
        }
        Record::Memory(kept) => memory::memory(tx, kept)?,
        Record::Input(input) => memory::input(tx, input)?,
        Record::State(state) => memory::state(tx, state)?,
        Record::Halted(number) => {
            tx.execute(
                "UPDATE body SET halted = max(halted, ?1)",
                [number.cast_signed()],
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

/// The fewest records that make the state, in an order in which `core/decide` takes them: a unit before its
/// actions, and a halt before the single stops.
fn read(tx: &Transaction<'_>) -> Result<Vec<Record>, StoreError> {
    let mut records = Vec::new();
    let (halted, resumed): (i64, i64) =
        tx.query_row("SELECT halted, resumed FROM body", [], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })?;
    if halted != 0 {
        records.push(Record::Halted(halted.cast_unsigned()));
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
        "SELECT origin, number, unit, device, retry, ends_with_device, stop, under_origin, under_number, takes_pieces
        FROM action ORDER BY rowid",
    )?;
    let mut rows = actions.query([])?;
    let mut stopped = Vec::new();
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
        }));
        if row.get(6)? {
            stopped.push(Record::Stopped(id));
        }
    }
    records.extend(stopped);
    memory::read(tx, &mut records)?;
    Ok(records)
}
