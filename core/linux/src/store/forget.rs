//! Forgetting the conversation of a brain on the disk (ADR 0025). The write that takes it out of use notes the
//! call in the same transaction; [`Store::wipe`] then deletes what is left of it from the disk, which a core that
//! died on the way does when it starts again.

use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{Erased, Event, Forgotten};
use adam_core_decide::{FORGOTTEN, Record};
use adam_link::Message as _;
use rusqlite::{OptionalExtension, Transaction};

use super::{Store, StoreError, events};

/// A call that forgets, and the conversation that it takes out of use.
#[derive(Clone, Debug)]
pub struct Forgetting {
    /// The caller's name for the call, for good.
    pub key: String,
    /// The brain as the call names it.
    pub asked: String,
    /// The brain that is meant.
    pub brain: String,
    /// `Key.origin` of its actions. 0: the core kept nothing of the brain.
    pub origin: u64,
    /// The number of its last input.
    pub last_input: u64,
}

/// What a call with this key came to before.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Asked {
    /// There was none that is on the disk.
    New,
    /// The same call took this conversation out of use.
    Before {
        /// Of its actions.
        origin: u64,
        /// Nothing of it is on the disk.
        is_wiped: bool,
    },
    /// The key stands for a call that named another brain.
    OtherBrain,
}

impl Store {
    /// What the call with this key came to.
    ///
    /// # Errors
    ///
    /// When the store cannot be read.
    pub fn forget_asked(&self, key: &str, asked: &str) -> Result<Asked, StoreError> {
        let found = self
            .db
            .query_row(
                "SELECT asked, origin, wiped FROM forgotten WHERE key = ?1",
                [key],
                |row| {
                    let named: String = row.get(0)?;
                    Ok((named, row.get::<_, i64>(1)?, row.get(2)?))
                },
            )
            .optional()?;
        Ok(match found {
            None => Asked::New,
            Some((named, origin, is_wiped)) if named == asked => Asked::Before {
                origin: origin.cast_unsigned(),
                is_wiped,
            },
            Some(_) => Asked::OtherBrain,
        })
    }

    /// Has the write of the record that takes the conversation out of use note the call, so that the same call
    /// again never forgets what came after it.
    pub fn expect_forget(&mut self, call: Forgetting) {
        self.expected.insert(call.origin, call);
    }

    /// The brain that the call with this key named and the origin of what it takes out of use, where that is
    /// not on the disk yet.
    #[must_use]
    pub fn expected_of(&self, key: &str) -> Option<(&str, u64)> {
        let call = self.expected.values().find(|call| call.key == key)?;
        Some((&call.asked, call.origin))
    }

    /// Something of this brain that a call takes out of use may still be on the disk.
    #[must_use]
    pub fn is_expected(&self, brain: &str) -> bool {
        self.expected.values().any(|call| call.brain == brain)
    }

    /// Notes a call of which there was nothing to forget.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room for it.
    pub fn nothing_to_forget(&mut self, call: &Forgetting) -> Result<(), StoreError> {
        self.take_room()?;
        self.attempt(&|tx| note(tx, call, true))
    }

    /// Units that have yet to delete what they kept of the actions of this origin.
    ///
    /// # Errors
    ///
    /// When the store cannot be read.
    pub fn units_left(&self, origin: u64) -> Result<Vec<String>, StoreError> {
        let mut select = self
            .db
            .prepare_cached("SELECT unit FROM erasure WHERE origin = ?1 ORDER BY unit")?;
        let units = select.query_map([origin.cast_signed()], |row| row.get(0))?;
        Ok(units.collect::<Result<_, _>>()?)
    }

    /// Deletes from the disk what conversations that are out of use left there, and says for each that it is
    /// forgotten.
    ///
    /// # Errors
    ///
    /// [`StoreError::Full`] when there is no room to empty the log. The conversations stay out of use, and
    /// the next call goes on with them.
    pub fn wipe(&mut self) -> Result<(), StoreError> {
        let left = self.unwiped()?;
        if left.is_empty() {
            return Ok(());
        }
        self.take_room()?;
        self.attempt(&|tx| {
            for one in &left {
                empty(tx, one)?;
            }
            Ok(())
        })?;
        self.empty_log()?;
        for one in &left {
            self.expected.remove(&one.origin.cast_unsigned());
        }
        self.attempt(&|tx| {
            for one in &left {
                tx.execute("UPDATE forgotten SET wiped = 1 WHERE key = ?1", [&one.key])?;
                let brain = one.brain.clone();
                events::add(
                    tx,
                    "core",
                    "forgotten",
                    Data::Forgotten(Forgotten { brain }),
                )?;
            }
            Ok(())
        })
    }

