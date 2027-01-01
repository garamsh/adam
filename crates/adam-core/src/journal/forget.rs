//! Forgetting the conversation of a brain (ADR 0025): one write after which nothing of it is used, and
//! then the deletion from the disk, which a core that died on the way does when it starts again. What
//! connections keep is deleted by them, and the journal knows which of them have yet to say so.

use std::collections::BTreeSet;
use std::path::Path;

use adam_contract::body::v1alpha1::{Erased, Event, event::Data};
use prost::Message;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::actions::forget_actions;
use super::brains::{new_prefix, start_of};
use super::events::{name_of, sync};
use super::reserve;
use super::{Journal, JournalError, Room, read_number, stored};
use crate::key::{RepeatKey, prefix_of};
use crate::stop::Write;

/// What the layout 3 has beside that of 2. `kept_by`: the units that were sent an action under a key
/// prefix, and whether they have yet to delete what they kept of it. `still_running`: the actions of
/// forgotten conversations that nobody has said to have ended. `forgotten`: each call, with what of its
/// conversation is left on this disk while `wiped` is not set.
pub(super) const TABLES: &str = "
CREATE TABLE kept_by (
    unit TEXT NOT NULL,
    key_prefix TEXT NOT NULL,
    erase INTEGER NOT NULL,
    PRIMARY KEY (unit, key_prefix)
);
CREATE TABLE still_running (key TEXT PRIMARY KEY, unit TEXT NOT NULL);
CREATE TABLE forgotten (
    key TEXT PRIMARY KEY,
    asked TEXT NOT NULL,
    brain TEXT NOT NULL,
    key_prefix TEXT NOT NULL,
    events_up_to INTEGER NOT NULL,
    wiped INTEGER NOT NULL
);
ALTER TABLE host_call ADD COLUMN brain TEXT NOT NULL DEFAULT '';
INSERT OR IGNORE INTO kept_by SELECT unit, substr(key, 1, 13), 0 FROM action WHERE unit <> 'host';
INSERT OR IGNORE INTO kept_by SELECT unit, substr(key, 1, 13), 0 FROM forget WHERE unit <> 'host';
";

/// A conversation that was forgotten, and of which something may be left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forgotten {
    /// The key of the call.
    pub key: String,
    /// The brain.
    pub brain: String,
    /// What all its repeat keys began with.
    pub key_prefix: String,
    /// The last event that can be of it.
    events_up_to: u64,
    /// Nothing of it is on the core's disk.
    pub wiped: bool,
}

/// Whether the key of a `Forget` was used.
#[derive(Debug, PartialEq, Eq)]
pub enum Asked {
    /// No.
    New,
    /// For this same call.
    Before(Forgotten),
    /// For one that named another brain.
    OtherBrain,
}

impl Journal {
    /// What a `Forget` with this key came to before. `asked` is the brain as the call names it.
    pub fn forget_asked(&self, key: &str, asked: &str) -> Result<Asked, JournalError> {
        let before = self
            .db
            .query_row(
                &format!("SELECT {COLUMNS}, asked FROM forgotten WHERE key = ?1"),
                [key],
                |row| Ok((read(row)?, row.get::<_, String>(5)?)),
            )
            .optional()?;
        Ok(match before {
            None => Asked::New,
            Some((forgotten, named)) if named == asked => Asked::Before(forgotten.whole()?),
            Some(_) => Asked::OtherBrain,
        })
    }

    /// Whether anything was ever kept for a brain of this name.
    pub fn knows_brain(&mut self, brain: &str) -> Result<bool, JournalError> {
        let tx = self.db.transaction()?;
        Ok(start_of(&tx, brain)?.is_some())
    }

