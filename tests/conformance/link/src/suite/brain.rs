//! What the suites of the common kinds share: a core that has taken the unit of the part, and that keeps
//! all that the part says of the actions it sends.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::report::What;
use adam_link::word::Word as W;
use adam_link::{
    Act, Ask, Ended, Erase, Key, Outcome as Outcome_, Piece, Reached, Register, Stop, StopOne,
    Stopped,
};

use crate::check::{Failure, Outcome, ensure};
use crate::launcher::Launcher;
use crate::part::Part;
use crate::play::{Core, PATIENCE};
use crate::way::Lane;

/// The `Key.origin` of the actions of this core's conversation.
pub const ORIGIN: u64 = 99;
const MARK: u64 = 11;
const LARGEST: u32 = 1 << 20;

/// A part with its unit registered.
pub struct Brain {
    /// Its launcher. A part that runs what it does itself does not use it.
    pub launcher: Launcher,
    /// The core that it talks to.
    pub core: Core,
    /// The registration that it made last.
    pub registered: Register,
    /// The epoch of the halts so far.
    pub epoch: u32,
    /// What came of each action, by its number.
    pub reports: Vec<(u64, What)>,
    /// The bytes that came in pieces of each action, by where they belong.
    pub pieces: BTreeMap<u64, BTreeMap<u64, Vec<u8>>>,
    /// How far the part has taken what was sent to each action.
    pub reached: BTreeMap<u64, u64>,
    /// Whether it says that it has taken what an action gave.
    pub takes: bool,
    /// The answers to halts and releases.
    pub stopped: Vec<Stopped>,
    /// The origins whose erasure was answered.
    pub erased: Vec<u64>,
}

/// The key of the action of this number.
pub fn key(number: u64) -> Key {
    Key {
        origin: ORIGIN,
        number,
    }
}

impl Brain {
    /// Starts the part and takes its unit.
    pub fn meet(part: &Part, folder: &Path) -> Result<Self, Failure> {
        let launcher = Launcher::serve(folder)?;
        let mut core = part.start(folder, &[("boxes", launcher.socket())])?;
        core.max_word = LARGEST;
        core.room = LARGEST;
        let mut brain = Self {
            launcher,
            core,
            registered: Register::default(),
            epoch: 1,
            reports: Vec::new(),
            pieces: BTreeMap::new(),
            reached: BTreeMap::new(),
            takes: true,
            stopped: Vec::new(),
            erased: Vec::new(),
        };
        brain.join()?;
        Ok(brain)
    }

    fn join(&mut self) -> Outcome {
        self.core.heard_hello()?;
        self.core.answer_hello(ORIGIN)?;
        self.registered = self.core.heard_register()?;
        self.core.take(&self.registered, MARK, self.epoch)
    }

    /// Says nothing until the part has let the session go and says Hello again, and opens the next one.
    pub fn lose(&mut self) -> Outcome {
        self.lose_for(Duration::ZERO)
    }

    /// The same, and stays away this much longer.
    pub fn lose_for(&mut self, longer: Duration) -> Outcome {
        self.core.speaks = false;
        self.core.heard_hello()?;
        std::thread::sleep(longer);
        self.core.answer_hello(ORIGIN)?;
        self.registered = self.core.heard_register()?;
        self.core.take(&self.registered, MARK, self.epoch)
    }

    /// The number that the part gave its device of this kind.
    pub fn device(&self, kind: &str) -> Result<u32, Failure> {
        let found = self.registered.devices.iter().find(|device| {
            let of = device.kind.as_ref();
            of.is_some_and(|of| of.name == kind)
        });
        let found = found.map(|device| device.number);
        found.ok_or_else(|| Failure(format!("it registers no device of {kind}")))
    }

    /// How far beyond what was taken a piece to this device may end.
    pub fn max_ahead(&self, device: u32) -> u64 {
        let found = self.registered.devices.iter().find(|d| d.number == device);
        let limits = found.and_then(|device| device.limits.as_ref());
        limits.map_or(0, |limits| limits.max_ahead.into())
    }

    /// Sends a piece of what the action of this number takes.
    pub fn piece(&mut self, number: u64, position: u64, data: &[u8], last: bool) -> Outcome {
        self.core.say(W::Piece(Piece {
            key: Some(key(number)),
            position,
            data: data.to_vec(),
            last,
            ..Piece::default()
        }))
    }

    /// Sends the action of this number.
    pub fn act(
        &mut self,
        number: u64,
        retry: u32,
        (device, action): (u32, u32),
        arguments: Vec<u8>,
    ) -> Outcome {
        self.say_act(Act {
            device,
            r#type: action,
            key: Some(key(number)),
            retry,
            arguments,
            epoch: self.epoch,
            ..Act::default()
        })
    }

    /// Sends an action as it is given.
    pub fn say_act(&mut self, act: Act) -> Outcome {
        self.core.say(W::Act(act))
    }

