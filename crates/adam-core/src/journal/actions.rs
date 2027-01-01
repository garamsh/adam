//! The actions: open, not started, or ended and not yet settled. Those that need an intent are on
//! the disk. The others, which are safe to repeat, are in a table in memory that the same rules run
//! on and that the core's death empties.
//!
//! A connection's report about an open sending changes the action. The same report about an action
//! whose end is `uncertain` only because time ran out changes no end and becomes an input of its
//! brain. A report about another sending is nothing.

use std::collections::BTreeSet;

use adam_contract::core::v1alpha1::{End, EndReason, Identity, Outcome};
use adam_contract::plugin::v1alpha1::{
    Input, LateAnswer, NotStarted, Running, input::What, late_answer::Answer,
};
use prost::Message;
use rusqlite::{OptionalExtension, Row, Transaction};
use sha2::{Digest, Sha256};

use super::forget::letting_go_of;
use super::{Effects, Journal, JournalError, Room, Started, Unstarted, add_input};
use crate::devices::HOST;
use crate::key::{RepeatKey, prefix_of};
use crate::stop::Write;

/// Where actions are: those on the disk first.
const TABLES: [(&str, bool); 2] = [("action", true), ("passing", false)];

const OPEN: i64 = 0;
const NOT_STARTED: i64 = 1;
const ENDED: i64 = 2;

const NO_STOP: i64 = 0;
const CANCEL: i64 = 1;
const HALT: i64 = 2;

/// An action that a brain asks for.
#[derive(Clone, Debug)]
pub struct Request<'a> {
    /// The brain.
    pub brain: &'a str,
    /// Its key.
    pub key: &'a RepeatKey,
    /// The unit of the device.
    pub unit: &'a str,
    /// Which thing is behind the unit.
    pub identity: &'a Identity,
    /// The device's name.
    pub device: &'a str,
    /// The action type.
    pub action_type: &'a str,
    /// The content as the brain made it.
    pub content: &'a [u8],
    /// Whether the kind says that its end can be looked up.
    pub end_can_be_looked_up: bool,
    /// Whether it needs an intent on the disk before it is sent.
    pub intent: bool,
}

/// Proof that one sending is written down, on the disk where it needs an intent. Only the journal
/// makes one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    key: RepeatKey,
    sending: u32,
}

impl Intent {
    /// The action's key.
    pub fn key(&self) -> &RepeatKey {
        &self.key
    }

    /// The sending's number.
    pub fn sending(&self) -> u32 {
        self.sending
    }
}

/// What the journal says to a brain's `SendAction`.
#[derive(Debug, PartialEq)]
pub enum Accepted {
    /// Send it.
    Send(Intent),
    /// It was asked for before. Nothing is sent.
    Known(Known),
    /// The key stands for other content.
    KeyUsed,
    /// The key does not begin with the brain's prefix.
    NotOwnKey,
    /// The body is halted.
    Halted,
}

/// What is known of an action.
#[derive(Debug, PartialEq)]
pub enum Known {
    /// It ended.
    Ended(End),
    /// It was heard to run.
    Running,
    /// It was sent, and nothing was heard of it.
    NotKnownYet,
    /// It never started.
    NotStarted,
}

/// The end of an action, for its brain.
#[derive(Clone, Debug, PartialEq)]
pub struct Ending {
    /// The brain.
    pub brain: String,
    /// The action's key.
    pub key: RepeatKey,
    /// The end.
    pub end: End,
}

/// Whose a sending is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sent {
    /// The unit.
    pub unit: String,
    /// The brain.
    pub brain: String,
    /// The name of the device.
    pub device: String,
    /// The action's type.
    pub action_type: String,
}

/// A sending that is to be stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stop {
    /// The unit.
    pub unit: String,
    /// The action's key.
    pub key: RepeatKey,
    /// The sending's number.
    pub sending: u32,
    /// A halt stops it, not a cancel.
    pub halt: bool,
}

/// A sending a connection is asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asked {
    /// The action's key.
    pub key: RepeatKey,
    /// The sending's number.
    pub sending: u32,
    /// The device's name.
    pub device: String,
    /// The action type.
    pub action_type: String,
}

