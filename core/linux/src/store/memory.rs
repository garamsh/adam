//! What is kept of the parts that remember: their memory, what they have not taken in, and their state.

use adam_core_decide::{ActionId, Input, InputKey, InputWhat, Memory, Record, State};
use adam_link::Message as _;
use rusqlite::{OptionalExtension as _, Transaction};

use super::StoreError;

/// Of so many of the last inputs of a part the key is kept.
const MOST_KEYS: i64 = 1024;

const SAID: i64 = 0;
const CANCEL: i64 = 1;
const HALTED: i64 = 2;
const LATE: i64 = 3;

pub(super) fn memory(tx: &Transaction<'_>, kept: &Memory) -> Result<(), StoreError> {
    // Numbers do not go back: a record that is given again can be older than what is written.
    tx.execute(
        "INSERT INTO memory VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (part) DO UPDATE SET origin = ?2,
        last_input = max(last_input, ?3), last_record = max(last_record, ?4), last_action = max(last_action, ?5)",
        (
            &kept.part,
            kept.origin.cast_signed(),
            kept.last_input.cast_signed(),
            kept.last_record.cast_signed(),
            kept.last_action.cast_signed(),
        ),
    )?;
    for unit in &kept.units {
        add_unit(tx, &kept.part, unit)?;
    }
    for key in &kept.keys {
        add_key(tx, &kept.part, key.number, &key.key, key.digest)?;
    }
    // A memory that the disk refused is given again as it was, and an input can be on the disk by then. Its number
    // is not given again.
    tx.execute(
        "UPDATE memory SET last_input = max(last_input,
            coalesce((SELECT max(number) FROM input WHERE part = ?1), 0),
            coalesce((SELECT max(number) FROM key WHERE part = ?1), 0))
        WHERE part = ?1",
        [&kept.part],
    )?;
    Ok(())
}

fn add_unit(tx: &Transaction<'_>, part: &str, unit: &str) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR IGNORE INTO memory_unit VALUES (?1, ?2)",
        (part, unit),
    )?;
    Ok(())
}

/// The new memory takes the place of the one of `before`: gone are its state, its ends and the inputs up to the
/// last one that the new one counts.
pub(super) fn forget(tx: &Transaction<'_>, anew: &Memory, before: u64) -> Result<(), StoreError> {
    tx.execute("DELETE FROM state WHERE part = ?1", [&anew.part])?;
    tx.execute(
        "DELETE FROM ending WHERE origin = ?1",
        [before.cast_signed()],
    )?;
    tx.execute(
        "DELETE FROM input WHERE part = ?1 AND number <= ?2",
        (&anew.part, anew.last_input.cast_signed()),
    )?;
    tx.execute("DELETE FROM memory_unit WHERE part = ?1", [&anew.part])?;
    tx.execute("DELETE FROM memory WHERE part = ?1", [&anew.part])?;
    memory(tx, anew)
}

/// Keeps that a part has used the number and the unit, since the action itself is forgotten when it is over.
pub(super) fn acted(tx: &Transaction<'_>, id: ActionId, unit: &str) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR IGNORE INTO memory_unit SELECT part, ?2 FROM memory WHERE origin = ?1",
        (id.origin.cast_signed(), unit),
    )?;
    tx.execute(
        "UPDATE memory SET last_action = max(last_action, ?2) WHERE origin = ?1",
        (id.origin.cast_signed(), id.number.cast_signed()),
    )?;
    Ok(())
}

pub(super) fn input(tx: &Transaction<'_>, input: &Input) -> Result<(), StoreError> {
    let late;
    let (what, data): (i64, &[u8]) = match &input.what {
        InputWhat::Said(said) => (SAID, said),
        InputWhat::Cancel => (CANCEL, &[]),
        InputWhat::Halted => (HALTED, &[]),
        InputWhat::Late(report) => {
            late = report.encode_to_vec();
            (LATE, &late)
        }
    };
    tx.execute(
        "INSERT OR REPLACE INTO input VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        (
            &input.part,
            input.number.cast_signed(),
            &input.key,
            input.at_unix_ns,
            &input.source,
            input.trusted,
            what,
            data,
        ),
    )?;
    tx.execute(
        "UPDATE memory SET last_input = max(last_input, ?2) WHERE part = ?1",
        (&input.part, input.number.cast_signed()),
    )?;
    if !input.key.is_empty() {
        let digest = input.what.digest();
        add_key(tx, &input.part, input.number, &input.key, digest)?;
    }
    Ok(())
}

fn add_key(
    tx: &Transaction<'_>,
    part: &str,
    number: u64,
    key: &str,
    digest: [u8; 32],
) -> Result<(), StoreError> {
    tx.execute(
        "INSERT OR REPLACE INTO key VALUES (?1, ?2, ?3, ?4)",
        (part, number.cast_signed(), key, digest),
    )?;
    tx.execute(
        "DELETE FROM key WHERE part = ?1 AND number <= ?2",
        (part, number.cast_signed() - MOST_KEYS),
    )?;
    Ok(())
}

