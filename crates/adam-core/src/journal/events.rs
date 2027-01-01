//! What happened in the body, kept in `events.db` beside the journal for those who read the body
//! along. It is apart from the journal, which one connection holds alone, so that a slow reader
//! never stands in the way of the core.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use adam_contract::body::v1alpha1::{Event, event::Data};
use prost::Message;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use super::{Journal, JournalError, read_number, stored};
use crate::host::{Events, Failed, Found};
use crate::stop::Write;

/// The most events kept, the most bytes of them and the longest one is kept.
const MOST_KEPT: u64 = 10_000;
const MOST_BYTES: u64 = 64 << 20;
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// A read stops after the event that brings it past this many bytes.
const READ_BYTES: usize = 4 << 20;

// The number of an event is never given twice, also when all events before are gone.
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS event (id INTEGER PRIMARY KEY AUTOINCREMENT, \
     at_s INTEGER NOT NULL, content BLOB NOT NULL);";

fn seconds(time: SystemTime) -> i64 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}

/// Returns once every event that was committed in `folder` is on the disk.
pub(super) fn sync(path: &Path) -> Result<(), JournalError> {
    let mut log = path.as_os_str().to_owned();
    log.push("-wal");
    // What is not in the log any more was on the disk before the log let go of it.
    match File::open(log) {
        Ok(log) => Ok(log.sync_data()?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// The events as the core writes them. Without them the body still starts and halts: what cannot
/// be kept is left out, and the next one kept skips a number, so that a reader learns of it.
pub(super) struct Log {
    folder: PathBuf,
    open: Option<Open>,
    /// Some were not kept since the last one that was, or may not have been.
    lost: bool,
}

pub(super) struct Open {
    pub(super) db: Connection,
    count: u64,
    pub(super) bytes: u64,
}

impl Open {
    fn new(folder: &Path) -> Result<Self, JournalError> {
        let db = Connection::open(folder.join("events.db"))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        // A commit does not wait for the disk, since it is on the way of what happens in the body.
        // Who hands an event out waits for it first: [`sync`].
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "fullfsync", true)?;
        db.pragma_update(None, "secure_delete", "FAST")?;
        db.execute_batch(SCHEMA)?;
        let (count, bytes) = db.query_row(
            "SELECT count(*), coalesce(sum(length(content)), 0) FROM event",
            [],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )?;
        Ok(Self {
            db,
            count: read_number(count)?,
            bytes: read_number(bytes)?,
        })
    }
}

impl Log {
    pub(super) fn open(folder: &Path) -> Self {
        let mut log = Self {
            folder: folder.to_owned(),
            open: None,
            lost: !take_whole(folder),
        };
        if let Err(error) = log.opened() {
            crate::log::line(format_args!("no events are kept for now: {error}"));
        }
        log
    }

    pub(super) fn opened(&mut self) -> Result<&mut Open, JournalError> {
        let open = match self.open.take() {
            Some(open) => open,
            None => Open::new(&self.folder)?,
        };
        Ok(self.open.insert(open))
    }

    /// Notes for the next core that every event was kept, when it was so.
    pub(super) fn close(self) {
        if self.lost {
            return;
        }
        // The events first: a loss of power must not leave the note without them.
        let noted = sync(&self.folder.join("events.db")).and_then(|()| {
            File::create(self.folder.join(WHOLE))?;
            Ok(on_disk(&self.folder)?)
        });
        if let Err(error) = noted {
            crate::log::line(format_args!(
                "that no event is missing is not noted: {error}"
            ));
        }
    }
}

/// There from the end of a core that left no event out to the start of the next. A core that is
/// killed leaves none: what it did last may lack its event.
const WHOLE: &str = "events-whole";

/// Takes the note away, and returns whether it was there.
fn take_whole(folder: &Path) -> bool {
    let taken = fs::remove_file(folder.join(WHOLE));
    if let Err(error) = &taken
        && error.kind() == io::ErrorKind::NotFound
    {
        return false;
    }
    if let Err(error) = taken.and_then(|()| on_disk(folder)) {
        crate::log::line(format_args!(
            "a gap in the events may not be told after this core: {error}"
        ));
    }
    true
}

fn on_disk(folder: &Path) -> io::Result<()> {
    File::open(folder)?.sync_all()
}

/// The number of the last event, 0 before the first.
fn newest(db: &Connection) -> Result<u64, JournalError> {
    let kept = db
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'event'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()?;
    kept.map_or(Ok(0), read_number)
}

/// The name of the field of `data` that is set.
pub(super) fn name_of(data: &Data) -> &'static str {
    match data {
        Data::Input(_) => "input",
        Data::Said(_) => "said",
        Data::ActionSent(_) => "action_sent",
        Data::ActionOutput(_) => "action_output",
        Data::ActionEnded(_) => "action_ended",
        Data::ActionLearned(_) => "action_learned",
        Data::Brain(_) => "brain",
        Data::ModelUsed(_) => "model_used",
        Data::Plugin(_) => "plugin",
        Data::Unit(_) => "unit",
        Data::Halt(_) => "halt",
        Data::Spec(_) => "spec",
        Data::Stream(_) => "stream",
        Data::Erased(_) => "erased",
        Data::Forgotten(_) => "forgotten",
    }
}

impl Journal {
    /// Keeps an event of `source` and returns its number. It outlives the core from here on, and a
    /// loss of power once [`Journal::sync_events`] or a read of it has returned. The oldest
    /// ones beyond what is kept go with it. While room set aside is given up none is kept: it is
    /// there for halts, cancels and ends.
    pub fn happened(&mut self, source: &str, data: Data) -> Result<u64, JournalError> {
        let kept = if self.disk_full() {
            Err(JournalError::DiskFull)
        } else {
            self.keep(source, data)
        };
        self.log.lost = kept.is_err();
        kept
    }

    fn keep(&mut self, source: &str, data: Data) -> Result<u64, JournalError> {
        let now = SystemTime::now();
        let event = Event {
            // The number is the row's.
            id: 0,
            source: source.to_owned(),
            r#type: name_of(&data).to_owned(),
            time: Some(now.into()),
            data: Some(data),
        };
        let content = event.encode_to_vec();
        let length = content.len() as u64;
        let lost = self.log.lost;
        let points = &self.points;
        let open = self.log.opened()?;
        let tx = open
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before = newest(&tx)?;
        let number = before + if lost && before > 0 { 2 } else { 1 };
        tx.execute(
            "INSERT INTO event (id, at_s, content) VALUES (?1, ?2, ?3)",
            (stored(number)?, seconds(now), content),
        )?;
        // Only from the oldest on, so that no hole comes of a clock that went back.
        let too_old = seconds(now).saturating_sub_unsigned(KEPT_FOR.as_secs());
        let (mut count, mut bytes) = (open.count + 1, open.bytes + length);
        let mut last_dropped = None;
        {
            let mut select = tx
                .prepare("SELECT id, length(content), at_s FROM event WHERE id < ?1 ORDER BY id")?;
            let mut rows = select.query([stored(number)?])?;
            while let Some(row) = rows.next()? {
                let fresh = row.get::<_, i64>(2)? >= too_old;
                if count <= MOST_KEPT && bytes <= MOST_BYTES && fresh {
                    break;
                }
                last_dropped = Some(row.get::<_, i64>(0)?);
                count -= 1;
                bytes = bytes.saturating_sub(read_number(row.get(1)?)?);
            }
        }
        if let Some(last) = last_dropped {
            tx.execute("DELETE FROM event WHERE id <= ?1", [last])?;
        }
        points.before(Write::Event);
        tx.commit()?;
        points.after(Write::Event);
        (open.count, open.bytes) = (count, bytes);
        Ok(number)
    }

    /// Returns once every event kept so far is on the disk.
    pub fn sync_events(&self) -> Result<(), JournalError> {
        sync(&self.log.folder.join("events.db"))
    }

    /// The number of the last event, 0 before the first.
    pub fn last_event(&self) -> Result<u64, JournalError> {
        self.log
            .open
            .as_ref()
            .map_or(Ok(0), |open| newest(&open.db))
    }

    /// The kept events, to be read without the core's task.
    pub fn kept_events(&self) -> KeptEvents {
        KeptEvents::of(&self.folder)
    }
}

/// Reads the kept events from the disk.
#[derive(Clone, Debug)]
pub struct KeptEvents {
    path: PathBuf,
}

impl KeptEvents {
    /// Those of the journal in `folder`.
    pub fn of(folder: &Path) -> Self {
        Self {
            path: folder.join("events.db"),
        }
    }

    fn read(&self, after: u64, most: usize) -> Result<Found, JournalError> {
        let found = self.look_up(after, most)?;
        // None is handed out before it is on the disk, so that its number is never given to
        // another.
        sync(&self.path)?;
        Ok(found)
    }

    fn look_up(&self, after: u64, most: usize) -> Result<Found, JournalError> {
        let mut db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // One look, so that nothing is dropped between the two questions.
        let tx = db.transaction()?;
        let newest = newest(&tx)?;
        if after > newest {
            return Ok(Found::Expired { after: newest });
        }
        let mut select =
            tx.prepare("SELECT id, content FROM event WHERE id > ?1 ORDER BY id LIMIT ?2")?;
        let most = i64::try_from(most).unwrap_or(i64::MAX);
        let mut rows = select.query((stored(after)?, most))?;
        let mut events: Vec<Event> = Vec::new();
        let mut bytes = 0;
        while bytes < READ_BYTES
            && let Some(row) = rows.next()?
        {
            let number = read_number(row.get(0)?)?;
            // Where one is missing, the reader is told before it goes on. 0 asks for what there is.
            let next = events.last().map_or(after, |event| event.id) + 1;
            if number != next && !(events.is_empty() && after == 0) {
                if events.is_empty() {
                    return Ok(Found::Expired { after: number - 1 });
                }
                break;
            }
            let content = row.get_ref(1)?.as_blob().map_err(broken)?;
            bytes += content.len();
            let mut event = Event::decode(content)?;
            event.id = number;
            events.push(event);
        }
        Ok(Found::Kept(events))
    }
}

fn broken(error: rusqlite::types::FromSqlError) -> JournalError {
    JournalError::Broken(error.to_string())
}

impl Events for KeptEvents {
    fn after(&self, after: u64, most: usize) -> Result<Found, Failed> {
        self.read(after, most)
            .map_err(|error| Failed::Unavailable(error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use adam_contract::body::v1alpha1::{Said, SpecChanged};

    use super::*;
    use crate::journal::Options;

    fn keep(journal: &mut Journal, revision: u64) -> u64 {
        let data = Data::Spec(SpecChanged { revision });
        journal.happened("core", data).unwrap()
    }

    fn ids(found: Result<Found, Failed>) -> Vec<u64> {
        match found.unwrap() {
            Found::Kept(events) => events.into_iter().map(|event| event.id).collect(),
            Found::Expired { after } => panic!("expired, goes on after {after}"),
        }
    }

    fn goes_on_after(found: Result<Found, Failed>) -> u64 {
        match found.unwrap() {
            Found::Kept(events) => panic!("kept: {events:?}"),
            Found::Expired { after } => after,
        }
    }

    #[test]
    fn events_are_read_from_a_cursor_that_goes_on_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let events = journal.kept_events();
        assert_eq!(ids(events.after(0, 10)), Vec::<u64>::new());
        assert_eq!([keep(&mut journal, 1), keep(&mut journal, 2)], [1, 2]);
        journal.close();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        assert_eq!(keep(&mut journal, 3), 3);
        assert_eq!(journal.last_event().unwrap(), 3);

        assert_eq!(ids(events.after(1, 10)), [2, 3]);
        assert_eq!(ids(events.after(0, 2)), [1, 2]);
        assert_eq!(ids(events.after(3, 10)), Vec::<u64>::new());
        assert_eq!(goes_on_after(events.after(4, 10)), 3);
        let Found::Kept(read) = events.after(2, 1).unwrap() else {
            panic!("expired");
        };
        assert_eq!(
            (read[0].r#type.as_str(), read[0].source.as_str()),
            ("spec", "core")
        );
    }

    #[test]
    fn a_cursor_older_than_what_is_kept_is_told_where_it_goes_on() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        keep(&mut journal, 1);
        keep(&mut journal, 2);
        // As if the first two were kept long ago.
        journal
            .log
            .opened()
            .unwrap()
            .db
            .execute("UPDATE event SET at_s = 0", [])
            .unwrap();
        keep(&mut journal, 3);
        let events = journal.kept_events();
        assert_eq!(goes_on_after(events.after(1, 10)), 2);
        assert_eq!(ids(events.after(2, 10)), [3]);
        assert_eq!(ids(events.after(0, 10)), [3]);
    }

    #[test]
    fn a_hole_is_told_and_only_the_oldest_are_dropped() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        keep(&mut journal, 1);
        // As after one that the disk did not take.
        journal.log.lost = true;
        assert_eq!(keep(&mut journal, 2), 3);
        keep(&mut journal, 3);
        let events = journal.kept_events();
        assert_eq!(ids(events.after(0, 10)), [1]);
        assert_eq!(goes_on_after(events.after(1, 10)), 2);
        assert_eq!(ids(events.after(2, 10)), [3, 4]);

        // The one in the middle looks old, as after a clock that went back. It stays.
        journal
            .log
            .opened()
            .unwrap()
            .db
            .execute("UPDATE event SET at_s = 0 WHERE id = 3", [])
            .unwrap();
        keep(&mut journal, 4);
        assert_eq!(ids(events.after(2, 10)), [3, 4, 5]);
    }

    #[test]
    fn one_left_out_is_told_also_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        keep(&mut journal, 1);
        let db = &journal.log.opened().unwrap().db;
        let pages: i64 = db
            .query_row("PRAGMA page_count", [], |row| row.get(0))
            .unwrap();
        db.pragma_update(None, "max_page_count", pages).unwrap();
        let said = Said {
            brain: "x".repeat(1 << 20),
            ..Said::default()
        };
        assert!(journal.happened("core", Data::Said(said)).is_err());
        // No room was given up: only the events had none.
        assert!(!journal.disk_full());
        journal.close();

        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        assert_eq!(keep(&mut journal, 2), 3);
        journal.close();
        // And only that once.
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        assert_eq!(keep(&mut journal, 3), 4);
    }

    #[test]
    fn events_that_may_not_be_on_the_disk_at_the_end_are_told_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        keep(&mut journal, 1);
        // One that leads to itself opens for nobody, so nothing can wait for the disk.
        let log = folder.path().join("events.db-wal");
        fs::remove_file(&log).unwrap();
        std::os::unix::fs::symlink(&log, &log).unwrap();
        journal.close();

        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        assert_eq!(keep(&mut journal, 2), 3);
    }

    #[test]
    fn the_kept_events_stay_within_their_number_and_size() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let large = |journal: &mut Journal| {
            let said = Said {
                brain: "x".repeat(20 << 20),
                ..Said::default()
            };
            journal.happened("core", Data::Said(said)).unwrap()
        };
        for _ in 0..4 {
            large(&mut journal);
        }
        let events = journal.kept_events();
        // Three of them are within the size, and a read holds one.
        assert_eq!(ids(events.after(0, 10)), [2]);

        journal.log.opened().unwrap().count = MOST_KEPT;
        keep(&mut journal, 1);
        assert_eq!(ids(events.after(0, 10)).first(), Some(&3));
        assert_eq!(goes_on_after(events.after(1, 10)), 2);
    }
}