/// What a registered unit is told, after what `effects` holds.
#[derive(Debug, Default, PartialEq)]
pub struct Registration {
    /// The sendings to ask about.
    pub ask: Vec<Asked>,
    /// Settled keys the connection has not let go of.
    pub forget: Vec<RepeatKey>,
    /// Ends the registration brought, and stops that are still due.
    pub effects: Effects,
}

/// What a unit is told again each time it is reached.
#[derive(Debug, Default, PartialEq)]
pub struct Due {
    /// Stops that are not carried out.
    pub stops: Vec<Stop>,
    /// Settled keys the connection has not let go of.
    pub forget: Vec<RepeatKey>,
}

/// Why the core gives up on sendings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GivenUp {
    /// No answer within the time after the registration.
    NoAnswer,
    /// The unit was away longer than its spec allows.
    AwayTooLong,
    /// The kind says that the ends cannot be looked up.
    NoLookup,
}

/// One action as the disk has it.
struct Action {
    key: RepeatKey,
    brain: String,
    unit: String,
    identity: Identity,
    device: String,
    action_type: String,
    digest: Vec<u8>,
    sending: u32,
    end_can_be_looked_up: bool,
    phase: i64,
    /// The sending was heard to run, before its end was written or after.
    heard: bool,
    /// The brain was told that it runs, after its end was written.
    told: bool,
    stop: i64,
    end: Option<End>,
    ask_again: bool,
    settled: bool,
    /// It is on the disk.
    kept: bool,
}

const COLUMNS: &str = "key, brain, unit, identity, device, type, digest, sending, looked_up, \
                       phase, heard, stop, ended, ask_again, settled, told";

impl Action {
    fn read(row: &Row<'_>, kept: bool) -> Result<Self, JournalError> {
        let key: String = row.get(0)?;
        let identity: Vec<u8> = row.get(3)?;
        let end: Option<Vec<u8>> = row.get(12)?;
        Ok(Self {
            key: RepeatKey::parse(&key).map_err(|error| JournalError::Broken(error.to_string()))?,
            brain: row.get(1)?,
            unit: row.get(2)?,
            identity: Identity::decode(identity.as_slice())?,
            device: row.get(4)?,
            action_type: row.get(5)?,
            digest: row.get(6)?,
            sending: row.get(7)?,
            end_can_be_looked_up: row.get(8)?,
            phase: row.get(9)?,
            heard: row.get(10)?,
            stop: row.get(11)?,
            end: end.map(|end| End::decode(end.as_slice())).transpose()?,
            ask_again: row.get(13)?,
            settled: row.get(14)?,
            told: row.get(15)?,
            kept,
        })
    }

    fn find(tx: &Transaction<'_>, key: &RepeatKey) -> Result<Option<Self>, JournalError> {
        for (table, kept) in TABLES {
            let found = tx
                .query_row(
                    &format!("SELECT {COLUMNS} FROM {table} WHERE key = ?1"),
                    [key.as_str()],
                    |row| Ok(Self::read(row, kept)),
                )
                .optional()?;
            if let Some(action) = found {
                return action.map(Some);
            }
        }
        Ok(None)
    }

    /// All that `condition` picks, in both tables.
    fn select(
        tx: &Transaction<'_>,
        condition: &str,
        values: impl rusqlite::Params + Clone,
    ) -> Result<Vec<Self>, JournalError> {
        let mut actions = Vec::new();
        for (table, kept) in TABLES {
            let mut select = tx.prepare(&format!(
                "SELECT {COLUMNS} FROM {table} WHERE {condition} ORDER BY rowid"
            ))?;
            let rows = select.query_map(values.clone(), |row| Ok(Self::read(row, kept)))?;
            for row in rows {
                actions.push(row??);
            }
        }
        Ok(actions)
    }

    /// Those of a unit that an answer can still change. The others are not read: their ends can be
    /// large.
    fn of_unit(tx: &Transaction<'_>, unit: &str) -> Result<Vec<Self>, JournalError> {
        Self::select(tx, "unit = ?1 AND (phase = ?2 OR ask_again)", (unit, OPEN))
    }

