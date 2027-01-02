//! Which parts run: those of the spec in force. How a part is started is [`Starter`]'s.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::timeout;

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

    /// Whether a part that was started still runs. One that does not is started anew.
    fn runs(&self, _running: &Self::Running) -> bool {
        true
    }
}

/// After this long a part that does not run is started again.
const AGAIN: Duration = Duration::from_secs(5);

/// Keeps the parts of the spec in force running, until the core is gone. A part that the next spec says the same of
/// goes on; all that are to end are ended before one is started. One that does not start, or that ends, is started
/// again after a while.
pub async fn keep<S: Starter>(mut configured: watch::Receiver<Option<Configured>>, mut starter: S) {
    let mut running: BTreeMap<String, (Part, S::Running)> = BTreeMap::new();
    loop {
        let in_force = configured.borrow_and_update().clone();
        if let Some(in_force) = in_force {
            match spec::read(&in_force.spec) {
                Ok(body) => {
                    running.retain(|_, (part, started)| {
                        body.parts.contains(part) && starter.runs(started)
                    });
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
        if let Ok(Err(_)) = timeout(AGAIN, configured.changed()).await {
            return;
        }
    }
}

pub(crate) fn log(line: &str) {
    // A log that cannot be written stops nothing.
    let _ = writeln!(io::stderr(), "{line}");
}
