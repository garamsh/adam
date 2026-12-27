//! What happened in the body, kept in `events.db` beside the journal for those who read the body
//! along. It is apart from the journal, which one connection holds alone, so that a slow reader
//! never stands in the way of the core.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use adam_contract::body::v1alpha1::{Event, event::Data};
use prost::Message;
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

use super::{Journal, JournalError, read_number, stored};
use crate::host::{Events, Failed, Found};
use crate::stop::Write;

/// The most events kept.
const MOST_KEPT: u64 = 10_000;
/// The longest an event is kept.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);

// The number of an event is never given twice, also when all events before are gone.
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS event (id INTEGER PRIMARY KEY AUTOINCREMENT, \
     at_s INTEGER NOT NULL, content BLOB NOT NULL);";

fn seconds(time: SystemTime) -> i64 {
    let since = time.duration_since(SystemTime::UNIX_EPOCH);
    since.map_or(0, |since| {
        i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
    })
}

pub(super) fn open(folder: &Path) -> Result<Connection, JournalError> {
    let db = Connection::open(folder.join("events.db"))?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "FULL")?;
    db.pragma_update(None, "fullfsync", true)?;
    db.execute_batch(SCHEMA)?;
    Ok(db)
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
fn name_of(data: &Data) -> &'static str {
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
    }
}

impl Journal {
    /// Keeps an event of `source`, on the disk when this returns, and returns its number. The oldest
    /// ones beyond what is kept go with it.
    pub fn happened(&mut self, source: &str, data: Data) -> Result<u64, JournalError> {
        let now = SystemTime::now();
        let event = Event {
            // The number is the row's.
            id: 0,
            source: source.to_owned(),
            r#type: name_of(&data).to_owned(),
            time: Some(now.into()),
            data: Some(data),
        };
        let tx = self
            .events
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT INTO event (at_s, content) VALUES (?1, ?2)",
            (seconds(now), event.encode_to_vec()),
        )?;
        let number = read_number(tx.last_insert_rowid())?;
        let too_old = seconds(now).saturating_sub_unsigned(KEPT_FOR.as_secs());
        tx.execute(
            "DELETE FROM event WHERE id <= ?1 OR at_s < ?2",
            (stored(number.saturating_sub(MOST_KEPT))?, too_old),
        )?;
        self.points.before(Write::Event);
        tx.commit()?;
        self.points.after(Write::Event);
        Ok(number)
    }

    /// The number of the last event, 0 before the first.
    pub fn last_event(&self) -> Result<u64, JournalError> {
        newest(&self.events)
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
        let mut db = Connection::open_with_flags(&self.path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        // One look, so that nothing is dropped between the two questions.
        let tx = db.transaction()?;
        let newest = newest(&tx)?;
        if after > newest {
            return Ok(Found::Expired { after: newest });
        }
        let oldest = tx.query_row("SELECT min(id) FROM event", [], |row| {
            row.get::<_, Option<i64>>(0)
        })?;
        let oldest = oldest.map_or(Ok(newest + 1), read_number)?;
        // 0 asks for what there is.
        if after != 0 && after + 1 < oldest {
            return Ok(Found::Expired { after: oldest - 1 });
        }
        let mut select =
            tx.prepare("SELECT id, content FROM event WHERE id > ?1 ORDER BY id LIMIT ?2")?;
        let most = i64::try_from(most).unwrap_or(i64::MAX);
        let mut rows = select.query((stored(after)?, most))?;
        let mut events = Vec::new();
        while let Some(row) = rows.next()? {
            let mut event = Event::decode(row.get_ref(1)?.as_blob().map_err(broken)?)?;
            event.id = read_number(row.get(0)?)?;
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
    use adam_contract::body::v1alpha1::SpecChanged;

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
        drop(journal);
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
            .events
            .execute("UPDATE event SET at_s = 0", [])
            .unwrap();
        keep(&mut journal, 3);
        let events = journal.kept_events();
        assert_eq!(goes_on_after(events.after(1, 10)), 2);
        assert_eq!(ids(events.after(2, 10)), [3]);
        assert_eq!(ids(events.after(0, 10)), [3]);
    }
}
