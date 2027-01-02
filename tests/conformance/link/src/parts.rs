//! The suite as the parts of a body: a room that gives a lamp of `never.seen/lamp/v1`, and a mind that holds
//! it. The core under test has a way to each, names the first `room` and the second `mind`, and lets the mind
//! halt the body.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::check::{Failure, Outcome, ensure};
use crate::kind;
use crate::play::PATIENCE;
use crate::subject::{Running, Subject};
use crate::way::{Heard, Lane, Way};

/// The part is lost to the core when it says nothing for this long, as its `Hello` says.
const LOST_AFTER_MS: u32 = 2_000;

/// Which of the two.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Who {
    /// It gives the lamp.
    Room,
    /// It uses it.
    Mind,
}

/// One part, as the suite plays it.
pub struct Side {
    /// The way to the core.
    pub way: Way,
    /// Of the core's last Hello. Default: there is no session.
    pub core: Hello,
    /// Sends `Alive` while the suite waits. A check of a lost part turns it off.
    pub speaks: bool,
    said: Instant,
}

/// A started core and the two parts.
pub struct Parts {
    /// Gives the lamp.
    pub room: Side,
    /// Uses it.
    pub mind: Side,
    _running: Running,
}

impl Parts {
    /// Starts the core and says nothing yet.
    pub fn start(subject: &Subject, folder: &Path) -> Result<Self, Failure> {
        let (running, [room, mind]) = subject.start_ways(folder)?;
        let side = |way| Side {
            way,
            core: Hello::default(),
            speaks: false,
            said: Instant::now(),
        };
        Ok(Self {
            room: side(room),
            mind: side(mind),
            _running: running,
        })
    }

    /// The side of one of them.
    pub fn side(&mut self, who: Who) -> &mut Side {
        match who {
            Who::Room => &mut self.room,
            Who::Mind => &mut self.mind,
        }
    }

    /// Says a word on the sure stream.
    pub fn say(&mut self, who: Who, word: W) -> Outcome {
        self.say_on(who, Lane::Sure, word)
    }

    /// Says a word.
    pub fn say_on(&mut self, who: Who, lane: Lane, word: W) -> Outcome {
        let side = self.side(who);
        side.way.send(lane, word)?;
        side.said = Instant::now();
        Ok(())
    }

    /// What both have to say by themselves.
    fn stay(&mut self) -> Outcome {
        for who in [Who::Room, Who::Mind] {
            let side = self.side(who);
            let every = Duration::from_millis(u64::from(LOST_AFTER_MS / 4));
            if side.speaks && side.said.elapsed() >= every {
                self.say(who, W::Alive(Alive::default()))?;
            }
        }
        Ok(())
    }

    /// The next word that the core says to one of them before this moment, `Alive` too.
    pub fn next(&mut self, who: Who, until: Instant) -> Result<Option<Heard>, Failure> {
        loop {
            self.stay()?;
            let left = until.saturating_duration_since(Instant::now());
            let way = &mut self.side(who).way;
            match way.receive(left.min(Duration::from_millis(10))) {
                Ok(Some(heard)) => return Ok(Some(heard)),
                Ok(None) if left.is_zero() => return Ok(None),
                Ok(None) => {}
                Err(_) => return Err("the core closed a way".into()),
            }
        }
    }

    /// The first word to one of them that `pick` takes, and what it made of it. Others are passed over.
    pub fn until<T>(
        &mut self,
        who: Who,
        what: &str,
        mut pick: impl FnMut(W) -> Option<T>,
    ) -> Result<T, Failure> {
        let until = Instant::now() + PATIENCE;
        while let Some(heard) = self.next(who, until)? {
            if let Some(found) = heard.word.and_then(&mut pick) {
                return Ok(found);
            }
        }
        Err(Failure(format!("no {what} to {who:?} within {PATIENCE:?}")))
    }

