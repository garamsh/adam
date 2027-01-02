//! What happened, as a host reads it. An event is written in the transaction of what made it, so there is none
//! without its change and no change without its event.

use std::time::{SystemTime, UNIX_EPOCH};

use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{
    ActionEnded, ActionSent, BodyHalted, Event, HaltState, HostCancel, HostSaid, Input as Taken,
    InputTaken, LateAnswer, NotStarted, Said, Spec, SpecChanged, UnitState, input, late_answer,
};
use adam_contract::core::v1beta1::{
    ActionContent, Device, End, EndReason, KindVersion, Outcome, Trust,
};
use adam_contract::text::v1beta2::{Heard, Say};
use adam_core_decide::{ActionId, Event as Happened, Input, InputWhat, Record};
use adam_link::{Message as _, Why, report};
use rusqlite::{Connection, OptionalExtension, Transaction};

use super::{StoreError, forget};

/// The largest event kept without a spec that says another, in bytes of all together.
const MAX_BYTES: u64 = 1 << 30;
const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Longest arguments and detail that an event holds.
const MOST_SHOWN: usize = 64 << 10;

/// How long events are kept. 0: the value of the contract.
#[derive(Clone, Copy, Debug, Default)]
pub struct Keep {
    /// Of all events together.
    pub max_bytes: u64,
    /// Of each.
    pub max_age_ms: u64,
}

/// The events after a number.
#[derive(Debug)]
pub enum Found {
    /// Those that follow. None: there are none yet.
    Kept(Vec<Event>),
    /// They are not kept any more, or the number is higher than any. The reader goes on after `after`.
    Expired {
        /// The number to go on after.
        after: u64,
    },
}

