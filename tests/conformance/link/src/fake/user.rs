//! A using side that holds a lamp of `never.seen/lamp/v1` and does what the lamp asks for.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::kind::{self, Asked, Glow};
use crate::way::{Lane, Way};

/// The core is lost to it when it says nothing for this long.
const LOST_AFTER: Duration = Duration::from_millis(1_000);
/// How often it says Hello until it is answered.
const HELLO_EVERY: Duration = Duration::from_millis(1_000);

/// The one rule that it breaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Broken {
    /// It answers for a unit before the core has answered its Hello.
    SpeaksBeforeAnswer,
    /// It says Hello once.
    HelloOnce,
    /// Its answers carry a text that the core does not take.
    LongWord,
    /// It says nothing when it has nothing to say.
    Silent,
    /// It does not see that the core is gone.
    DeafToLoss,
    /// It does not answer for a unit.
    NoRegistered,
    /// It acts with an epoch that it made up.
    AnyEpoch,
    /// It numbers each action the same.
    SameNumber,
    /// It keeps the origin of its first session.
    KeepsOrigin,
    /// It sends again what nobody can tell of.
    SendsAgain,
    /// It settles an action that runs.
    SettlesEarly,
    /// It ends the session on a word that it does not know.
    EndsOnUnknownWord,
    /// It does not settle.
    NeverSettles,
    /// It settles an end the first time only.
    SettlesOnce,
}

