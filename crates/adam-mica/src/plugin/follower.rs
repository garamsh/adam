//! The one task that follows the commands of a computer. A computer runs only so many `exec`s at
//! once, so one `exec` carries the output and the end of every command, and is made anew when the
//! set of commands changes.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use adam_contract::command::v1alpha1::{Output, StartRunning};
use adam_contract::plugin::v1alpha1::{OutputPiece, action_report::Report};
use prost::Message;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use super::report;
use super::unit::{AWAY_LOOK, Key, Shared, pause, sending, started, transient};
use crate::command::{self, Event, Open};

/// How often a follow may give an answer that cannot be read before its commands are given up.
const BROKEN_AT_MOST: u32 = 5;

/// How long one question about one command waits for its answer, and how often it may go without.
const ASK_WITHIN: Duration = Duration::from_secs(15);
const UNANSWERED_AT_MOST: u32 = 3;

/// What the follower is told.
pub(super) enum Watch {
    /// A `start` was sent: follow it, and report its end again if one was reported.
    Add {
        key: Key,
        from: u64,
        told_running: bool,
    },
    /// The core asks for output again.
    Again { key: Key, from: u64 },
    /// The core has the end of this sending from somewhere else.
    Reported(Key),
    /// The core let go of these keys.
    Forget(Vec<String>),
    /// The conversation whose keys begin so was forgotten.
    Erase(String),
    /// Another computer took this one's place.
    Stop,
}

struct Watched {
    offset: u64,
    told_running: bool,
    /// The follows since its output last went on whose answer could not be read.
    broken: u32,
}

/// What a question about one command found. `None` where no answer came.
struct Answer {
    key: Key,
    /// Which question this answers: a later one takes its place.
    number: u64,
    open: Option<Result<Open, command::Error>>,
}

struct Follower {
    shared: Arc<Shared>,
    watched: BTreeMap<Key, Watched>,
    /// Those that are asked about, apart from this task, and not followed until the answer is here.
    asking: BTreeMap<Key, (u64, Watched)>,
    questions: u64,
    answers: UnboundedSender<Answer>,
    /// The sendings whose end the core was told: one end each.
    reported: HashSet<Key>,
}

/// Follows until it is told to stop.
pub(super) async fn run(shared: Arc<Shared>, mut told: UnboundedReceiver<Watch>) {
    let (answers, mut answered) = mpsc::unbounded_channel();
    let mut follower = Follower {
        shared,
        watched: BTreeMap::new(),
        asking: BTreeMap::new(),
        questions: 0,
        answers,
        reported: HashSet::new(),
    };
    let mut wait = super::unit::FIRST_WAIT;
    'anew: loop {
        if follower.watched.is_empty() {
            tokio::select! {
                watch = told.recv() => {
                    let Some(watch) = watch else { return };
                    if !follower.take(watch).await {
                        return;
                    }
                }
                Some(answer) = answered.recv() => follower.answer(answer).await,
            }
        }
        while let Ok(watch) = told.try_recv() {
            if !follower.take(watch).await {
                return;
            }
        }
        while let Ok(answer) = answered.try_recv() {
            follower.answer(answer).await;
        }
        if follower.watched.is_empty() {
            continue;
        }
        // Nothing is said of a computer that is away before the word that it is back.
        if follower.shared.away() {
            tokio::select! {
                watch = told.recv() => {
                    let Some(watch) = watch else { return };
                    if !follower.take(watch).await {
                        return;
                    }
                }
                Some(answer) = answered.recv() => follower.answer(answer).await,
                () = tokio::time::sleep(AWAY_LOOK) => {}
            }
            continue;
        }
        let keys: Vec<Key> = follower.watched.keys().cloned().collect();
        let from: Vec<_> = follower
            .watched
            .iter()
            .map(|(key, watched)| (sending(key), watched.offset))
            .collect();
        let shared = Arc::clone(&follower.shared);
        let error = match shared.computer.follow_all(&from).await {
            Err(error) => error,
            Ok(mut follows) => loop {
                let next = tokio::select! {
                    biased;
                    watch = told.recv() => {
                        let Some(watch) = watch else { return };
                        if !follower.take(watch).await {
                            return;
                        }
                        continue 'anew;
                    }
                    Some(answer) = answered.recv() => {
                        follower.answer(answer).await;
                        continue 'anew;
                    }
                    next = follows.next() => next,
                };
                match next {
                    Ok(Some((which, event))) => {
                        wait = super::unit::FIRST_WAIT;
                        follower.event(&keys[which], event).await;
                    }
                    Ok(None) => continue 'anew,
                    Err(error) => break error,
                }
            },
        };
        match error {
            command::Error::Changed => {
                shared.changed();
                follower.watched.clear();
                continue;
            }
            command::Error::Api(error) if transient(&error) => shared.lost(&error),
            error => {
                for key in keys {
                    if follower.broke(&key) {
                        follower.uncertain(&key, &error.to_string()).await;
                    }
                }
            }
        }
        pause(&mut wait).await;
    }
}

impl Follower {
    /// Counts a follow of this command whose answer could not be read, and says whether that was
    /// one too many.
    fn broke(&mut self, key: &Key) -> bool {
        self.watched.get_mut(key).is_some_and(|watched| {
            watched.broken += 1;
            watched.broken >= BROKEN_AT_MOST
        })
    }

