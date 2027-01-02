//! Which parts run: those of the spec in force. How a part is started is [`Starter`]'s.

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep, sleep_until};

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

    /// Whether the core itself had a part that does not run any more end. That is no fault of the part.
    fn was_sent_away(&self, _running: &Self::Running) -> bool {
        false
    }

    /// Told when a part may have stopped running, so that it is looked at at once.
    fn news(&self) -> Arc<Notify> {
        Arc::default()
    }
}

/// How often the parts are looked at when nothing is told of them.
const LOOK_EVERY: Duration = Duration::from_secs(5);
/// A part that ran this long before it ended is started again at once.
const STEADY_AFTER: Duration = Duration::from_secs(60);
/// The longest wait before a part that keeps ending is started again.
const LONGEST_WAIT: Duration = Duration::from_secs(60);

/// How often the keeper of the parts sees that it runs.
const BEAT: Duration = Duration::from_secs(1);
/// A core that did not run for this long may have been given up by a part: one waits 6 s for a word of it,
/// which comes every quarter of that.
const AWAY: Duration = Duration::from_secs(4);
/// What ran when the core was away, and ends this soon after, may have ended because of that.
const AFTER_AWAY: Duration = Duration::from_secs(10);

/// Sees when the core did not run for a while: stopped, or left without a processor.
struct Absence {
    seen: Instant,
    back: Option<Instant>,
}

impl Absence {
    fn new() -> Self {
        Self {
            seen: Instant::now(),
            back: None,
        }
    }

    /// To be called at least every [`BEAT`].
    fn look(&mut self) {
        let now = Instant::now();
        if now.duration_since(self.seen) >= AWAY {
            self.back = Some(now);
        }
        self.seen = now;
    }

    /// Whether an end of what was started at `since` may be for the core's having been away. What is started
    /// once the core is back has no such excuse, so each that ran then has it once.
    fn excuses(&self, since: Instant) -> bool {
        self.back
            .is_some_and(|back| since < back && back.elapsed() < AFTER_AWAY)
    }
}

/// A part of the spec in force.
struct Slot<R> {
    part: Part,
    /// How many times it ended, or did not start, since it last ran for a while.
    failures: u32,
    state: State<R>,
}

enum State<R> {
    Runs {
        running: R,
        since: Instant,
    },
    /// It does not run, and is not started before this.
    Down {
        until: Instant,
    },
}

impl<R> Slot<R> {
    /// Counts one end, and says when the next start is: at once after the first, then after 1 s and twice as long
    /// each time.
    fn ended(&mut self) {
        let wait = match self.failures {
            0 => Duration::ZERO,
            n => Duration::from_secs(1 << (n - 1).min(6)).min(LONGEST_WAIT),
        };
        self.failures = self.failures.saturating_add(1);
        self.state = State::Down {
            until: Instant::now() + wait,
        };
    }
}

/// Keeps the parts of the spec in force running, until the core is gone. A part that the next spec says the same of
/// goes on; all that are to end are ended before one is started, and one that the spec changed is started at once.
/// One that the core had end, or that ran while the core did not and ends right after, is started again at once.
/// One that does not start, or that ends by itself, is started again at once the first time and after it ran a minute, otherwise after a wait that grows.
pub async fn keep<S: Starter>(mut configured: watch::Receiver<Option<Configured>>, mut starter: S) {
    let mut slots: BTreeMap<String, Slot<S::Running>> = BTreeMap::new();
    let news = starter.news();
    let mut absence = Absence::new();
    loop {
        let in_force = configured.borrow_and_update().clone();
        // When the first of those that do not run is to be started, where the spec holds.
        let mut due = None;
        if let Some(in_force) = in_force {
            match spec::read(&in_force.spec) {
                Ok(body) => {
                    // What it did before a new spec says nothing of what the spec says now.
                    slots.retain(|_, slot| body.parts.contains(&slot.part));
                    absence.look();
                    for slot in slots.values_mut() {
                        if let State::Runs { running, since } = &slot.state
                            && !starter.runs(running)
                        {
                            if since.elapsed() >= STEADY_AFTER {
                                slot.failures = 0;
                            }
                            // This drops the one that ran, which ends it.
                            if absence.excuses(*since) || starter.was_sent_away(running) {
                                slot.state = State::Down {
                                    until: Instant::now(),
                                };
                            } else {
                                slot.ended();
                            }
                        }
                    }
                    for part in body.parts {
                        let slot = slots.entry(part.name.clone()).or_insert_with(|| Slot {
                            part,
                            failures: 0,
                            state: State::Down {
                                until: Instant::now(),
                            },
                        });
                        if !matches!(slot.state, State::Down { until } if until <= Instant::now()) {
                            continue;
                        }
                        // A start can wait long for the one before it to end. That is no absence.
                        absence.look();
                        let started = starter.start(&slot.part);
                        absence.seen = Instant::now();
                        match started {
                            Ok(running) => {
                                let since = Instant::now();
                                slot.state = State::Runs { running, since };
                            }
                            Err(error) => {
                                log(&format!("{} does not start: {error}", slot.part.name));
                                slot.ended();
                            }
                        }
                    }
                    let waits = slots.values().filter_map(|slot| match slot.state {
                        State::Down { until } => Some(until),
                        State::Runs { .. } => None,
                    });
                    // One that did not start, for the first time, is due at once.
                    due = waits.min();
                }
                Err(wrong) => log(&format!("the spec in force does not hold: {wrong}")),
            }
        }
        let look = Instant::now() + LOOK_EVERY;
        let next = due.map_or(look, |due| due.min(look));
        loop {
            tokio::select! {
                changed = configured.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = news.notified() => {}
                () = sleep_until(next) => {}
                () = sleep(BEAT) => {
                    absence.look();
                    continue;
                }
            }
            break;
        }
    }
}

pub(crate) fn log(line: &str) {
    // A log that cannot be written stops nothing.
    let _ = writeln!(io::stderr(), "{line}");
}