    /// Takes the conversation of a brain out of use, for good: after this write the brain starts like
    /// one that never ran, but for the numbers of its inputs. What is left on the disk is deleted by
    /// [`Journal::wipe`].
    pub fn forget(
        &mut self,
        brain: &str,
        key: &str,
        asked: &str,
    ) -> Result<Forgotten, JournalError> {
        let events_up_to = self.last_event()?;
        let next = new_prefix()?;
        let forgotten = self.write(Write::Forget, Room::Ordinary, |tx| {
            let mut forgotten = Forgotten {
                key: key.to_owned(),
                brain: brain.to_owned(),
                key_prefix: String::new(),
                events_up_to,
                wiped: true,
            };
            if let Some(start) = start_of(tx, brain)? {
                take_out_of_use(tx, brain, &start.key_prefix, &next)?;
                forgotten.key_prefix = start.key_prefix;
                forgotten.wiped = false;
            }
            tx.execute(
                "INSERT INTO forgotten (key, asked, brain, key_prefix, events_up_to, wiped)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                (
                    key,
                    asked,
                    brain,
                    &forgotten.key_prefix,
                    stored(events_up_to)?,
                    forgotten.wiped,
                ),
            )?;
            Ok(forgotten)
        })?;
        if !forgotten.wiped {
            let is_of_it = |key: &RepeatKey| prefix_of(key.as_str()) == forgotten.key_prefix;
            self.answered.retain(|(_, key, _)| !is_of_it(key));
            self.reached.retain(|key, _| !is_of_it(key));
        }
        Ok(forgotten)
    }

    /// The conversations that are out of use and still on the disk.
    pub fn unwiped(&self) -> Result<Vec<Forgotten>, JournalError> {
        let mut select = self.db.prepare(&format!(
            "SELECT {COLUMNS} FROM forgotten WHERE NOT wiped ORDER BY rowid"
        ))?;
        let rows = select.query_map([], read)?;
        rows.map(|row| row?.whole()).collect()
    }

    /// Deletes all that is left of these conversations from the disk. What a reader of the events has
    /// open holds this up for a moment.
    pub fn wipe(&mut self, conversations: &[Forgotten]) -> Result<(), JournalError> {
        let done = self.wipe_all(conversations);
        match done {
            Err(JournalError::Broken(_)) if reserve::no_room(&self.folder) => {
                Err(JournalError::DiskFull)
            }
            done => done,
        }
    }

    fn wipe_all(&mut self, conversations: &[Forgotten]) -> Result<(), JournalError> {
        let points = &self.points;
        let open = self.log.opened()?;
        let tx = open
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        for conversation in conversations {
            erase_events(&tx, conversation)?;
        }
        let bytes = tx.query_row(
            "SELECT coalesce(sum(length(content)), 0) FROM event",
            [],
            |row| row.get::<_, i64>(0),
        )?;
        points.before(Write::EraseEvents);
        tx.commit()?;
        points.after(Write::EraseEvents);
        open.bytes = read_number(bytes)?;
        points.before(Write::Rewrite);
        rewrite(&open.db, &self.folder.join("events.db"))?;
        rewrite(&self.db, &self.folder.join("journal.db"))?;
        points.after(Write::Rewrite);
        Ok(())
    }

    /// Notes that nothing of these conversations is left on the disk.
    pub fn wiped(&mut self, conversations: &[Forgotten]) -> Result<(), JournalError> {
        self.write(Write::Wiped, Room::Ordinary, |tx| {
            for conversation in conversations {
                tx.execute(
                    "UPDATE forgotten SET wiped = 1 WHERE key = ?1",
                    [&conversation.key],
                )?;
            }
            Ok(())
        })
    }

    /// The units that have yet to delete what they kept of the actions under a key prefix.
    pub fn units_left(&self, key_prefix: &str) -> Result<Vec<String>, JournalError> {
        let mut select = self
            .db
            .prepare("SELECT unit FROM kept_by WHERE erase AND key_prefix = ?1 ORDER BY unit")?;
        let units = select.query_map([key_prefix], |row| row.get(0))?;
        Ok(units.collect::<Result<_, _>>()?)
    }

    /// The key prefixes of which a unit has yet to delete what it kept.
    pub fn to_erase(&self, unit: &str) -> Result<Vec<String>, JournalError> {
        let mut select = self
            .db
            .prepare("SELECT key_prefix FROM kept_by WHERE erase AND unit = ?1 ORDER BY rowid")?;
        let prefixes = select.query_map([unit], |row| row.get(0))?;
        Ok(prefixes.collect::<Result<_, _>>()?)
    }

    /// The connection of a unit says that nothing is left of the actions under a key prefix. Returns
    /// whether that was asked of it.
    pub fn erased(&mut self, unit: &str, key_prefix: &str) -> Result<bool, JournalError> {
        if !self
            .to_erase(unit)?
            .iter()
            .any(|prefix| prefix == key_prefix)
        {
            return Ok(false);
        }
        self.write(Write::ActionsErased, Room::Ends, |tx| {
            tx.execute(
                "DELETE FROM kept_by WHERE erase AND unit = ?1 AND key_prefix = ?2",
                (unit, key_prefix),
            )?;
            tx.execute(
                "DELETE FROM still_running WHERE unit = ?1 AND substr(key, 1, 13) = ?2",
                (unit, key_prefix),
            )?;
            Ok(true)
        })
    }
}

