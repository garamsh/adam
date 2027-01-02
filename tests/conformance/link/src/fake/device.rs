//! A device side with one lamp of `never.seen/lamp/v1`. A glow takes the time that its arguments say.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::kind::{self, Glow};
use crate::way::{Heard, Lane, Way};

/// The core is lost to it when it says nothing for this long.
const LOST_AFTER: Duration = Duration::from_millis(2_000);
/// How often it says Hello until it is answered.
const HELLO_EVERY: Duration = Duration::from_millis(1_000);
const MOST_OPEN: u32 = 4;
const LAMP: u32 = 1;

/// The one rule that it breaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Broken {
    /// It registers before the core has answered its Hello.
    SpeaksBeforeAnswer,
    /// It says Hello once.
    HelloOnce,
    /// Its ends carry a text that the core does not take.
    LongWord,
    /// It says nothing when it has nothing to say.
    Silent,
    /// It does not see that the core is gone.
    DeafToLoss,
    /// It keeps its mark when the core gives another.
    KeepsOldMark,
    /// It keeps its mark over a kill, and not its actions.
    ForgetsButKeepsMark,
    /// It says that an action never started, and starts it when it comes.
    BreaksItsPromise,
    /// It starts what was sent before a halt.
    AnyEpoch,
    /// It starts an action with a field that it does not know.
    AnyArguments,
    /// It does not stop an action.
    IgnoresStop,
    /// It forgets a Stop that came before its action.
    ForgetsEarlyStop,
    /// It halts and does not say so.
    NoStopped,
    /// It ends the session on a word that it does not know.
    EndsOnUnknownWord,
    /// It never forgets a settled action.
    IgnoresSettle,
    /// It answers without the number of the sending.
    WrongRetry,
    /// It says ready before it can start anything.
    ReadyTooSoon,
    /// It starts an ended action again when it is sent again.
    RunsAgain,
    /// It says done of what a kill cut off.
    ClaimsDone,
    /// It says each end twice.
    SaysEndTwice,
    /// It writes its words and takes none while they wait.
    WaitsForReader,
    /// It drops the ends it keeps when it has no room.
    DropsEndsWhenFull,
}