    fn table(&self) -> &'static str {
        if self.kept { "action" } else { "passing" }
    }

    fn save(&self, tx: &Transaction<'_>) -> Result<(), JournalError> {
        tx.execute(
            &format!(
                "INSERT INTO {table} ({COLUMNS}) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16) \
                 ON CONFLICT (key) DO UPDATE SET brain = ?2, unit = ?3, identity = ?4, \
                 device = ?5, type = ?6, digest = ?7, sending = ?8, looked_up = ?9, phase = ?10, \
                 heard = ?11, stop = ?12, ended = ?13, ask_again = ?14, settled = ?15, told = ?16",
                table = self.table()
            ),
            rusqlite::params![
                self.key.as_str(),
                self.brain,
                self.unit,
                self.identity.encode_to_vec(),
                self.device,
                self.action_type,
                self.digest,
                self.sending,
                self.end_can_be_looked_up,
                self.phase,
                self.heard,
                self.stop,
                self.end.as_ref().map(Message::encode_to_vec),
                self.ask_again,
                self.settled,
                self.told,
            ],
        )?;
        Ok(())
    }

    /// Drops the action. Its connection is told to forget the key.
    fn drop_and_forget(&self, tx: &Transaction<'_>) -> Result<(), JournalError> {
        self.delete(tx)?;
        tx.execute(
            "INSERT OR IGNORE INTO forget VALUES (?1, ?2)",
            (&self.unit, self.key.as_str()),
        )?;
        Ok(())
    }

    fn delete(&self, tx: &Transaction<'_>) -> Result<(), JournalError> {
        tx.execute(
            &format!("DELETE FROM {} WHERE key = ?1", self.table()),
            [self.key.as_str()],
        )?;
        Ok(())
    }

    fn open_to_answers(&self) -> bool {
        self.phase == OPEN || self.ask_again
    }

    /// Whether it may still run: no end is known, or nobody could tell what became of it.
    fn may_run(&self) -> bool {
        use EndReason as R;
        self.open_to_answers()
            || self.end.as_ref().is_some_and(|end| {
                // The first two were asked about since. A thing that lost its memory started anew.
                end.outcome() == Outcome::Uncertain
                    && !matches!(end.reason(), R::NoAnswer | R::AwayTooLong | R::MemoryLost)
            })
    }

    fn due_stop(&self) -> Option<Stop> {
        (self.stop != NO_STOP && self.open_to_answers()).then(|| Stop {
            unit: self.unit.clone(),
            key: self.key.clone(),
            sending: self.sending,
            halt: self.stop == HALT,
        })
    }

    /// Writes the one end of an open action.
    fn end(
        &mut self,
        tx: &Transaction<'_>,
        end: End,
        to: &mut Effects,
    ) -> Result<(), JournalError> {
        self.phase = ENDED;
        self.end = Some(end.clone());
        self.save(tx)?;
        to.ends.push(Ending {
            brain: self.brain.clone(),
            key: self.key.clone(),
            end,
        });
        Ok(())
    }

    fn end_uncertain(
        &mut self,
        tx: &Transaction<'_>,
        (reason, position): (EndReason, Option<u64>),
        now_ns: i64,
        to: &mut Effects,
    ) -> Result<(), JournalError> {
        self.ask_again = matches!(reason, EndReason::NoAnswer | EndReason::AwayTooLong);
        let message = match reason {
            EndReason::NoAnswer => "the connection did not answer in time",
            EndReason::AwayTooLong => "the unit was away for too long",
            EndReason::OtherIdentity => "another thing is behind the unit now",
            EndReason::NoLookup => "the end of such an action cannot be looked up",
            EndReason::MemoryLost => "the connection no longer knows that it ran",
            _ => "the connection cannot tell how it ended",
        };
        let end = End {
            outcome: Outcome::Uncertain.into(),
            reason: reason.into(),
            message: message.to_owned(),
            ended_ns: now_ns,
            position,
            ..End::default()
        };
        self.end(tx, end, to)
    }

    /// Tells the brain what was learned of an action whose end is written.
    fn tell_late(
        &self,
        tx: &Transaction<'_>,
        answer: Answer,
        now_ns: i64,
        to: &mut Effects,
    ) -> Result<(), JournalError> {
        let input = Input {
            number: 0,
            at_ns: now_ns,
            what: Some(What::LateAnswer(LateAnswer {
                repeat_key: self.key.as_str().to_owned(),
                answer: Some(answer),
            })),
        };
        to.inputs.push(add_input(tx, &self.brain, input)?);
        Ok(())
    }

    /// Nothing more is asked about this key.
    fn asked_out(&mut self, tx: &Transaction<'_>) -> Result<(), JournalError> {
        self.ask_again = false;
        if self.settled {
            self.drop_and_forget(tx)
        } else {
            self.save(tx)
        }
    }

    fn known(&self) -> Known {
        match (self.phase, &self.end) {
            (_, Some(end)) => Known::Ended(end.clone()),
            (NOT_STARTED, None) => Known::NotStarted,
            _ if self.heard => Known::Running,
            _ => Known::NotKnownYet,
        }
    }
}

