//! Which parts run: those of the spec in force. How a part is started is [`Starter`]'s.

use std::collections::BTreeMap;
use std::io::{self, Write as _};

use tokio::sync::watch;

use crate::body::spec::{self, Part};
use crate::way::Configured;

/// Starts parts.
pub trait Starter: Send {
    /// A part that runs. Dropping it ends the part: its ways are closed and nothing of it goes on.
    type Running: Send;

    /// Starts a part of a spec.
    ///
    /// # Errors
    ///
    /// When it does not start.
    fn start(&mut self, part: &Part) -> io::Result<Self::Running>;
}

/// Keeps the parts of the spec in force running, until the core is gone. A part that the next spec says the same of
/// goes on; all that are to end are ended before one is started. One that does not start is tried again with the
/// next spec.
pub async fn keep<S: Starter>(mut configured: watch::Receiver<Option<Configured>>, mut starter: S) {
    let mut running: BTreeMap<String, (Part, S::Running)> = BTreeMap::new();
    loop {
        let in_force = configured.borrow_and_update().clone();
        if let Some(in_force) = in_force {
            match spec::read(&in_force.spec) {
                Ok(body) => {
                    running.retain(|_, (part, _)| body.parts.contains(part));
                    for part in body.parts {
                        if running.contains_key(&part.name) {
                            continue;
                        }
                        match starter.start(&part) {
                            Ok(started) => {
                                running.insert(part.name.clone(), (part, started));
                            }
                            Err(error) => log(&format!("{} does not start: {error}", part.name)),
                        }
                    }
                }
                Err(wrong) => log(&format!("the spec in force does not hold: {wrong}")),
            }
        }
        if configured.changed().await.is_err() {
            return;
        }
    }
}

fn log(line: &str) {
    // A log that cannot be written stops nothing.
    let _ = writeln!(io::stderr(), "{line}");
}