/// A record or a snapshot, and with it the inputs that it holds.
pub(super) fn state(tx: &Transaction<'_>, state: &State) -> Result<(), StoreError> {
    let number = state.number.cast_signed();
    // One that is older than the snapshot is in it.
    let snapshot: Option<i64> = tx
        .query_row(
            "SELECT number FROM state WHERE part = ?1 AND snapshot",
            [&state.part],
            |row| row.get(0),
        )
        .optional()?;
    if snapshot.is_none_or(|snapshot| number > snapshot || (state.snapshot && number == snapshot)) {
        tx.execute(
            "INSERT OR REPLACE INTO state VALUES (?1, ?2, ?3, ?4)",
            (&state.part, number, state.snapshot, &state.data[..]),
        )?;
        if state.snapshot {
            tx.execute(
                "DELETE FROM state WHERE part = ?1 AND number < ?2",
                (&state.part, number),
            )?;
        }
    }
    tx.execute(
        "UPDATE memory SET last_record = max(last_record, ?2) WHERE part = ?1",
        (&state.part, number),
    )?;
    for id in &state.settles {
        let of = (id.origin.cast_signed(), id.number.cast_signed());
        tx.execute("DELETE FROM ending WHERE origin = ?1 AND number = ?2", of)?;
        // One of which nobody can tell may still run. Of any other the disk did not take the end, which the state
        // holds.
        tx.execute(
            "UPDATE action SET settled = 1 WHERE origin = ?1 AND number = ?2 AND unknown",
            of,
        )?;
        tx.execute(
            "DELETE FROM action WHERE origin = ?1 AND number = ?2 AND NOT unknown",
            of,
        )?;
    }
    for input in &state.inputs {
        tx.execute(
            "DELETE FROM input WHERE part = ?1 AND number = ?2",
            (&state.part, input.cast_signed()),
        )?;
    }
    Ok(())
}

/// Adds what makes the memories again: of each part the memory, then the snapshot and the records after it, then
/// the inputs. An input is there also where the disk did not take the memory of its part.
pub(super) fn read(tx: &Transaction<'_>, records: &mut Vec<Record>) -> Result<(), StoreError> {
    let mut parts = tx.prepare(
        "SELECT part, origin, last_input, last_record, last_action FROM memory ORDER BY part",
    )?;
    let mut keys =
        tx.prepare("SELECT key, number, digest FROM key WHERE part = ?1 ORDER BY number")?;
    let mut units = tx.prepare("SELECT unit FROM memory_unit WHERE part = ?1 ORDER BY unit")?;
    let mut states =
        tx.prepare("SELECT number, snapshot, data FROM state WHERE part = ?1 ORDER BY number")?;
    let mut rows = parts.query([])?;
    while let Some(row) = rows.next()? {
        let part: String = row.get(0)?;
        let keys = keys
            .query_map([&part], |row| {
                Ok(InputKey {
                    key: row.get(0)?,
                    number: row.get::<_, i64>(1)?.cast_unsigned(),
                    digest: row.get(2)?,
                })
            })?
            .collect::<Result<_, _>>()?;
        records.push(Record::Memory(Memory {
            part: part.clone(),
            origin: row.get::<_, i64>(1)?.cast_unsigned(),
            last_input: row.get::<_, i64>(2)?.cast_unsigned(),
            last_record: row.get::<_, i64>(3)?.cast_unsigned(),
            last_action: row.get::<_, i64>(4)?.cast_unsigned(),
            keys,
            units: units
                .query_map([&part], |row| row.get(0))?
                .collect::<Result<_, _>>()?,
        }));
        let mut of_part = states.query([&part])?;
        while let Some(row) = of_part.next()? {
            records.push(Record::State(State {
                part: part.clone(),
                number: row.get::<_, i64>(0)?.cast_unsigned(),
                snapshot: row.get(1)?,
                data: row.get::<_, Vec<u8>>(2)?.into(),
                inputs: Vec::new(),
                settles: Vec::new(),
            }));
        }
    }
    inputs(tx, records)
}

fn inputs(tx: &Transaction<'_>, records: &mut Vec<Record>) -> Result<(), StoreError> {
    let mut all = tx.prepare(
        "SELECT part, number, key, ns, source, trusted, what, data FROM input ORDER BY part, number",
    )?;
    let mut rows = all.query([])?;
    while let Some(row) = rows.next()? {
        let what = match row.get(6)? {
            SAID => InputWhat::Said(row.get::<_, Vec<u8>>(7)?.into()),
            CANCEL => InputWhat::Cancel,
            HALTED => InputWhat::Halted,
            LATE => {
                let report = adam_link::Report::decode(row.get::<_, Vec<u8>>(7)?.as_slice())
                    .map_err(|error| StoreError::Broken(error.to_string()))?;
                InputWhat::Late(report)
            }
            other => {
                return Err(StoreError::Broken(format!("an input of the sort {other}")));
            }
        };
        records.push(Record::Input(Input {
            part: row.get(0)?,
            number: row.get::<_, i64>(1)?.cast_unsigned(),
            key: row.get(2)?,
            at_unix_ns: row.get(3)?,
            source: row.get(4)?,
            trusted: row.get(5)?,
            what,
        }));
    }
    Ok(())
}