impl Journal {
    /// Writes the intents of actions, all in one write, and says for each whether to send it.
    pub fn intend(&mut self, requests: &[Request<'_>]) -> Result<Vec<Accepted>, JournalError> {
        self.write(Write::Intent, Room::Ordinary, |tx| {
            requests.iter().map(|request| intend(tx, request)).collect()
        })
    }

    /// The connection of `unit` says that a sending runs, or sends output of it. It is written
    /// once: after that nothing changes, and only the stops that are due come back.
    pub fn running(
        &mut self,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
        running: &Running,
        now_ns: i64,
    ) -> Result<Effects, JournalError> {
        // Also when the write of it fails: it was said. Only an open sending is kept: nothing else
        // is given up, and a key that names none would stay for good.
        if self.is_open(unit, key, sending)? {
            self.answered
                .insert((unit.to_owned(), key.clone(), sending));
        }
        if let Some(stops) = self.heard_before(unit, key, sending)? {
            return Ok(Effects {
                stops,
                ..Effects::default()
            });
        }
        self.report(Write::Running, unit, key, sending, |tx, action, to| {
            if action.phase != OPEN && !action.told {
                action.tell_late(tx, Answer::Running(running.clone()), now_ns, to)?;
                action.told = true;
            }
            if action.phase == OPEN && !action.heard {
                to.started.push(Started {
                    brain: action.brain.clone(),
                    key: action.key.clone(),
                    running: running.clone(),
                });
            }
            action.heard = true;
            to.stops.extend(action.due_stop());
            action.save(tx)
        })
    }

    /// A connection tells how a sending ended.
    pub fn ended(
        &mut self,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
        end: &End,
        now_ns: i64,
    ) -> Result<Effects, JournalError> {
        self.report(Write::End, unit, key, sending, |tx, action, to| {
            if action.phase == OPEN {
                action.end(tx, end.clone(), to)
            } else {
                action.tell_late(tx, Answer::Ended(end.clone()), now_ns, to)?;
                action.asked_out(tx)
            }
        })
    }

    /// A connection promises that a sending did not start and never will.
    pub fn not_started(
        &mut self,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
        now_ns: i64,
    ) -> Result<Effects, JournalError> {
        let reached = self.reached.get(key).copied();
        self.report(Write::NotStarted, unit, key, sending, |tx, action, to| {
            if action.phase != OPEN {
                // One that was heard to run lost its memory: the brain hears nothing that would
                // let it send the action again.
                if !action.heard {
                    action.tell_late(tx, Answer::NotStarted(NotStarted {}), now_ns, to)?;
                }
                action.asked_out(tx)
            } else if action.heard {
                // What was heard to run and is now not known was lost with the thing's memory.
                action.end_uncertain(tx, (EndReason::MemoryLost, reached), now_ns, to)
            } else if action.stop != NO_STOP {
                let reason = if action.stop == HALT {
                    EndReason::Halt
                } else {
                    EndReason::Cancel
                };
                let end = End {
                    outcome: Outcome::Cancelled.into(),
                    reason: reason.into(),
                    message: "stopped before it started".to_owned(),
                    ended_ns: now_ns,
                    ..End::default()
                };
                action.end(tx, end, to)
            } else {
                action.phase = NOT_STARTED;
                to.not_started.push(Unstarted {
                    brain: action.brain.clone(),
                    key: action.key.clone(),
                });
                action.save(tx)
            }
        })
    }

    /// A connection looked and cannot tell.
    pub fn unknown(
        &mut self,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
        now_ns: i64,
    ) -> Result<Effects, JournalError> {
        let reached = self.reached.get(key).copied();
        self.report(Write::Lost, unit, key, sending, |tx, action, to| {
            if action.phase == OPEN {
                action.end_uncertain(tx, (EndReason::Unknown, reached), now_ns, to)
            } else {
                action.asked_out(tx)
            }
        })
    }

    /// Writes `uncertain` for those of the sendings of `unit` that are still open. For
    /// [`GivenUp::NoAnswer`] those that the connection said run since it registered the unit are
    /// left open, since it did answer for them.
    pub fn give_up(
        &mut self,
        unit: &str,
        sendings: &[(RepeatKey, u32)],
        why: GivenUp,
        now_ns: i64,
    ) -> Result<Effects, JournalError> {
        let answered: Vec<(RepeatKey, u32)> = self
            .answered
            .iter()
            .filter(|(of, ..)| why == GivenUp::NoAnswer && of == unit)
            .map(|(_, key, sending)| (key.clone(), *sending))
            .collect();
        let reached = self.reached.clone();
        let effects = self.write(Write::Lost, Room::Ends, |tx| {
            let mut effects = Effects::default();
            for (key, sending) in sendings {
                if answered.contains(&(key.clone(), *sending)) {
                    continue;
                }
                let Some(mut action) = Action::find(tx, key)? else {
                    continue;
                };
                if action.unit != unit || action.phase != OPEN || action.sending != *sending {
                    continue;
                }
                let reason = match why {
                    _ if !action.end_can_be_looked_up => EndReason::NoLookup,
                    GivenUp::NoAnswer => EndReason::NoAnswer,
                    GivenUp::AwayTooLong => EndReason::AwayTooLong,
                    GivenUp::NoLookup => EndReason::NoLookup,
                };
                let why = (reason, reached.get(key).copied());
                action.end_uncertain(tx, why, now_ns, &mut effects)?;
            }
            Ok(effects)
        })?;
        self.drop_reached(&effects);
        Ok(effects)
    }

    /// A unit registered with `identity`. Ends what nobody can tell of it now, and says what to ask,
    /// forget and stop.
    pub fn registered(
        &mut self,
        unit: &str,
        identity: &Identity,
        now_ns: i64,
    ) -> Result<Registration, JournalError> {
        self.answered.retain(|(of, ..)| of != unit);
        let reached = self.reached.clone();
        let registration = self.write(Write::Registered, Room::Ends, |tx| {
            let mut registration = Registration::default();
            for mut action in Action::of_unit(tx, unit)? {
                if !action.open_to_answers() {
                    continue;
                }
                let same = action.identity == *identity;
                // Without a mark the thing has no memory to look in.
                let can_look = same && action.end_can_be_looked_up && !identity.mark.is_empty();
                if !can_look {
                    if action.phase == OPEN {
                        let reason = if same {
                            EndReason::NoLookup
                        } else {
                            EndReason::OtherIdentity
                        };
                        let why = (reason, reached.get(&action.key).copied());
                        action.end_uncertain(tx, why, now_ns, &mut registration.effects)?;
                    } else {
                        action.asked_out(tx)?;
                    }
                    continue;
                }
                registration.effects.stops.extend(action.due_stop());
                registration.ask.push(Asked {
                    key: action.key,
                    sending: action.sending,
                    device: action.device,
                    action_type: action.action_type,
                });
            }
            registration.forget = forget_of(tx, unit)?;
            Ok(registration)
        })?;
        self.drop_reached(&registration.effects);
        Ok(registration)
    }

    /// A connection told how far an open output that flows got.
    pub fn reached(&mut self, key: &RepeatKey, position: u64) {
        self.reached.insert(key.clone(), position);
    }

    fn drop_reached(&mut self, effects: &Effects) {
        for ending in &effects.ends {
            self.reached.remove(&ending.key);
        }
    }

    /// A brain cancels an action.
    pub fn cancel(&mut self, brain: &str, key: &RepeatKey) -> Result<Effects, JournalError> {
        self.write(Write::CancelAction, Room::Stops, |tx| {
            let mut effects = Effects::default();
            if let Some(mut action) = Action::find(tx, key)?
                && action.brain == brain
                && action.open_to_answers()
            {
                action.stop = action.stop.max(CANCEL);
                action.save(tx)?;
                effects.stops.extend(action.due_stop());
            }
            Ok(effects)
        })
    }

    /// A connection let go of keys.
    pub fn forgotten(&mut self, unit: &str, keys: &[RepeatKey]) -> Result<(), JournalError> {
        self.write(Write::Forgotten, Room::Ordinary, |tx| {
            for key in keys {
                tx.execute(
                    "DELETE FROM forget WHERE unit = ?1 AND key = ?2",
                    (unit, key.as_str()),
                )?;
            }
            Ok(())
        })
    }

    /// What is known of an action, for the brain that asks.
    pub fn state_of(&mut self, brain: &str, key: &RepeatKey) -> Result<Known, JournalError> {
        let tx = self.db.transaction()?;
        Ok(match Action::find(&tx, key)? {
            Some(action) if action.brain == brain => action.known(),
            _ => Known::NotStarted,
        })
    }

    /// What to say to a `SendAction` of a key that was sent before, or that is not the brain's.
    /// `None`: it may be sent.
    pub fn asked_before(
        &mut self,
        brain: &str,
        key: &RepeatKey,
        content: &[u8],
    ) -> Result<Option<Accepted>, JournalError> {
        let tx = self.db.transaction()?;
        if !of_brain(&tx, brain, key)? {
            return Ok(Some(Accepted::NotOwnKey));
        }
        Ok(Action::find(&tx, key)?.and_then(|action| {
            if action.digest != Sha256::digest(content).to_vec() {
                Some(Accepted::KeyUsed)
            } else {
                (action.phase != NOT_STARTED).then(|| Accepted::Known(action.known()))
            }
        }))
    }

    /// Whose a sending is, while the key is kept.
    pub fn sent(&mut self, key: &RepeatKey, sending: u32) -> Result<Option<Sent>, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Action::find(&tx, key)?
            .filter(|action| action.sending == sending)
            .map(|action| Sent {
                unit: action.unit,
                brain: action.brain,
                device: action.device,
                action_type: action.action_type,
            }))
    }

    /// The unit and the sending of an action.
    pub fn of_key(&mut self, key: &RepeatKey) -> Result<Option<(String, u32)>, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Action::find(&tx, key)?.map(|action| (action.unit, action.sending)))
    }

    /// Whether an action may still run, as far as is known. One that was let go of is not known.
    pub fn may_run(&mut self, key: &RepeatKey) -> Result<bool, JournalError> {
        let tx = self.db.transaction()?;
        if let Some(action) = Action::find(&tx, key)? {
            return Ok(action.may_run());
        }
        let left = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM still_running WHERE key = ?1)",
            [key.as_str()],
            |row| row.get(0),
        )?;
        Ok(left)
    }

    /// The unit and the key of every action that an answer can still change, and of those of forgotten
    /// conversations that nobody has said to have ended.
    pub fn unanswered(&mut self) -> Result<Vec<(String, RepeatKey)>, JournalError> {
        let tx = self.db.transaction()?;
        let actions = Action::select(&tx, "phase = ?1 OR ask_again", [OPEN])?;
        let named = actions.into_iter().map(|action| (action.unit, action.key));
        let mut unanswered: Vec<(String, RepeatKey)> = named.collect();
        let mut select = tx.prepare("SELECT unit, key FROM still_running ORDER BY rowid")?;
        let left = select.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?)))?;
        for row in left {
            let (unit, key) = row?;
            unanswered.push((unit, read_key(&key)?));
        }
        Ok(unanswered)
    }

    /// The units whose connections have yet to say that they let go of a key, or deleted what they
    /// kept of it.
    pub fn letting_go(&self, key: &RepeatKey) -> Result<BTreeSet<String>, JournalError> {
        letting_go_of(&self.db, key)
    }

    /// How many actions are open on the device of this name.
    pub fn open_on(&mut self, device: &str) -> Result<u32, JournalError> {
        let tx = self.db.transaction()?;
        let mut open = 0;
        for (table, _) in TABLES {
            open += tx.query_row(
                &format!("SELECT count(*) FROM {table} WHERE device = ?1 AND phase = ?2"),
                (device, OPEN),
                |row| row.get::<_, u32>(0),
            )?;
        }
        Ok(open)
    }

    /// The keys of the open actions.
    pub fn open_keys(&mut self) -> Result<Vec<RepeatKey>, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Action::select(&tx, "phase = ?1", [OPEN])?
            .into_iter()
            .map(|action| action.key)
            .collect())
    }

    /// The units that have an open action.
    pub fn units_with_open(&mut self) -> Result<BTreeSet<String>, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Action::select(&tx, "phase = ?1", [OPEN])?
            .into_iter()
            .map(|action| action.unit)
            .collect())
    }

    /// What to tell a unit that is reached again without a new registration.
    pub fn due(&mut self, unit: &str) -> Result<Due, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Due {
            stops: Action::of_unit(&tx, unit)?
                .iter()
                .filter_map(Action::due_stop)
                .collect(),
            forget: forget_of(&tx, unit)?,
        })
    }

    /// The open sendings of a unit, also those it has answered for.
    pub fn open_of(&mut self, unit: &str) -> Result<Vec<(RepeatKey, u32)>, JournalError> {
        let tx = self.db.transaction()?;
        Ok(Action::of_unit(&tx, unit)?
            .into_iter()
            .filter(|action| action.phase == OPEN)
            .map(|action| (action.key, action.sending))
            .collect())
    }

    /// The stops due for a sending, when a word that it runs changes nothing any more.
    fn heard_before(
        &mut self,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
    ) -> Result<Option<Vec<Stop>>, JournalError> {
        let tx = self.db.transaction()?;
        let action = Action::find(&tx, key)?.filter(|action| {
            action.unit == unit
                && action.sending == sending
                && action.open_to_answers()
                && action.heard
                && (action.phase == OPEN || action.told)
        });
        Ok(action.map(|action| action.due_stop().into_iter().collect()))
    }

    /// Whether this sending of `unit` is open.
    fn is_open(&mut self, unit: &str, key: &RepeatKey, sending: u32) -> Result<bool, JournalError> {
        let tx = self.db.transaction()?;
        let action = Action::find(&tx, key)?;
        Ok(action.is_some_and(|action| {
            action.unit == unit && action.sending == sending && action.phase == OPEN
        }))
    }

    /// Runs `change` on the action a report is about, when the report still counts.
    fn report(
        &mut self,
        site: Write,
        unit: &str,
        key: &RepeatKey,
        sending: u32,
        change: impl Fn(&Transaction<'_>, &mut Action, &mut Effects) -> Result<(), JournalError>,
    ) -> Result<Effects, JournalError> {
        let effects = self.write(site, Room::Ends, |tx| {
            let mut effects = Effects::default();
            if let Some(mut action) = Action::find(tx, key)?
                && action.unit == unit
                && action.sending == sending
                && action.open_to_answers()
            {
                change(tx, &mut action, &mut effects)?;
            }
            Ok(effects)
        })?;
        for ending in &effects.ends {
            self.answered.retain(|(_, key, _)| *key != ending.key);
        }
        self.drop_reached(&effects);
        Ok(effects)
    }
}

