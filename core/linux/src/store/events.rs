//! What happened, as a host reads it. An event is written in the transaction of what made it, so there is none
//! without its change and no change without its event.

use std::time::{SystemTime, UNIX_EPOCH};

use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{Event, HaltState, InputTaken, SpecChanged, UnitState};
use adam_contract::core::v1beta1::{Device, KindVersion, Trust};
use adam_contract::plugin::v1beta1::{BodyHalted, HostCancel, HostSaid, Input as Taken, input};
use adam_contract::text::v1beta1::Heard;
use adam_core_decide::{Input, InputWhat, Record};
use adam_link::Message as _;
use rusqlite::{Connection, OptionalExtension, Transaction};

use super::StoreError;

/// The largest event kept without a spec that says another, in bytes of all together.
const MAX_BYTES: u64 = 1 << 30;
const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;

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
        Record::Halted(number) | Record::Resumed(number) => {
            let (halted, resumed): (i64, i64) =
                tx.query_row("SELECT halted, resumed FROM body", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            let is_halt = matches!(record, Record::Halted(_));
            let before = if is_halt { halted } else { resumed };
            // Given again after a full disk: it happened once.
            if number.cast_signed() <= before {
                return Ok(());
            }
            let halt = HaltState {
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
                    name: name.clone(),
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
        // The events of actions need more than these records say.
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
fn add(tx: &Transaction<'_>, source: &str, name: &str, data: Data) -> Result<(), StoreError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let ns = i64::try_from(now.as_nanos()).unwrap_or(i64::MAX);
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

pub(super) fn last(db: &Connection) -> Result<u64, StoreError> {
    let last: Option<i64> = db
        .query_row(
            "SELECT seq FROM sqlite_sequence WHERE name = 'event'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(last.unwrap_or(0).cast_unsigned())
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
    while let Some(row) = rows.next()? {
        let data: Vec<u8> = row.get(1)?;
        let mut event = Event::decode(data.as_slice())
            .map_err(|error| StoreError::Broken(error.to_string()))?;
        event.id = row.get::<_, i64>(0)?.cast_unsigned();
        found.push(event);
    }
    Ok(Found::Kept(found))
}