    fn unwiped(&self) -> Result<Vec<Unwiped>, StoreError> {
        let mut select = self.db.prepare(
            "SELECT key, brain, origin, last_input, events_up_to FROM forgotten WHERE NOT wiped",
        )?;
        let rows = select.query_map([], |row| {
            Ok(Unwiped {
                key: row.get(0)?,
                brain: row.get(1)?,
                origin: row.get(2)?,
                last_input: row.get(3)?,
                events_up_to: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Puts into the database what the log holds and empties the log. What was deleted is not in the file either:
    /// SQLite writes zeros over it (`secure_delete`).
    fn empty_log(&self) -> Result<(), StoreError> {
        let sql = "PRAGMA wal_checkpoint(TRUNCATE)";
        let done = match self.db.query_row(sql, [], |row| row.get(0)) {
            Ok(false) => return Ok(()),
            Ok(true) => StoreError::Broken("its log cannot be emptied".to_owned()),
            Err(error) => error.into(),
        };
        match done {
            StoreError::Broken(_) if super::reserve::no_room(&self.folder) => Err(StoreError::Full),
            done => Err(done),
        }
    }
}

/// A row of which something is left on the disk.
struct Unwiped {
    key: String,
    brain: String,
    origin: i64,
    last_input: i64,
    events_up_to: i64,
}

/// Notes the call of `record`, where it is the one that takes an expected conversation out of use. Says of which.
pub(super) fn taken_out(
    tx: &Transaction<'_>,
    expected: &std::collections::BTreeMap<u64, Forgetting>,
    record: &Record,
) -> Result<(), StoreError> {
    let (Record::Forget { erasure, .. } | Record::Erase(erasure)) = record else {
        return Ok(());
    };
    match expected.get(&erasure.origin) {
        Some(call) => note(tx, call, false),
        None => Ok(()),
    }
}

/// Whether the conversation whose actions have this origin is forgotten: nothing of it is said any more.
pub(super) fn is_forgotten(tx: &Transaction<'_>, origin: u64) -> Result<bool, StoreError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM forgotten WHERE origin = ?1 AND origin != 0)";
    Ok(tx.query_row(sql, [origin.cast_signed()], |row| row.get(0))?)
}

fn note(tx: &Transaction<'_>, call: &Forgetting, is_wiped: bool) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR IGNORE INTO forgotten VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            &call.key,
            &call.asked,
            &call.brain,
            call.origin.cast_signed(),
            call.last_input.cast_signed(),
            events::last(tx)?.cast_signed(),
            is_wiped,
        ),
    )?;
    Ok(())
}

/// Leaves of the conversation its keys, and of each of its events the number, the source and the time.
fn empty(tx: &Transaction<'_>, one: &Unwiped) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE key SET digest = ?3 WHERE part = ?1 AND number <= ?2",
        (&one.brain, one.last_input, FORGOTTEN),
    )?;
    tx.execute(
        "UPDATE action SET digest = ?2 WHERE origin = ?1",
        (one.origin, FORGOTTEN),
    )?;
    tx.execute("DELETE FROM speech WHERE origin = ?1", [one.origin])?;
    tx.execute("DELETE FROM ending WHERE origin = ?1", [one.origin])?;

    let of_it = format!("{:016x}-", one.origin.cast_unsigned());
    let mut emptied = Vec::new();
    let mut select = tx.prepare("SELECT id, data FROM event WHERE id <= ?1 ORDER BY id")?;
    let mut rows = select.query([one.events_up_to])?;
    while let Some(row) = rows.next()? {
        let (id, data): (i64, Vec<u8>) = (row.get(0)?, row.get(1)?);
        let mut event = Event::decode(data.as_slice())
            .map_err(|error| StoreError::Broken(format!("the event {id}: {error}")))?;
        if event
            .data
            .as_ref()
            .is_some_and(|what| is_of(what, &one.brain, &of_it))
        {
            "erased".clone_into(&mut event.r#type);
            event.data = Some(Data::Erased(Erased {}));
            emptied.push((id, data.len(), event.encode_to_vec()));
        }
    }
    let mut less = 0_i64;
    for (id, before, now) in emptied {
        less += i64::try_from(before.saturating_sub(now.len())).unwrap_or(0);
        tx.execute("UPDATE event SET data = ?2 WHERE id = ?1", (id, now))?;
    }
    tx.execute("UPDATE kept SET bytes = bytes - ?1", [less])?;
    Ok(())
}

/// Whether an event says something of what was said or done in the conversation of `brain`, whose repeat keys
/// begin with `of_it`. The use of a model is not: the host counts by it.
fn is_of(data: &Data, brain: &str, of_it: &str) -> bool {
    match data {
        Data::Input(taken) => taken.brain == brain,
        Data::Said(said) => said.brain == brain,
        Data::ActionSent(sent) => sent.brain == brain,
        Data::Brain(state) => state.brain == brain,
        Data::ActionOutput(piece) => piece.repeat_key.starts_with(of_it),
        Data::ActionEnded(ended) => ended.repeat_key.starts_with(of_it),
        Data::ActionLearned(learned) => learned
            .answer
            .as_ref()
            .is_some_and(|answer| answer.repeat_key.starts_with(of_it)),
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