fn intend(tx: &Transaction<'_>, request: &Request<'_>) -> Result<Accepted, JournalError> {
    if !of_brain(tx, request.brain, request.key)? {
        return Ok(Accepted::NotOwnKey);
    }
    let digest = Sha256::digest(request.content).to_vec();
    let before = Action::find(tx, request.key)?;
    if let Some(action) = &before {
        if action.digest != digest {
            return Ok(Accepted::KeyUsed);
        }
        if action.phase != NOT_STARTED {
            return Ok(Accepted::Known(action.known()));
        }
    }
    if super::halt::halted(tx)? {
        return Ok(Accepted::Halted);
    }
    let sending = before.as_ref().map_or(1, |action| action.sending + 1);
    // One that was once on the disk stays there.
    let kept = request.intent || before.as_ref().is_some_and(|action| action.kept);
    if let Some(before) = before.filter(|before| before.kept != kept) {
        before.delete(tx)?;
    }
    Action {
        key: request.key.clone(),
        brain: request.brain.to_owned(),
        unit: request.unit.to_owned(),
        identity: request.identity.clone(),
        device: request.device.to_owned(),
        action_type: request.action_type.to_owned(),
        digest,
        sending,
        end_can_be_looked_up: request.end_can_be_looked_up,
        phase: OPEN,
        heard: false,
        told: false,
        stop: NO_STOP,
        end: None,
        ask_again: false,
        settled: false,
        kept,
    }
    .save(tx)?;
    // The core keeps nothing on a disk of its own device but what it has here.
    if request.unit != HOST {
        tx.execute(
            "INSERT OR IGNORE INTO kept_by VALUES (?1, ?2, 0)",
            (request.unit, prefix_of(request.key.as_str())),
        )?;
    }
    Ok(Accepted::Send(Intent {
        key: request.key.clone(),
        sending,
    }))
}