pub(super) fn record(tx: &Transaction<'_>, record: &Record) -> Result<(), StoreError> {
    match record {
        Record::Halted { number, .. } | Record::Resumed(number) => {
            let (halted, resumed, mut by, mut reason): (i64, i64, String, String) = tx.query_row(
                "SELECT halted, resumed, halted_by, reason FROM body",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
            let is_halt = matches!(record, Record::Halted { .. });
            let before = if is_halt { halted } else { resumed };
            // Given again after a full disk: it happened once.
            if number.cast_signed() <= before {
                return Ok(());
            }
            if let Record::Halted {
                by: said_by,
                reason: said_why,
                ..
            } = record
            {
                (by, reason) = (said_by.clone(), said_why.clone());
            }
            let halt = HaltState {
                by,
                reason,
                halted: is_halt,
                number: halted.cast_unsigned().max(*number),
                ..HaltState::default()
            };
            add(tx, "core", "halt", Data::Halt(halt))
        }
        Record::Unit { unit, devices, .. } => {
            let mut before =
                tx.prepare("SELECT name, kind FROM device WHERE unit = ?1 ORDER BY place")?;
            let before: Vec<(String, Vec<u8>)> = before
                .query_map([unit], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?;
            let now: Vec<(String, Vec<u8>)> = devices
                .iter()
                .map(|(name, kind)| (name.clone(), kind.encode_to_vec()))
                .collect();
            if known(tx, unit)? && before == now {
                return Ok(());
            }
            let devices = devices
                .iter()
                .map(|(name, kind)| Device {
                    name: format!("{unit}.{name}"),
                    unit: unit.clone(),
                    kind: Some(KindVersion {
                        name: kind.name.clone(),
                        minor: kind.minor,
                        ..KindVersion::default()
                    }),
                    ..Device::default()
                })
                .collect();
            let state = UnitState {
                unit: unit.clone(),
                registered: true,
                devices,
                ..UnitState::default()
            };
            add(tx, unit, "unit", Data::Unit(state))
        }
        Record::Forgotten(unit) if known(tx, unit)? => {
            let state = UnitState {
                unit: unit.clone(),
                ..UnitState::default()
            };
            add(tx, unit, "unit", Data::Unit(state))
        }
        Record::Input(input) => input_taken(tx, input),
        // Written alone where the disk had no room for the events beside it: what was said does not wait for them.
        Record::Ended(over) => {
            let outcome = match &over.what {
                report::What::Ended(ended) => Some(ended.outcome()),
                _ => None,
            };
            spoken(tx, over.id, outcome)
        }
        // The events of actions need more than these records say: [`happened`] writes them.
        _ => Ok(()),
    }
}

/// What a part has to take in, as it gets it.
fn input_taken(tx: &Transaction<'_>, input: &Input) -> Result<(), StoreError> {
    let what = match &input.what {
        InputWhat::Said(said) => input::What::Said(HostSaid {
            source: input.source.clone(),
            trust: if input.trusted {
                Trust::Trusted
            } else {
                Trust::Untrusted
            }
            .into(),
            // The body contract made the bytes; others leave it empty and do not stop the core.
            heard: Heard::decode(&said[..]).ok(),
        }),
        InputWhat::Cancel => input::What::Cancel(HostCancel::default()),
        InputWhat::Halted => input::What::Halted(BodyHalted::default()),
        InputWhat::Late(report) => input::What::LateAnswer(LateAnswer {
            repeat_key: report
                .key
                .map(|key| repeat_key(key.into()))
                .unwrap_or_default(),
            answer: match &report.what {
                Some(report::What::Ended(ended)) => {
                    Some(late_answer::Answer::Ended(end(ended, input.at_unix_ns).0))
                }
                Some(report::What::NotStarted(_)) => {
                    Some(late_answer::Answer::NotStarted(NotStarted::default()))
                }
                _ => None,
            },
        }),
    };
    let taken = InputTaken {
        brain: input.part.clone(),
        input: Some(Taken {
            number: input.number,
            at_ns: input.at_unix_ns,
            what: Some(what),
        }),
    };
    add(tx, "core", "input", Data::Input(taken))
}

/// The events of what happened to actions.
pub(super) fn happened(tx: &Transaction<'_>, all: &[Happened]) -> Result<(), StoreError> {
    for one in all {
        // It can come after its conversation was forgotten, and holds what was said or done in it.
        let id = match one {
            Happened::Sent { act, .. } => act.key.map(ActionId::from),
            Happened::Ended { id, .. } | Happened::NotStarted { id, .. } => Some(*id),
        };
        if let Some(id) = id
            && forget::is_forgotten(tx, id.origin)?
        {
            continue;
        }
        match one {
            Happened::Sent {
                by,
                unit,
                device,
                act,
                r#type,
            } => {
                let from_part = unit.split('/').next();
                if r#type == "say"
                    && from_part == speaker(tx)?.as_deref()
                    && let Some(key) = act.key
                {
                    let id = ActionId::from(key);
                    tx.execute(
                        "INSERT OR REPLACE INTO speech VALUES (?1, ?2, ?3, ?4)",
                        (
                            id.origin.cast_signed(),
                            id.number.cast_signed(),
                            by,
                            &act.arguments,
                        ),
                    )?;
                }
                let cut = act.arguments.len() > MOST_SHOWN;
                let content = ActionContent {
                    device: format!("{unit}.{device}"),
                    r#type: r#type.clone(),
                    arguments: if cut {
                        Default::default()
                    } else {
                        act.arguments.clone().into()
                    },
                };
                let sent = ActionSent {
                    brain: by.clone(),
                    repeat_key: act
                        .key
                        .map(|key| repeat_key(key.into()))
                        .unwrap_or_default(),
                    sending: act.retry + 1,
                    content: Some(content),
                    cut,
                };
                add(tx, by, "action_sent", Data::ActionSent(sent))?;
            }
            Happened::Ended { by, id, ended } => {
                // Before its end, as a host has always seen it.
                spoken(tx, *id, Some(ended.outcome()))?;
                let (end, cut) = end(ended, now_ns());
                action_ended(tx, by, *id, end, cut)?;
            }
            Happened::NotStarted { by, id, why } => {
                spoken(tx, *id, None)?;
                let reason = reason(why.why());
                let end = End {
                    outcome: match why.why() {
                        Why::Late => Outcome::Expired,
                        Why::NoDevice => Outcome::Gone,
                        _ if matches!(reason, EndReason::Cancel | EndReason::Halt) => {
                            Outcome::Cancelled
                        }
                        _ => Outcome::Failed,
                    }
                    .into(),
                    reason: reason.into(),
                    message: why.text.clone(),
                    ended_ns: now_ns(),
                    ..End::default()
                };
                action_ended(tx, by, *id, end, false)?;
            }
        }
    }
    Ok(())
}

/// Whether `event` sends what the action `id` says to the owner.
pub(super) fn says(tx: &Connection, event: &Happened, id: ActionId) -> Result<bool, StoreError> {
    let Happened::Sent {
        unit, r#type, act, ..
    } = event
    else {
        return Ok(false);
    };
    let is_it = act.key.is_some_and(|key| ActionId::from(key) == id);
    Ok(is_it && r#type == "say" && unit.split('/').next() == speaker(tx)?.as_deref())
}

/// Whether the action `id` says something to the owner that is not there as a whole yet.
pub(super) fn is_being_said(tx: &Connection, id: ActionId) -> Result<bool, StoreError> {
    let sql = "SELECT EXISTS (SELECT 1 FROM speech WHERE origin = ?1 AND number = ?2)";
    let of = (id.origin.cast_signed(), id.number.cast_signed());
    Ok(tx.query_row(sql, of, |row| row.get(0))?)
}

/// The part whose devices take what is said to the owner.
fn speaker(tx: &Connection) -> Result<Option<String>, StoreError> {
    let spec: Option<Vec<u8>> = tx
        .query_row("SELECT bytes FROM spec", [], |row| row.get(0))
        .optional()?;
    let host = spec.and_then(|bytes| Spec::decode(bytes.as_slice()).ok()?.host);
    Ok(host.map(|host| host.from).filter(|from| !from.is_empty()))
}

/// An action that says something to the owner has an end, or `None` where it never started. What was said as a
/// whole is there, once: the write that says so takes it out of what is still being said. Where nobody can tell what
/// became of it, it is still being said: a later answer can say that it is done.
fn spoken(
    tx: &Transaction<'_>,
    id: ActionId,
    outcome: Option<adam_link::Outcome>,
) -> Result<(), StoreError> {
    if outcome == Some(adam_link::Outcome::Unspecified) {
        return Ok(());
    }
    let found: Option<(String, Vec<u8>)> = tx
        .query_row(
            "DELETE FROM speech WHERE origin = ?1 AND number = ?2 RETURNING brain, say",
            (id.origin.cast_signed(), id.number.cast_signed()),
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((brain, say)) = found else {
        return Ok(());
    };
    // Arguments that are no text are an action's alone.
    let Ok(say) = Say::decode(say.as_slice()) else {
        return Ok(());
    };
    if outcome != Some(adam_link::Outcome::Done) {
        return Ok(());
    }
    let said = Said {
        brain: brain.clone(),
        repeat_key: repeat_key(id),
        say: Some(say),
    };
    add(tx, &brain, "said", Data::Said(said))
}

fn action_ended(
    tx: &Transaction<'_>,
    by: &str,
    id: ActionId,
    end: End,
    cut: bool,
) -> Result<(), StoreError> {
    let ended = ActionEnded {
        repeat_key: repeat_key(id),
        end: Some(end),
        cut,
    };
    add(tx, by, "action_ended", Data::ActionEnded(ended))
}

/// The key as the body contract writes it.
pub(crate) fn repeat_key(id: ActionId) -> String {
    format!("{:016x}-{}", id.origin, id.number)
}

/// An end as the body contract says it, and whether its detail is left out.
fn end(ended: &adam_link::Ended, ended_ns: i64) -> (End, bool) {
    let cut = ended.detail.len() > MOST_SHOWN;
    let outcome = match ended.outcome() {
        adam_link::Outcome::Done => Outcome::Done,
        adam_link::Outcome::Failed => Outcome::Failed,
        adam_link::Outcome::Stopped => Outcome::Cancelled,
        adam_link::Outcome::Unspecified => Outcome::Uncertain,
    };
    let end = End {
        outcome: outcome.into(),
        reason: reason(ended.why()).into(),
        message: ended.text.clone(),
        detail: if cut {
            Default::default()
        } else {
            ended.detail.clone().into()
        },
        ended_ns,
        position: ended.reached,
    };
    (end, cut)
}

/// The nearest reason that the body contract has.
fn reason(why: Why) -> EndReason {
    match why {
        Why::Kind => EndReason::Kind,
        Why::Invalid | Why::NoType | Why::TooLarge | Why::BadPiece => EndReason::Invalid,
        Why::Stopped | Why::StoppedBefore => EndReason::Cancel,
        Why::Halt | Why::Halted | Why::OldEpoch => EndReason::Halt,
        Why::NoAnswer => EndReason::NoAnswer,
        Why::NoMemory | Why::Restarted => EndReason::MemoryLost,
        Why::SenderGone | Why::HandedOver => EndReason::SenderGone,
        Why::Watchdog => EndReason::Watchdog,
        Why::Denied | Why::PieceDenied => EndReason::Denied,
        Why::Stale => EndReason::Stale,
        Why::Taken => EndReason::Taken,
        _ => EndReason::Unspecified,
    }
}

fn now_ns() -> i64 {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(now.as_nanos()).unwrap_or(i64::MAX)
}

pub(super) fn spec(tx: &Transaction<'_>, revision: u64) -> Result<(), StoreError> {
    add(tx, "core", "spec", Data::Spec(SpecChanged { revision }))
}

fn known(tx: &Transaction<'_>, unit: &str) -> Result<bool, StoreError> {
    let found = tx
        .query_row("SELECT 1 FROM unit WHERE name = ?1", [unit], |_| Ok(()))
        .optional()?;
    Ok(found.is_some())
}

/// Writes one event and lets go of the oldest that are past what is kept. The newest is always kept.
pub(super) fn add(
    tx: &Transaction<'_>,
    source: &str,
    name: &str,
    data: Data,
) -> Result<(), StoreError> {
    let ns = now_ns();
    let event = Event {
        source: source.to_owned(),
        r#type: name.to_owned(),
        time: Some(prost_types::Timestamp {
            seconds: ns / 1_000_000_000,
            nanos: i32::try_from(ns % 1_000_000_000).unwrap_or(0),
        }),
        data: Some(data),
        ..Event::default()
    }
    .encode_to_vec();
    tx.execute("INSERT INTO event (ns, data) VALUES (?1, ?2)", (ns, &event))?;
    let newest = tx.last_insert_rowid();

    let keep = tx
        .query_row("SELECT max_bytes, max_age_ms FROM spec", [], |row| {
            Ok(Keep {
                max_bytes: row.get::<_, i64>(0)?.cast_unsigned(),
                max_age_ms: row.get::<_, i64>(1)?.cast_unsigned(),
            })
        })
        .optional()?
        .unwrap_or_default();
    let or = |value: u64, other: u64| if value == 0 { other } else { value };
    let most = i64::try_from(or(keep.max_bytes, MAX_BYTES)).unwrap_or(i64::MAX);
    let age_ns = or(keep.max_age_ms, MAX_AGE_MS).saturating_mul(1_000_000);
    let oldest_ns = ns.saturating_sub(i64::try_from(age_ns).unwrap_or(i64::MAX));

    let mut bytes: i64 = tx.query_row("SELECT bytes FROM kept", [], |row| row.get(0))?;
    bytes += i64::try_from(event.len()).unwrap_or(i64::MAX);
    let mut oldest = tx.prepare("SELECT id, ns, length(data) FROM event ORDER BY id")?;
    let mut rows = oldest.query([])?;
    let mut last_gone = 0;
    while let Some(row) = rows.next()? {
        let (id, ns, length): (i64, i64, i64) = (row.get(0)?, row.get(1)?, row.get(2)?);
        if id == newest || (bytes <= most && ns >= oldest_ns) {
            break;
        }
        bytes -= length;
        last_gone = id;
    }
    drop(rows);
    tx.execute("DELETE FROM event WHERE id <= ?1", [last_gone])?;
    tx.execute("UPDATE kept SET bytes = ?1", [bytes])?;
    Ok(())
}

/// The number of the newest event that is there, or of the newest there was.
pub(super) fn last(db: &Connection) -> Result<u64, StoreError> {
    let newest: Option<i64> = db.query_row("SELECT max(id) FROM event", [], |row| row.get(0))?;
    match newest {
        Some(newest) => Ok(newest.cast_unsigned()),
        None => Ok(given(db)?.cast_unsigned()),
    }
}

/// The highest number that was given.
fn given(db: &Connection) -> Result<i64, StoreError> {
    let given: Option<i64> = db
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'event'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(given.unwrap_or(0))
}

/// Gives the next number to no event: a reader that comes to it is told that it does not have all. It returns the
/// number, for [`give_back`].
pub(super) fn leave_gap(tx: &Connection) -> Result<i64, StoreError> {
    tx.execute(
        "UPDATE sqlite_sequence SET seq = seq + 1 WHERE name = 'event'",
        [],
    )?;
    given(tx)
}

/// Sees to it that the last number that was given is left to no event: `gap` where that is still the last one,
/// else a new one. So an event that gets in while others wait does not hide that those may be lost after it.
pub(super) fn leave_last(tx: &Connection, gap: Option<i64>) -> Result<i64, StoreError> {
    match gap {
        Some(gap) if gap == given(tx)? => Ok(gap),
        _ => leave_gap(tx),
    }
}

/// Takes a gap back, where no event came after it.
pub(super) fn give_back(tx: &Connection, gap: i64) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE sqlite_sequence SET seq = seq - 1 WHERE name = 'event' AND seq = ?1",
        [gap],
    )?;
    Ok(())
}

pub(super) fn after(db: &Connection, after: u64, most: u32) -> Result<Found, StoreError> {
    let last = last(db)?;
    let oldest: Option<i64> = db.query_row("SELECT min(id) FROM event", [], |row| row.get(0))?;
    let gone = oldest.map_or(last, |oldest| oldest.cast_unsigned() - 1);
    if after > last {
        return Ok(Found::Expired { after: last });
    }
    if after != 0 && after < gone {
        return Ok(Found::Expired { after: gone });
    }
    let mut events =
        db.prepare_cached("SELECT id, data FROM event WHERE id > ?1 ORDER BY id LIMIT ?2")?;
    let mut rows = events.query((after.cast_signed(), most))?;
    let mut found = Vec::new();
    // 0: the reader has none, and begins at the oldest.
    let mut before = after;
    while let Some(row) = rows.next()? {
        let id = row.get::<_, i64>(0)?.cast_unsigned();
        // A number that no event has: what the reader has before it is not followed by what comes next.
        if before != 0 && id != before + 1 {
            if found.is_empty() {
                return Ok(Found::Expired { after: id - 1 });
            }
            break;
        }
        before = id;
        let data: Vec<u8> = row.get(1)?;
        let mut event = Event::decode(data.as_slice())
            .map_err(|error| StoreError::Broken(error.to_string()))?;
        event.id = id;
        found.push(event);
    }
    Ok(Found::Kept(found))
}