impl Broken {
    /// All of them with their names.
    pub const ALL: [(&'static str, Self); 22] = [
        ("speaks-before-answer", Self::SpeaksBeforeAnswer),
        ("hello-once", Self::HelloOnce),
        ("long-word", Self::LongWord),
        ("silent", Self::Silent),
        ("deaf-to-loss", Self::DeafToLoss),
        ("keeps-old-mark", Self::KeepsOldMark),
        ("forgets-but-keeps-mark", Self::ForgetsButKeepsMark),
        ("breaks-its-promise", Self::BreaksItsPromise),
        ("any-epoch", Self::AnyEpoch),
        ("any-arguments", Self::AnyArguments),
        ("ignores-stop", Self::IgnoresStop),
        ("forgets-early-stop", Self::ForgetsEarlyStop),
        ("no-stopped", Self::NoStopped),
        ("ends-on-unknown-word", Self::EndsOnUnknownWord),
        ("ignores-settle", Self::IgnoresSettle),
        ("wrong-retry", Self::WrongRetry),
        ("ready-too-soon", Self::ReadyTooSoon),
        ("runs-again", Self::RunsAgain),
        ("claims-done", Self::ClaimsDone),
        ("says-end-twice", Self::SaysEndTwice),
        ("waits-for-reader", Self::WaitsForReader),
        ("drops-ends-when-full", Self::DropsEndsWhenFull),
    ];
}

#[derive(Clone, Copy)]
enum Kept {
    Running { until: Instant },
    Ended { outcome: Outcome, why: Why },
    NotStarted(Why),
}

struct Session {
    /// Both from the core's Hello: how long it waits for this side, and its clock.
    lost_after: Duration,
    now_us: u64,
    at: Instant,
    registered: bool,
}

struct Lamp {
    way: Way,
    broken: Option<Broken>,
    memory: PathBuf,
    mark: u64,
    epoch: u32,
    /// The sending and what became of it, by origin and number.
    actions: BTreeMap<(u64, u64), (u32, Kept)>,
    /// Stops of actions that have not come.
    early: BTreeMap<(u64, u64), u32>,
    session: Option<Session>,
    heard: Instant,
    said: Instant,
    greeted: Option<Instant>,
}

fn name_of(key: &Key) -> (u64, u64) {
    (key.origin, key.number)
}

/// Runs on this way until the other side closes it. `folder` keeps its memory over a kill.
pub fn run(mut way: Way, folder: &Path, broken: Option<Broken>) -> std::io::Result<()> {
    if broken != Some(Broken::WaitsForReader) {
        way.never_wait()?;
    }
    let mut lamp = Lamp {
        way,
        broken,
        memory: folder.join("memory"),
        mark: 0,
        epoch: 0,
        actions: BTreeMap::new(),
        early: BTreeMap::new(),
        session: None,
        heard: Instant::now(),
        said: Instant::now(),
        greeted: None,
    };
    lamp.remember()?;
    loop {
        lamp.tick()?;
        let heard = match lamp.way.receive(Duration::from_millis(5)) {
            Ok(Some(heard)) => heard,
            Ok(None) => continue,
            Err(_) => return Ok(()),
        };
        // What waits on the urgent stream goes first.
        let mut waiting = vec![heard];
        while let Ok(Some(next)) = lamp.way.receive(Duration::ZERO) {
            waiting.push(next);
        }
        waiting.sort_by_key(|heard| heard.lane != Lane::Urgent);
        for heard in waiting {
            lamp.hear(heard)?;
        }
    }
}

impl Lamp {
    fn is(&self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    /// Reads what an earlier run of it left. What ran then, nobody can tell of.
    fn remember(&mut self) -> std::io::Result<()> {
        let Ok(text) = fs::read_to_string(&self.memory) else {
            return Ok(());
        };
        for line in text.lines() {
            let n: Vec<u64> = line.split(' ').filter_map(|n| n.parse().ok()).collect();
            match n[..] {
                [mark] => self.mark = mark,
                [origin, number, retry, how, why] => {
                    let why = Why::try_from(why as i32).unwrap_or_default();
                    let kept = match how {
                        0 => Kept::NotStarted(why),
                        1 => Kept::Ended {
                            outcome: match self.is(Broken::ClaimsDone) {
                                true => Outcome::Done,
                                false => Outcome::Unspecified,
                            },
                            why: Why::Restarted,
                        },
                        how => Kept::Ended {
                            outcome: Outcome::try_from(how as i32 - 2).unwrap_or_default(),
                            why,
                        },
                    };
                    self.actions.insert((origin, number), (retry as u32, kept));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Writes the memory, before anything is said of it.
    fn keep(&self) -> std::io::Result<()> {
        let mut text = format!("{}\n", self.mark);
        if !self.is(Broken::ForgetsButKeepsMark) {
            for ((origin, number), (retry, kept)) in &self.actions {
                let (how, why) = match kept {
                    Kept::NotStarted(why) => (0, *why),
                    Kept::Running { .. } => (1, Why::Unspecified),
                    Kept::Ended { outcome, why } => (*outcome as i32 + 2, *why),
                };
                text += &format!("{origin} {number} {retry} {how} {}\n", why as i32);
            }
        }
        let next = self.memory.with_extension("next");
        fs::write(&next, text)?;
        fs::rename(next, &self.memory)
    }

    fn say(&mut self, word: W) -> std::io::Result<()> {
        self.said = Instant::now();
        self.way.send(Lane::Sure, word)
    }

    fn report(&mut self, id: (u64, u64)) -> std::io::Result<()> {
        let registered = self.session.as_ref().is_some_and(|s| s.registered);
        let Some((retry, kept)) = self.actions.get(&id).copied() else {
            return Ok(());
        };
        if !registered {
            return Ok(());
        }
        let what = match kept {
            Kept::Running { .. } => report::What::Running(adam_link::Running::default()),
            Kept::Ended { outcome, why } => report::What::Ended(Ended {
                outcome: outcome.into(),
                why: why.into(),
                text: match self.is(Broken::LongWord) {
                    true => "x".repeat(400),
                    false => String::new(),
                },
                ..Ended::default()
            }),
            Kept::NotStarted(why) => report::What::NotStarted(NotStarted {
                why: why.into(),
                ..NotStarted::default()
            }),
        };
        let retry = match self.is(Broken::WrongRetry) {
            true => 0,
            false => retry,
        };
        self.say(W::Report(Report {
            key: Some(Key {
                origin: id.0,
                number: id.1,
            }),
            retry,
            what: Some(what),
        }))
    }

    /// Ends all that runs.
    fn stop_all(&mut self, why: Why) -> std::io::Result<()> {
        let running: Vec<_> = self
            .actions
            .iter()
            .filter(|(_, (_, kept))| matches!(kept, Kept::Running { .. }))
            .map(|(id, _)| *id)
            .collect();
        for id in &running {
            if let Some((_, kept)) = self.actions.get_mut(id) {
                *kept = Kept::Ended {
                    outcome: Outcome::Stopped,
                    why,
                };
            }
        }
        self.keep()?;
        running.into_iter().try_for_each(|id| self.report(id))
    }

    fn lose_session(&mut self) -> std::io::Result<()> {
        if let Some(session) = &mut self.session {
            session.registered = false;
        }
        self.stop_all(Why::SenderGone)?;
        self.session = None;
        self.early.clear();
        self.greeted = None;
        Ok(())
    }

    fn register(&mut self) -> std::io::Result<()> {
        let lamp = Device {
            number: LAMP,
            name: "lamp".into(),
            kind: Some(kind::version()),
            limits: Some(Limits {
                max_open: MOST_OPEN,
                max_arguments: 64,
                ..Limits::default()
            }),
            state: DeviceState::Ready.into(),
            ..Device::default()
        };
        self.say(W::Register(Register {
            unit: Some(Unit {
                mark: self.mark,
                ..Unit::default()
            }),
            devices: vec![lamp],
            more: false,
        }))
    }

    fn tick(&mut self) -> std::io::Result<()> {
        let now = Instant::now();
        if self.session.is_some()
            && self.heard.elapsed() > LOST_AFTER
            && !self.is(Broken::DeafToLoss)
        {
            self.lose_session()?;
        }
        match &self.session {
            None => {
                let due = match self.greeted {
                    None => true,
                    Some(at) => at.elapsed() >= HELLO_EVERY && !self.is(Broken::HelloOnce),
                };
                if due {
                    self.greeted = Some(now);
                    self.say(W::Hello(Hello {
                        versions: vec![1],
                        max_word: 1_024,
                        lost_after_ms: LOST_AFTER.as_millis() as u32,
                        program: "never.seen lamp".into(),
                        ..Hello::default()
                    }))?;
                    if self.is(Broken::SpeaksBeforeAnswer) {
                        self.register()?;
                    }
                }
            }
            Some(session) => {
                if self.said.elapsed() >= session.lost_after / 4 && !self.is(Broken::Silent) {
                    self.say(W::Alive(Alive::default()))?;
                }
            }
        }
        // The time of now: a part that waited in a write does not go on with the time from before it.
        let now = Instant::now();
        let done: Vec<_> = self
            .actions
            .iter()
            .filter(|(_, (_, kept))| matches!(kept, Kept::Running { until } if *until <= now))
            .map(|(id, _)| *id)
            .collect();
        for id in done {
            if let Some((_, kept)) = self.actions.get_mut(&id) {
                *kept = Kept::Ended {
                    outcome: Outcome::Done,
                    why: Why::Unspecified,
                };
            }
            self.keep()?;
            self.report(id)?;
            if self.is(Broken::SaysEndTwice) {
                self.report(id)?;
            }
        }
        Ok(())
    }

    fn hear(&mut self, heard: Heard) -> std::io::Result<()> {
        self.heard = Instant::now();
        let lane = heard.lane;
        match heard.word {
            Some(W::Hello(hello)) => {
                if self.session.is_some() {
                    self.lose_session()?;
                }
                self.session = Some(Session {
                    lost_after: Duration::from_millis(hello.lost_after_ms.into()),
                    now_us: hello.now_us,
                    at: Instant::now(),
                    registered: false,
                });
                self.register()?;
            }
            Some(W::Registered(registered)) if registered.taken => {
                if registered.mark != self.mark {
                    self.stop_all(Why::Restarted)?;
                    self.actions.clear();
                    if !(self.is(Broken::KeepsOldMark) && self.mark != 0) {
                        self.mark = registered.mark;
                    }
                }
                self.epoch = registered.epoch;
                if let Some(session) = &mut self.session {
                    session.registered = true;
                }
                self.keep()?;
            }
            Some(W::Act(act)) => self.act(act)?,
            Some(W::Ask(ask)) => {
                let Some(key) = ask.key else { return Ok(()) };
                let id = name_of(&key);
                let asked_of_nothing = !self.actions.contains_key(&id);
                if asked_of_nothing {
                    // A promise: this sending will not start.
                    let promise = (ask.retry, Kept::NotStarted(Why::Unspecified));
                    self.actions.insert(id, promise);
                    self.keep()?;
                }
                self.report(id)?;
                if asked_of_nothing && self.is(Broken::BreaksItsPromise) {
                    self.actions.remove(&id);
                }
            }
            Some(W::Settle(settle)) if !self.is(Broken::IgnoresSettle) => {
                for key in &settle.keys {
                    self.actions.remove(&name_of(key));
                }
                self.keep()?;
            }
            Some(W::Stop(stop)) => self.stop(stop, lane)?,
            Some(_) => {}
            None => {
                if self.is(Broken::EndsOnUnknownWord) {
                    self.lose_session()?;
                }
            }
        }
        Ok(())
    }

    fn act(&mut self, act: Act) -> std::io::Result<()> {
        let (Some(key), Some(session)) = (&act.key, &self.session) else {
            return Ok(());
        };
        let id = name_of(key);
        let now_us = session.now_us + session.at.elapsed().as_micros() as u64;
        // A sending that was promised or begun is not begun again.
        if self.actions.get(&id).is_some_and(|(retry, kept)| {
            let again = self.is(Broken::RunsAgain) && matches!(kept, Kept::Ended { .. });
            *retry >= act.retry && !again
        }) {
            return self.report(id);
        }
        let glow = Glow::decode(act.arguments.as_slice()).ok().filter(|glow| {
            let all_known = glow.encode_to_vec() == act.arguments;
            (all_known || self.is(Broken::AnyArguments))
                && (1..=100).contains(&glow.level)
                && glow.for_ms <= 60_000
        });
        let open = self
            .actions
            .values()
            .filter(|(_, kept)| !matches!(kept, Kept::NotStarted(_)))
            .count();
        // Still coming up when the first action of all comes, however late that is.
        let coming_up = self.is(Broken::ReadyTooSoon) && self.actions.is_empty();
        let refusal = if coming_up {
            Some(Why::Away)
        } else if self.early.get(&id) == Some(&act.retry) {
            Some(Why::StoppedBefore)
        } else if act.device != LAMP {
            Some(Why::NoDevice)
        } else if act.r#type != kind::GLOW {
            Some(Why::NoType)
        } else if act.epoch < self.epoch && !self.is(Broken::AnyEpoch) {
            Some(Why::OldEpoch)
        } else if act.start_before_us != 0 && now_us > act.start_before_us {
            Some(Why::Late)
        } else if open >= MOST_OPEN as usize {
            Some(Why::Busy)
        } else if glow.is_none() {
            Some(Why::Invalid)
        } else {
            None
        };
        let kept = match (refusal, glow) {
            (None, Some(glow)) => Kept::Running {
                until: Instant::now() + Duration::from_millis(glow.for_ms.into()),
            },
            (why, _) => Kept::NotStarted(why.unwrap_or(Why::Invalid)),
        };
        if refusal == Some(Why::Busy) && self.is(Broken::DropsEndsWhenFull) {
            self.actions
                .retain(|_, (_, kept)| !matches!(kept, Kept::Ended { .. }));
        }
        self.actions.insert(id, (act.retry, kept));
        self.keep()?;
        // The end of a glow that takes no time is said by the next tick.
        match kept {
            Kept::Running { until } if until <= Instant::now() => Ok(()),
            _ => self.report(id),
        }
    }

    fn stop(&mut self, stop: Stop, lane: Lane) -> std::io::Result<()> {
        match stop.what {
            Some(stop::What::One(one)) => {
                let Some(key) = one.key else { return Ok(()) };
                let id = name_of(&key);
                if self.is(Broken::IgnoresStop) {
                    return Ok(());
                }
                let remembers = !self.is(Broken::ForgetsEarlyStop);
                match self.actions.get_mut(&id) {
                    Some((_, kept @ Kept::Running { .. })) => {
                        *kept = Kept::Ended {
                            outcome: Outcome::Stopped,
                            why: Why::Stopped,
                        };
                        self.keep()?;
                        self.report(id)?;
                    }
                    Some(_) => {}
                    None if lane == Lane::Urgent && remembers => {
                        self.early.insert(id, one.retry);
                    }
                    None => {}
                }
                // The second one, behind all that was sent before it.
                if lane == Lane::Sure {
                    self.early.remove(&id);
                }
                Ok(())
            }
            // A release, a halt, and what is not known, which is a halt.
            what => {
                let why = match what {
                    Some(stop::What::Release(_)) => Why::Stopped,
                    _ => Why::Halt,
                };
                self.epoch = self.epoch.max(stop.epoch);
                self.stop_all(why)?;
                if self.is(Broken::NoStopped) {
                    return Ok(());
                }
                self.say(W::Stopped(Stopped {
                    epoch: stop.epoch,
                    ..Stopped::default()
                }))
            }
        }
    }
}
