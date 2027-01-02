//! The suite as the core of a body: it says the core's words, and hears the part's.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::{Addition, Alive, Hello, Register, Registered};

use crate::check::{Failure, Outcome, ensure};
use crate::subject::{Running, Subject};
use crate::way::{Heard, Lane, Way};

/// How long a check waits for a word that has to come.
pub const PATIENCE: Duration = Duration::from_secs(10);
/// The largest word that this core takes: the smallest that a side may say.
pub const LARGEST: u32 = 256;
/// The part is lost to this core when it says nothing for this long.
pub const LOST_AFTER: Duration = Duration::from_millis(1_500);

/// A started program, and what this core knows of it.
pub struct Core {
    /// The way to it.
    pub way: Way,
    /// Of the last Hello of the part.
    pub part: Hello,
    /// Sends `Alive` while it waits, as a core does. A check of a lost core turns it off.
    pub speaks: bool,
    /// Of the last session.
    pub session: u32,
    /// The largest word that it says it takes.
    pub max_word: u32,
    /// Bytes of pieces that it has room for. With some, it can have what goes in pieces.
    pub room: u32,
    began: Instant,
    said: Instant,
    _running: Running,
}

impl Core {
    /// Starts the program and says nothing yet.
    pub fn start(subject: &Subject, folder: &Path) -> Result<Self, Failure> {
        let (running, way) = subject.start(folder)?;
        Ok(Self::with(running, way))
    }

    /// Takes a program that was started, and says nothing yet.
    pub fn with(running: Running, way: Way) -> Self {
        Self {
            way,
            part: Hello::default(),
            speaks: false,
            session: 0,
            max_word: LARGEST,
            room: 0,
            began: Instant::now(),
            said: Instant::now(),
            _running: running,
        }
    }

    /// Closes the way, and says whether the program ends by itself within this time.
    pub fn leave(self, within: Duration) -> bool {
        let Self {
            way, mut _running, ..
        } = self;
        drop(way);
        _running.ends(within)
    }

    /// Microseconds of this core's run.
    pub fn now_us(&self) -> u64 {
        u64::try_from(self.began.elapsed().as_micros())
            .unwrap_or(u64::MAX)
            .max(1)
    }

    /// Says a word on the sure stream.
    pub fn say(&mut self, word: W) -> Outcome {
        self.say_on(Lane::Sure, word)
    }

    /// Says a word.
    pub fn say_on(&mut self, lane: Lane, word: W) -> Outcome {
        self.way.send(lane, word)?;
        self.said = Instant::now();
        Ok(())
    }

    /// The next word that the part says before this moment, `Alive` too.
    pub fn next(&mut self, until: Instant) -> Result<Option<Heard>, Failure> {
        loop {
            let every = Duration::from_millis(u64::from(self.part.lost_after_ms.max(100))) / 4;
            if self.speaks && self.said.elapsed() >= every {
                let now_us = self.now_us();
                self.say(W::Alive(Alive { now_us }))?;
            }
            let left = until.saturating_duration_since(Instant::now());
            match self.way.receive(left.min(Duration::from_millis(10))) {
                Ok(Some(heard)) => return Ok(Some(heard)),
                Ok(None) if left.is_zero() => return Ok(None),
                Ok(None) => {}
                Err(_) => return Err("the program closed its way".into()),
            }
        }
    }

    /// The first word that `pick` takes, and what it made of it. Others are passed over.
    pub fn until<T>(
        &mut self,
        what: &str,
        mut pick: impl FnMut(W) -> Option<T>,
    ) -> Result<T, Failure> {
        let until = Instant::now() + PATIENCE;
        while let Some(heard) = self.next(until)? {
            if let Some(found) = heard.word.and_then(&mut pick) {
                return Ok(found);
            }
        }
        Err(Failure(format!("no {what} within {PATIENCE:?}")))
    }

    /// No word that `is` takes comes within this time.
    pub fn nothing(&mut self, what: &str, time: Duration, is: impl Fn(&W) -> bool) -> Outcome {
        let until = Instant::now() + time;
        while let Some(heard) = self.next(until)? {
            ensure(
                !heard.word.as_ref().is_some_and(&is),
                format!("{what}: {:?}", heard.word),
            )?;
        }
        Ok(())
    }

    /// Waits for a Hello of the part.
    pub fn heard_hello(&mut self) -> Result<(), Failure> {
        self.part = self.until("Hello", |word| match word {
            W::Hello(hello) => Some(hello),
            _ => None,
        })?;
        Ok(())
    }

    /// Answers the part's Hello, which opens a session.
    pub fn answer_hello(&mut self, origin: u64) -> Outcome {
        self.session += 1;
        self.speaks = true;
        let now_us = self.now_us();
        let can = match self.room {
            0 => Vec::new(),
            _ => vec![Addition::Flow.into(), Addition::Erase.into()],
        };
        self.say(W::Hello(Hello {
            can,
            room: self.room,
            versions: vec![1],
            session: self.session,
            max_word: self.max_word,
            lost_after_ms: u32::try_from(LOST_AFTER.as_millis())?,
            now_us,
            run: 1,
            origin,
            ..Hello::default()
        }))
    }

    /// A Register batch of the part, as one.
    pub fn heard_register(&mut self) -> Result<Register, Failure> {
        let mut batch = self.until("Register", |word| match word {
            W::Register(register) => Some(register),
            _ => None,
        })?;
        while batch.more {
            let next = self.until("the rest of Register", |word| match word {
                W::Register(register) => Some(register),
                _ => None,
            })?;
            batch.devices.extend(next.devices);
            batch.more = next.more;
        }
        Ok(batch)
    }

    /// Takes a batch under this mark.
    pub fn take(&mut self, batch: &Register, mark: u64, epoch: u32) -> Outcome {
        let unit = batch.unit.as_ref().map_or(0, |unit| unit.number);
        self.say(W::Registered(Registered {
            unit,
            mark,
            epoch,
            taken: true,
            ..Registered::default()
        }))
    }
}