    /// Asks what became of a sending, and for what it gave from this place on.
    pub fn ask(&mut self, number: u64, device: u32, from: u64) -> Outcome {
        self.core.say(W::Ask(Ask {
            key: Some(key(number)),
            retry: 0,
            device,
            from,
        }))
    }

    /// Stops one action.
    pub fn stop(&mut self, number: u64) -> Outcome {
        let one = StopOne {
            key: Some(key(number)),
            retry: 0,
        };
        self.urgent(adam_link::stop::What::One(one))
    }

    /// Says a stop of the current epoch on the urgent stream.
    pub fn urgent(&mut self, what: adam_link::stop::What) -> Outcome {
        let stop = Stop {
            what: Some(what),
            epoch: self.epoch,
        };
        self.core.say_on(Lane::Urgent, W::Stop(stop))
    }

    /// Has the part erase all of the conversation of this origin.
    pub fn erase(&mut self, origin: u64) -> Outcome {
        let unit = self.registered.unit.as_ref().map_or(0, |unit| unit.number);
        self.core.say(W::Erase(Erase { unit, origin }))
    }

    /// Takes one word, if one comes before this moment.
    fn hear(&mut self, until: Instant) -> Result<bool, Failure> {
        let Some(heard) = self.core.next(until)? else {
            return Ok(false);
        };
        match heard.word {
            Some(W::Report(report)) => {
                if let (Some(key), Some(what)) = (report.key, report.what) {
                    self.reports.push((key.number, what));
                }
            }
            Some(W::Piece(piece)) => {
                let Some(key) = piece.key else {
                    return Ok(true);
                };
                let position = piece.position + piece.data.len() as u64;
                let of = self.pieces.entry(key.number).or_default();
                of.insert(piece.position, piece.data);
                if self.takes {
                    self.core.say(W::Reached(Reached {
                        key: Some(key),
                        retry: piece.retry,
                        position,
                    }))?;
                }
            }
            Some(W::Reached(reached)) => {
                if let Some(key) = reached.key {
                    let taken = self.reached.entry(key.number).or_default();
                    *taken = (*taken).max(reached.position);
                }
            }
            Some(W::Stopped(stopped)) => self.stopped.push(stopped),
            Some(W::Erased(erased)) => self.erased.push(erased.origin),
            _ => {}
        }
        Ok(true)
    }

    /// Hears until `find` finds something in all that was heard.
    pub fn until<T>(
        &mut self,
        what: &str,
        mut find: impl FnMut(&Self) -> Option<T>,
    ) -> Result<T, Failure> {
        let until = Instant::now() + PATIENCE;
        loop {
            if let Some(found) = find(self) {
                return Ok(found);
            }
            if !self.hear(until)? {
                return Err(Failure(format!(
                    "no {what} within {PATIENCE:?}; heard {:?}",
                    self.reports
                )));
            }
        }
    }

    /// Hears for this long.
    pub fn listen(&mut self, time: Duration) -> Outcome {
        let until = Instant::now() + time;
        while self.hear(until)? {}
        Ok(())
    }

    /// Hears until the action has ended.
    pub fn end(&mut self, number: u64) -> Result<Ended, Failure> {
        self.until("end", |brain| brain.ended(number))
    }

    /// The end of an action, if it was heard.
    pub fn ended(&self, number: u64) -> Option<Ended> {
        self.reports.iter().find_map(|(of, what)| match what {
            What::Ended(ended) if *of == number => Some(ended.clone()),
            _ => None,
        })
    }

    /// Whether the action was said to have not started, or to have failed without running.
    pub fn refused(&self, number: u64) -> bool {
        self.reports.iter().any(|(of, what)| {
            let not = match what {
                What::NotStarted(_) => true,
                What::Ended(ended) => ended.outcome() == Outcome_::Failed,
                _ => false,
            };
            *of == number && not
        })
    }

    /// Hears until the action is said to run.
    pub fn running(&mut self, number: u64) -> Outcome {
        self.until("Running", |brain| {
            let runs = |(of, what): &(u64, What)| *of == number && matches!(what, What::Running(_));
            brain.reports.iter().any(runs).then_some(())
        })
    }

    /// The bytes that an action gave in pieces, from the first that was heard on.
    pub fn given(&self, number: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut at = None;
        for (position, data) in self.pieces.get(&number).into_iter().flatten() {
            let from = *at.get_or_insert(*position);
            let skip = usize::try_from(from.saturating_sub(*position)).unwrap_or(usize::MAX);
            bytes.extend(data.iter().skip(skip));
            at = Some(from.max(position + data.len() as u64));
        }
        bytes
    }

    /// Hears until the action has given these bytes among others.
    pub fn gives(&mut self, number: u64, expected: &str) -> Outcome {
        self.until(&format!("{expected:?} in pieces"), |brain| {
            let given = brain.given(number);
            String::from_utf8_lossy(&given)
                .contains(expected)
                .then_some(())
        })
    }

    /// No end of this action has been heard.
    pub fn goes_on(&self, number: u64) -> Outcome {
        let ended = self.ended(number);
        ensure(ended.is_none(), format!("it has ended: {ended:?}"))
    }
}