fn forget_of(tx: &Transaction<'_>, unit: &str) -> Result<Vec<RepeatKey>, JournalError> {
    let mut select = tx.prepare("SELECT key FROM forget WHERE unit = ?1 ORDER BY rowid")?;
    let keys = select.query_map([unit], |row| row.get::<_, String>(0))?;
    keys.map(|key| read_key(&key?)).collect()
}

fn read_key(key: &str) -> Result<RepeatKey, JournalError> {
    RepeatKey::parse(key).map_err(|error| JournalError::Broken(error.to_string()))
}

/// Deletes the actions whose keys begin with a prefix. Of one that may still run its key and its unit
/// are kept, so that a halt goes on naming it.
pub(super) fn forget_actions(tx: &Transaction<'_>, key_prefix: &str) -> Result<(), JournalError> {
    for action in Action::select(tx, "substr(key, 1, 13) = ?1", [key_prefix])? {
        if action.may_run() && action.unit != HOST {
            tx.execute(
                "INSERT OR IGNORE INTO still_running VALUES (?1, ?2)",
                (action.key.as_str(), &action.unit),
            )?;
        }
        action.delete(tx)?;
    }
    tx.execute(
        "DELETE FROM forget WHERE substr(key, 1, 13) = ?1",
        [key_prefix],
    )?;
    Ok(())
}