    /// Whether to go on.
    async fn take(&mut self, watch: Watch) -> bool {
        match watch {
            Watch::Add {
                key,
                from,
                told_running,
            } => {
                self.reported.remove(&key);
                let watched = Watched {
                    offset: from,
                    told_running,
                    broken: 0,
                };
                self.asking.remove(&key);
                self.watched.insert(key, watched);
            }
            Watch::Again { key, from } => self.again(key, from).await,
            Watch::Reported(key) => {
                self.reported.insert(key);
            }
            Watch::Forget(repeat_keys) => self.keep(|key| !repeat_keys.contains(&key.0)),
            Watch::Erase(prefix) => self.keep(|key| !key.0.starts_with(&prefix)),
            Watch::Stop => return false,
        }
        true
    }

    fn keep(&mut self, kept: impl Fn(&Key) -> bool) {
        self.watched.retain(|key, _| kept(key));
        self.asking.retain(|key, _| kept(key));
        self.reported.retain(kept);
    }

    async fn again(&mut self, key: Key, from: u64) {
        let asked = self.asking.get_mut(&key).map(|(_, watched)| watched);
        if let Some(watched) = self.watched.get_mut(&key).or(asked) {
            watched.offset = from;
            return;
        }
        let watched = Watched {
            offset: from,
            told_running: true,
            broken: 0,
        };
        self.ask(key, watched, Duration::ZERO);
    }

    /// Asks about one command apart from this task, which goes on following the others.
    fn ask(&mut self, key: Key, watched: Watched, after: Duration) {
        self.questions += 1;
        let number = self.questions;
        self.asking.insert(key.clone(), (number, watched));
        let (shared, answers) = (Arc::clone(&self.shared), self.answers.clone());
        tokio::spawn(async move {
            tokio::time::sleep(after).await;
            let mut unanswered = 0;
            let open = loop {
                shared.until_back().await;
                match tokio::time::timeout(ASK_WITHIN, shared.ask(&key)).await {
                    Ok(open) => break Some(open),
                    // Time spent while the computer is away is not the command's.
                    Err(_) if shared.away() => {}
                    Err(_) => {
                        unanswered += 1;
                        if unanswered == UNANSWERED_AT_MOST {
                            break None;
                        }
                    }
                }
            };
            shared.until_back().await;
            // The follower is gone only when the plugin ends or takes another computer.
            drop(answers.send(Answer { key, number, open }));
        });
    }

    async fn answer(&mut self, answer: Answer) {
        let Answer { key, number, open } = answer;
        if self
            .asking
            .get(&key)
            .is_none_or(|(asked, _)| *asked != number)
        {
            return;
        }
        let Some((_, watched)) = self.asking.remove(&key) else {
            return;
        };
        match open {
            // Also where it ended between the two questions: the next follow says how.
            Some(Ok(Open::Running | Open::Ended(_))) => {
                self.watched.insert(key, watched);
            }
            Some(Ok(Open::NotStarted)) => self.never(&key).await,
            Some(Ok(Open::Unknown)) => self.uncertain(&key, "nobody saw the end").await,
            Some(Err(command::Error::Changed)) => {}
            Some(Err(error)) => self.uncertain(&key, &error.to_string()).await,
            None => {
                self.uncertain(&key, "no answer to what became of it").await;
            }
        }
    }

    async fn event(&mut self, key: &Key, event: Event) {
        let Some(watched) = self.watched.get_mut(key) else {
            return;
        };
        match event {
            Event::Running(running) => {
                if !std::mem::replace(&mut watched.told_running, true) {
                    self.running(key, running).await;
                }
            }
            Event::Output { offset, data } => {
                let next_offset = offset + data.len() as u64;
                watched.offset = next_offset;
                watched.broken = 0;
                let piece = OutputPiece {
                    stream: "output".to_owned(),
                    offset,
                    data: Output { data }.encode_to_vec().into(),
                    next_offset,
                };
                self.shared.report(key, Report::Output(piece)).await;
            }
            Event::Ended(outcome) => {
                let end = report::of_command(outcome);
                self.end(key, Report::Ended(end)).await;
            }
            Event::Never => self.never(key).await,
            Event::Unreadable(why) => self.uncertain(key, &why).await,
            Event::Lost => {
                if let Some(watched) = self.watched.remove(key) {
                    self.ask(key.clone(), watched, super::unit::FIRST_WAIT);
                }
            }
        }
    }

    async fn running(&self, key: &Key, running: StartRunning) {
        self.shared.runs(key);
        let running = Report::Running(started(running));
        self.shared.report(key, running).await;
    }

    async fn end(&mut self, key: &Key, report: Report) {
        self.watched.remove(key);
        self.shared.over(key, report::is_uncertain(&report));
        if self.reported.insert(key.clone()) {
            self.shared.report(key, report).await;
        }
    }

    async fn never(&mut self, key: &Key) {
        let report = self.shared.never(key);
        self.end(key, report).await;
    }

    async fn uncertain(&mut self, key: &Key, message: &str) {
        self.end(key, report::uncertain(message)).await;
    }
}