const COLUMNS: &str = "key, brain, key_prefix, events_up_to, wiped";

/// A row as it stands, whose number is not looked at yet.
struct Row {
    key: String,
    brain: String,
    key_prefix: String,
    events_up_to: i64,
    wiped: bool,
}

fn read(row: &rusqlite::Row<'_>) -> rusqlite::Result<Row> {
    Ok(Row {
        key: row.get(0)?,
        brain: row.get(1)?,
        key_prefix: row.get(2)?,
        events_up_to: row.get(3)?,
        wiped: row.get(4)?,
    })
}

impl Row {
    fn whole(self) -> Result<Forgotten, JournalError> {
        Ok(Forgotten {
            key: self.key,
            brain: self.brain,
            key_prefix: self.key_prefix,
            events_up_to: read_number(self.events_up_to)?,
            wiped: self.wiped,
        })
    }
}

fn take_out_of_use(
    tx: &Transaction<'_>,
    brain: &str,
    key_prefix: &str,
    next: &str,
) -> Result<(), JournalError> {
    for table in ["input", "record", "snapshot"] {
        tx.execute(&format!("DELETE FROM {table} WHERE brain = ?1"), [brain])?;
    }
    tx.execute(
        "UPDATE brain SET key_prefix = ?2, next_record = 1, tainted = 0 WHERE name = ?1",
        (brain, next),
    )?;
    forget_actions(tx, key_prefix)?;
    tx.execute(
        "UPDATE kept_by SET erase = 1 WHERE key_prefix = ?1",
        [key_prefix],
    )?;
    // A digest of what was said says whether a text that somebody has is the one. The key still stands
    // for its input. Calls from before the layout 3 name no brain.
    tx.execute(
        "UPDATE host_call SET digest = x'' WHERE brain IN (?1, '')",
        [brain],
    )?;
    Ok(())
}