/// Whether a key is one of the brain's: it begins with the prefix the brain was given.
pub(super) fn of_brain(
    tx: &Transaction<'_>,
    brain: &str,
    key: &RepeatKey,
) -> Result<bool, JournalError> {
    let prefix = tx
        .query_row(
            "SELECT key_prefix FROM brain WHERE name = ?1",
            [brain],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(prefix.is_some_and(|prefix| key.as_str().starts_with(&prefix)))
}

/// Whether one of the keys is of an open action, which no record can settle.
pub(super) fn any_open(tx: &Transaction<'_>, keys: &[RepeatKey]) -> Result<bool, JournalError> {
    for key in keys {
        if Action::find(tx, key)?.is_some_and(|action| action.phase == OPEN) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Settles the keys a record names, none of them open.
pub(super) fn settle(tx: &Transaction<'_>, keys: &[RepeatKey]) -> Result<(), JournalError> {
    for key in keys {
        let Some(mut action) = Action::find(tx, key)? else {
            continue;
        };
        if action.phase == ENDED && action.ask_again {
            action.settled = true;
            action.save(tx)?;
        } else {
            action.drop_and_forget(tx)?;
        }
    }
    Ok(())
}

/// Marks every action that can still run as stopped by a halt.
pub(super) fn halt_open(tx: &Transaction<'_>) -> Result<Vec<Stop>, JournalError> {
    for (table, _) in TABLES {
        tx.execute(
            &format!("UPDATE {table} SET stop = ?1 WHERE phase = ?2 OR ask_again"),
            (HALT, OPEN),
        )?;
    }
    let stopped = Action::select(tx, "stop = ?1 AND (phase = ?2 OR ask_again)", (HALT, OPEN))?;
    Ok(stopped.iter().filter_map(Action::due_stop).collect())
}

/// The ends a brain has not settled, in the order the actions were first sent.
pub(super) fn ends_of(tx: &Transaction<'_>, brain: &str) -> Result<Vec<Ending>, JournalError> {
    let ended = Action::select(
        tx,
        "brain = ?1 AND phase = ?2 AND NOT settled",
        (brain, ENDED),
    )?;
    Ok(ended
        .into_iter()
        .filter_map(|action| {
            action.end.map(|end| Ending {
                brain: action.brain,
                key: action.key,
                end,
            })
        })
        .collect())
}
