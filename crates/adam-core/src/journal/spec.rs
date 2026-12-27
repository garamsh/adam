//! The spec that the body runs, which outlives the core. Each spec that differs from the one before
//! has the next revision.

use rusqlite::OptionalExtension;

use super::{Journal, JournalError, Room, read_number, stored};
use crate::stop::Write;

/// The spec in force.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    /// From 1.
    pub revision: u64,
    /// As the host gave it.
    pub content: Vec<u8>,
}

/// What a new spec came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Configured {
    /// It is the one in force, under this revision, and was before this call.
    Unchanged(u64),
    /// It is on the disk under this revision.
    New(u64),
    /// Another revision than the one to replace is in force.
    Replaced(u64),
}

impl Journal {
    /// The spec in force, if the body has one.
    pub fn spec(&mut self) -> Result<Option<Spec>, JournalError> {
        let tx = self.db.transaction()?;
        let kept = tx
            .query_row("SELECT revision, content FROM spec", [], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
            })
            .optional()?;
        kept.map(|(revision, content)| {
            Ok(Spec {
                revision: read_number(revision)?,
                content,
            })
        })
        .transpose()
    }

    /// Makes `content` the spec, if the revision in force is `replaces`; 0 takes whatever is there.
    pub fn configure(&mut self, content: &[u8], replaces: u64) -> Result<Configured, JournalError> {
        let before = self.spec()?;
        if let Some(spec) = &before
            && spec.content == content
        {
            return Ok(Configured::Unchanged(spec.revision));
        }
        let in_force = before.map_or(0, |spec| spec.revision);
        if replaces != 0 && replaces != in_force {
            return Ok(Configured::Replaced(in_force));
        }
        let revision = in_force + 1;
        self.write(Write::Spec, Room::Ordinary, |tx| {
            tx.execute("DELETE FROM spec", [])?;
            tx.execute(
                "INSERT INTO spec VALUES (?1, ?2)",
                (stored(revision)?, content),
            )?;
            Ok(Configured::New(revision))
        })
    }
}