/// Leaves the number, the source and the time of each event of the conversation, and nothing else.
fn erase_events(tx: &Transaction<'_>, conversation: &Forgotten) -> Result<(), JournalError> {
    let mut emptied = Vec::new();
    {
        let mut select = tx.prepare("SELECT id, content FROM event WHERE id <= ?1")?;
        let mut rows = select.query([stored(conversation.events_up_to)?])?;
        while let Some(row) = rows.next()? {
            let content: Vec<u8> = row.get(1)?;
            let mut event = Event::decode(content.as_slice())?;
            if event
                .data
                .as_ref()
                .is_some_and(|data| is_of(data, &conversation.brain, &conversation.key_prefix))
            {
                let erased = Data::Erased(Erased {});
                name_of(&erased).clone_into(&mut event.r#type);
                event.data = Some(erased);
                emptied.push((row.get::<_, i64>(0)?, event.encode_to_vec()));
            }
        }
    }
    for (id, content) in emptied {
        tx.execute("UPDATE event SET content = ?2 WHERE id = ?1", (id, content))?;
    }
    Ok(())
}

/// Whether an event says something of what was said or done in the conversation of `brain` whose repeat
/// keys begin with `key_prefix`. The use of a model is not: the host counts by it.
fn is_of(data: &Data, brain: &str, key_prefix: &str) -> bool {
    let its_key = |key: &str| prefix_of(key) == key_prefix;
    match data {
        Data::Input(taken) => taken.brain == brain,
        Data::Said(said) => said.brain == brain,
        Data::ActionSent(sent) => sent.brain == brain,
        Data::Brain(state) => state.brain == brain,
        Data::ActionOutput(piece) => its_key(&piece.repeat_key),
        Data::ActionEnded(ended) => its_key(&ended.repeat_key),
        Data::ActionLearned(learned) => learned
            .answer
            .as_ref()
            .is_some_and(|answer| its_key(&answer.repeat_key)),
        Data::ModelUsed(_)
        | Data::Plugin(_)
        | Data::Unit(_)
        | Data::Halt(_)
        | Data::Spec(_)
        | Data::Stream(_)
        | Data::Erased(_)
        | Data::Forgotten(_) => false,
    }
}

/// Writes a database anew, so that neither a page that is free nor its log holds anything of before.
fn rewrite(db: &Connection, path: &Path) -> Result<(), JournalError> {
    // The copy that is made on the way is in memory and not in the machine's folder for such files.
    db.pragma_update(None, "temp_store", "MEMORY")?;
    db.execute_batch("VACUUM")?;
    let held_up: bool = db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if held_up {
        return Err(JournalError::Broken(format!(
            "somebody still reads what was in {}",
            path.display()
        )));
    }
    sync(path)
}

/// The units that have yet to let go of a key, alone or with all others of its conversation.
pub(super) fn letting_go_of(
    db: &Connection,
    key: &RepeatKey,
) -> Result<BTreeSet<String>, JournalError> {
    let mut select = db.prepare(
        "SELECT unit FROM forget WHERE key = ?1
         UNION SELECT unit FROM kept_by WHERE erase AND key_prefix = ?2",
    )?;
    let units = select.query_map((key.as_str(), prefix_of(key.as_str())), |row| row.get(0))?;
    Ok(units.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use adam_contract::body::v1alpha1::{
        ActionEnded, ActionLearned, ActionPiece, ActionSent, BrainState, InputTaken, ModelUsed,
        Said, SpecChanged,
    };
    use adam_contract::plugin::v1alpha1::{HostSaid, LateAnswer};

    use super::*;
    use crate::host::{Events as _, Found};
    use crate::journal::Options;

    fn types(journal: &Journal) -> Vec<(u64, String)> {
        let Found::Kept(events) = journal.kept_events().after(0, 100).unwrap() else {
            panic!("expired");
        };
        events.into_iter().map(|e| (e.id, e.r#type)).collect()
    }

    #[test]
    fn each_event_of_the_conversation_is_emptied_in_its_place_and_no_other() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        let prefix = journal.brain_start("main").unwrap().key_prefix;
        let other = journal.brain_start("other").unwrap().key_prefix;
        let all_of = |brain: &str, prefix: &str| {
            let (brain, repeat_key) = (brain.to_owned(), format!("{prefix}1"));
            [
                Data::Input(InputTaken {
                    brain: brain.clone(),
                    ..InputTaken::default()
                }),
                Data::Said(Said {
                    brain: brain.clone(),
                    ..Said::default()
                }),
                Data::ActionSent(ActionSent {
                    brain: brain.clone(),
                    ..ActionSent::default()
                }),
                Data::ActionOutput(ActionPiece {
                    repeat_key: repeat_key.clone(),
                    ..ActionPiece::default()
                }),
                Data::ActionEnded(ActionEnded {
                    repeat_key: repeat_key.clone(),
                    ..ActionEnded::default()
                }),
                Data::ActionLearned(ActionLearned {
                    answer: Some(LateAnswer {
                        repeat_key,
                        ..LateAnswer::default()
                    }),
                }),
                Data::Brain(BrainState {
                    brain: brain.clone(),
                    ..BrainState::default()
                }),
                Data::ModelUsed(ModelUsed { brain, r#use: None }),
            ]
        };
        for data in all_of("main", &prefix) {
            journal.happened("core", data).unwrap();
        }
        for data in all_of("other", &other) {
            journal.happened("core", data).unwrap();
        }
        let before = types(&journal);

        let forgotten = journal.forget("main", "forget", "").unwrap();
        // What comes before the events are emptied is of the next conversation.
        let next = journal.brain_start("main").unwrap().key_prefix;
        assert_ne!(next, prefix);
        let said = Said {
            brain: "main".to_owned(),
            ..Said::default()
        };
        journal.happened("core", Data::Said(said)).unwrap();
        journal.wipe(&[forgotten]).unwrap();

        let mut expected = before;
        for (_, name) in &mut expected[..7] {
            "erased".clone_into(name);
        }
        expected.push((17, "said".to_owned()));
        assert_eq!(types(&journal), expected);
        // The numbers go on, and the size that is counted is that of what is there.
        let spec = Data::Spec(SpecChanged { revision: 1 });
        assert_eq!(journal.happened("core", spec).unwrap(), 18);
        let open = journal.log.opened().unwrap();
        let bytes: i64 = open
            .db
            .query_row("SELECT sum(length(content)) FROM event", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(open.bytes, u64::try_from(bytes).unwrap());
    }

    #[test]
    fn the_key_of_a_call_stands_for_the_brain_it_named_for_good() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        journal.brain_start("main").unwrap();
        assert_eq!(journal.forget_asked("key", "").unwrap(), Asked::New);
        let forgotten = journal.forget("main", "key", "").unwrap();
        journal.wiped(std::slice::from_ref(&forgotten)).unwrap();
        // Long after the keys of other calls are dropped.
        let week = 7 * 24 * 60 * 60 * 1_000_000_000;
        let said = HostSaid::default();
        journal
            .host_said("main", "say", b"", &said, 2 * week)
            .unwrap();
        let forgotten = Forgotten {
            wiped: true,
            ..forgotten
        };
        assert_eq!(
            journal.forget_asked("key", "").unwrap(),
            Asked::Before(forgotten)
        );
        assert_eq!(
            journal.forget_asked("key", "main").unwrap(),
            Asked::OtherBrain
        );
    }

    #[test]
    fn a_reader_that_holds_the_events_does_not_let_a_wipe_pass_for_done() {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = Journal::open(folder.path(), Options::default()).unwrap();
        journal.brain_start("main").unwrap();
        let said = Data::Said(Said {
            brain: "main".to_owned(),
            ..Said::default()
        });
        journal.happened("core", said).unwrap();
        let forgotten = [journal.forget("main", "key", "").unwrap()];
        let mut reader = Connection::open(folder.path().join("events.db")).unwrap();
        let reading = reader.transaction().unwrap();
        let _: i64 = reading
            .query_row("SELECT count(*) FROM event", [], |row| row.get(0))
            .unwrap();
        let open = journal.log.opened().unwrap();
        open.db
            .busy_timeout(std::time::Duration::from_millis(1))
            .unwrap();
        assert!(journal.wipe(&forgotten).is_err());
        assert_eq!(journal.unwiped().unwrap(), forgotten);
        drop(reading);
        journal.wipe(&forgotten).unwrap();
    }
}