    /// No word to one of them that `is` takes comes within this time.
    pub fn nothing(
        &mut self,
        who: Who,
        what: &str,
        time: Duration,
        is: impl Fn(&W) -> bool,
    ) -> Outcome {
        let until = Instant::now() + time;
        while let Some(heard) = self.next(who, until)? {
            ensure(
                !heard.word.as_ref().is_some_and(&is),
                format!("{what}: {:?}", heard.word),
            )?;
        }
        Ok(())
    }

    /// Says Hello and waits for the answer, which opens a session.
    pub fn greet(&mut self, who: Who) -> Outcome {
        let uses = match who {
            Who::Room => Vec::new(),
            Who::Mind => vec![Use {
                kind: kind::NAME.into(),
                holds: true,
                ..Use::default()
            }],
        };
        self.side(who).speaks = false;
        self.say(
            who,
            W::Hello(Hello {
                versions: vec![1],
                uses,
                can: match who {
                    Who::Room => vec![Addition::Kinds.into()],
                    // It remembers, since a core tells only such a part that all was sent.
                    Who::Mind => vec![Addition::Memory.into()],
                },
                max_word: match who {
                    Who::Room => 4_096,
                    Who::Mind => 65_536,
                },
                lost_after_ms: LOST_AFTER_MS,
                program: "never.seen suite".into(),
                ..Hello::default()
            }),
        )?;
        let hello = self.until(who, "Hello", |word| match word {
            W::Hello(hello) => Some(hello),
            _ => None,
        })?;
        let side = self.side(who);
        side.core = hello;
        side.speaks = true;
        Ok(())
    }

    /// The room registers its lamp, with the package of the kind when the core asks for it. The number that
    /// the core gave as the mark and the epoch.
    pub fn register(&mut self, mark: u64) -> Result<Registered, Failure> {
        self.register_lamps(mark, &[(LAMP, "lamp")])
    }

    /// As [`Parts::register`], with more lamps than one, each under its number and its name.
    pub fn register_lamps(&mut self, mark: u64, of: &[(u32, &str)]) -> Result<Registered, Failure> {
        for brought in [false, true] {
            self.say(Who::Room, W::Register(lamps(mark, of)))?;
            let answer = self.until(Who::Room, "Registered", |word| match word {
                W::Registered(registered) => Some(registered),
                _ => None,
            })?;
            if answer.taken {
                return Ok(answer);
            }
            ensure(
                !brought && answer.why() == RegisterWhy::Kind,
                format!("the lamp was not taken: {answer:?}"),
            )?;
            self.say(
                Who::Room,
                W::Package(Package {
                    kind: Some(kind::version()),
                    data: kind::PACKAGE.to_vec(),
                    more: false,
                }),
            )?;
        }
        Err("the lamp was not taken".into())
    }

    /// The lamp as the core tells it to the mind, when it is ready.
    pub fn lamp(&mut self) -> Result<Device, Failure> {
        self.until(Who::Mind, "Register of a ready lamp", |word| match word {
            W::Register(register) => register.devices.into_iter().find(|device| {
                device.state() == DeviceState::Ready
                    && device.kind.as_ref().is_some_and(|k| k.name == kind::NAME)
            }),
            _ => None,
        })
    }
}

/// The number that the room gives its lamp.
pub const LAMP: u32 = 7;

fn lamps(mark: u64, of: &[(u32, &str)]) -> Register {
    let lamp = |&(number, name): &(u32, &str)| Device {
        number,
        name: name.into(),
        kind: Some(kind::version()),
        // A kind that came over a link gives no right, so the lamp has a guard like what moves.
        limits: Some(Limits {
            safe_within_ms: 10,
            max_open: 4,
            max_arguments: 64,
            dead_within_ms: 50,
            guard: Guard::DeviceTimeout.into(),
            ..Limits::default()
        }),
        state: DeviceState::Ready.into(),
        ..Device::default()
    };
    Register {
        unit: Some(Unit {
            mark,
            ..Unit::default()
        }),
        devices: of.iter().map(lamp).collect(),
        more: false,
    }
}