impl Broken {
    /// All of them with their names.
    pub const ALL: [(&'static str, Self); 14] = [
        ("speaks-before-answer", Self::SpeaksBeforeAnswer),
        ("hello-once", Self::HelloOnce),
        ("long-word", Self::LongWord),
        ("silent", Self::Silent),
        ("deaf-to-loss", Self::DeafToLoss),
        ("no-registered", Self::NoRegistered),
        ("any-epoch", Self::AnyEpoch),
        ("same-number", Self::SameNumber),
        ("keeps-origin", Self::KeepsOrigin),
        ("sends-again", Self::SendsAgain),
        ("settles-early", Self::SettlesEarly),
        ("ends-on-unknown-word", Self::EndsOnUnknownWord),
        ("never-settles", Self::NeverSettles),
        ("settles-once", Self::SettlesOnce),
    ];
}

struct Session {
    lost_after: Duration,
    origin: u64,
}

struct User {
    way: Way,
    broken: Option<Broken>,
    session: Option<Session>,
    first_origin: Option<u64>,
    /// Epochs of the lamps, by their numbers.
    lamps: BTreeMap<u32, u32>,
    /// Actions of this session without an end, by their numbers.
    open: BTreeMap<u64, Act>,
    next: u64,
    heard: Instant,
    said: Instant,
    greeted: Option<Instant>,
}

/// Runs on this way until the other side closes it.
pub fn run(mut way: Way, broken: Option<Broken>) -> std::io::Result<()> {
    way.never_wait()?;
    let mut user = User {
        way,
        broken,
        session: None,
        first_origin: None,
        lamps: BTreeMap::new(),
        open: BTreeMap::new(),
        next: 0,
        heard: Instant::now(),
        said: Instant::now(),
        greeted: None,
    };
    loop {
        user.tick()?;
        match user.way.receive(Duration::from_millis(5)) {
            Ok(Some(heard)) => {
                user.heard = Instant::now();
                user.hear(heard.word)?;
            }
            Ok(None) => {}
            Err(_) => return Ok(()),
        }
    }
}

impl User {
    fn is(&self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    fn say(&mut self, word: W) -> std::io::Result<()> {
        self.said = Instant::now();
        self.way.send(Lane::Sure, word)
    }

    fn lose_session(&mut self) {
        self.session = None;
        self.lamps.clear();
        self.open.clear();
        self.greeted = None;
    }

    fn registered(&mut self, unit: u32) -> std::io::Result<()> {
        let text = match self.is(Broken::LongWord) {
            true => "x".repeat(400),
            false => String::new(),
        };
        self.say(W::Registered(Registered {
            unit,
            taken: true,
            text,
            ..Registered::default()
        }))
    }

    fn tick(&mut self) -> std::io::Result<()> {
        if self.session.is_some()
            && self.heard.elapsed() > LOST_AFTER
            && !self.is(Broken::DeafToLoss)
        {
            self.lose_session();
        }
        match &self.session {
            None => {
                let due = match self.greeted {
                    None => true,
                    Some(at) => at.elapsed() >= HELLO_EVERY && !self.is(Broken::HelloOnce),
                };
                if due {
                    self.greeted = Some(Instant::now());
                    self.say(W::Hello(Hello {
                        versions: vec![1],
                        uses: vec![Use {
                            kind: kind::NAME.into(),
                            holds: true,
                            ..Use::default()
                        }],
                        max_word: 1_024,
                        lost_after_ms: LOST_AFTER.as_millis() as u32,
                        program: "never.seen user".into(),
                        ..Hello::default()
                    }))?;
                    if self.is(Broken::SpeaksBeforeAnswer) {
                        self.registered(0)?;
                    }
                }
            }
            Some(session) => {
                if self.said.elapsed() >= session.lost_after / 4 && !self.is(Broken::Silent) {
                    self.say(W::Alive(Alive::default()))?;
                }
            }
        }
        Ok(())
    }

    fn hear(&mut self, word: Option<W>) -> std::io::Result<()> {
        match word {
            Some(W::Hello(hello)) => {
                self.lose_session();
                let first = *self.first_origin.get_or_insert(hello.origin);
                self.session = Some(Session {
                    lost_after: Duration::from_millis(hello.lost_after_ms.into()),
                    origin: match self.is(Broken::KeepsOrigin) {
                        true => first,
                        false => hello.origin,
                    },
                });
            }
            Some(W::Register(register)) => {
                for device in &register.devices {
                    if device.kind.as_ref().is_some_and(|k| k.name == kind::NAME) {
                        self.lamps.insert(device.number, device.epoch);
                    }
                }
                let unit = register.unit.map_or(0, |unit| unit.number);
                if !register.more && !self.is(Broken::NoRegistered) {
                    self.registered(unit)?;
                }
            }
            Some(W::Event(event)) if event.stream == kind::ASKED => {
                let (Some(session), Some(epoch)) = (&self.session, self.lamps.get(&event.device))
                else {
                    return Ok(());
                };
                let Ok(asked) = Asked::decode(event.data.as_slice()) else {
                    return Ok(());
                };
                self.next += 1;
                let number = match self.is(Broken::SameNumber) {
                    true => 1,
                    false => self.next,
                };
                let act = Act {
                    device: event.device,
                    r#type: kind::GLOW,
                    key: Some(Key {
                        origin: session.origin,
                        number,
                    }),
                    arguments: Glow {
                        level: asked.level,
                        for_ms: asked.for_ms,
                    }
                    .encode_to_vec(),
                    seen_us: event.at_us,
                    epoch: match self.is(Broken::AnyEpoch) {
                        true => 0,
                        false => *epoch,
                    },
                    ..Act::default()
                };
                self.open.insert(number, act.clone());
                self.say(W::Act(act))?;
            }
            Some(W::Report(report)) => {
                let Some(key) = report.key else { return Ok(()) };
                match report.what {
                    Some(report::What::Running(_)) if self.is(Broken::SettlesEarly) => {
                        self.say(W::Settle(Settle { keys: vec![key] }))?;
                    }
                    Some(report::What::Ended(end)) => {
                        let act = self.open.remove(&key.number);
                        let first = act.is_some();
                        if !(self.is(Broken::NeverSettles)
                            || self.is(Broken::SettlesOnce) && !first)
                        {
                            self.say(W::Settle(Settle { keys: vec![key] }))?;
                        }
                        if let Some(act) = act
                            && end.outcome() == Outcome::Unspecified
                            && self.is(Broken::SendsAgain)
                        {
                            self.say(W::Act(act))?;
                        }
                    }
                    Some(report::What::NotStarted(_)) => {
                        self.open.remove(&key.number);
                    }
                    _ => {}
                }
            }
            Some(_) => {}
            None => {
                if self.is(Broken::EndsOnUnknownWord) {
                    self.lose_session();
                }
            }
        }
        Ok(())
    }
}
