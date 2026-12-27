//! The halted state, which outlives the core. Halts are numbered, and a `resume` names the one it
//! ends.

use adam_contract::plugin::v1alpha1::{BodyHalted, Input, input::What};
use rusqlite::Transaction;

use super::actions::halt_open;
use super::{Effects, Journal, JournalError, Room, add_input, read_number, stored};
use crate::stop::Write;

/// Whether the body is halted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HaltState {
    /// It is.
    pub halted: bool,
    /// Who halted it last: `host`, or the name of a plugin.
    pub by: String,
    /// One plain sentence.
    pub reason: String,
    /// The number of the newest halt, in force or not. 0: there was none.
    pub number: u64,
}

/// What a `resume` came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Resumed {
    /// The halt that was named is over, and that is on the disk. The body now.
    Done(HaltState),
    /// No halt has had this number.
    NoSuchHalt,
    /// A newer halt is in force.
    NewerHalt(HaltState),
}

pub(super) fn halted(tx: &Transaction<'_>) -> Result<bool, JournalError> {
    Ok(
        tx.query_row("SELECT halt_number > ended_up_to FROM body", [], |row| {
            row.get(0)
        })?,
    )
}

fn state(tx: &Transaction<'_>) -> Result<(HaltState, u64), JournalError> {
    let (number, ended, by, reason) = tx.query_row(
        "SELECT halt_number, ended_up_to, halted_by, halted_reason FROM body",
        [],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        },
    )?;
    let state = HaltState {
        halted: number > ended,
        by,
        reason,
        number: read_number(number)?,
    };
    Ok((state, read_number(ended)?))
}

impl Journal {
    /// Writes a halt, with every action that may still run. The core has stopped before it calls
    /// this, and answers the caller after.
    pub fn halt(
        &mut self,
        by: &str,
        reason: &str,
        now_ns: i64,
    ) -> Result<(u64, Effects), JournalError> {
        self.write(Write::Halt, Room::SetAside, |tx| {
            let (before, _) = state(tx)?;
            let number = before.number + 1;
            tx.execute(
                "UPDATE body SET halt_number = ?1, halted_by = ?2, halted_reason = ?3",
                (stored(number)?, by, reason),
            )?;
            let mut effects = Effects {
                stops: halt_open(tx)?,
                ..Effects::default()
            };
            // One input for each time the body becomes halted, not for each halt.
            if !before.halted {
                let brains = tx
                    .prepare("SELECT name FROM brain ORDER BY name")?
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                for brain in brains {
                    let input = Input {
                        number: 0,
                        at_ns: now_ns,
                        what: Some(What::Halted(BodyHalted {
                            by: by.to_owned(),
                            reason: reason.to_owned(),
                        })),
                    };
                    effects.inputs.push(add_input(tx, &brain, input)?);
                }
            }
            Ok((number, effects))
        })
    }

    /// Ends the halt with this number and those before it.
    pub fn resume(&mut self, number: u64) -> Result<Resumed, JournalError> {
        let tx = self.db.transaction()?;
        let (now, ended) = state(&tx)?;
        drop(tx);
        if number == 0 || number > now.number {
            return Ok(Resumed::NoSuchHalt);
        }
        if number <= ended {
            return Ok(Resumed::Done(now));
        }
        if number < now.number {
            return Ok(Resumed::NewerHalt(now));
        }
        self.write(Write::Resume, Room::Ordinary, |tx| {
            tx.execute("UPDATE body SET ended_up_to = ?1", [stored(number)?])?;
            Ok(Resumed::Done(state(tx)?.0))
        })
    }

    /// Whether the body is halted. A core that starts asks this first.
    pub fn halt_state(&mut self) -> Result<HaltState, JournalError> {
        let tx = self.db.transaction()?;
        Ok(state(&tx)?.0)
    }
}
