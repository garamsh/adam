//! Before a unit of a part is registered, who runs the core is asked, where the spec says so of the part.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use adam_link::{Device, Reach, RegisterWhy, Unit};

use crate::devices::{MOST_SAID, MOST_UNITS, said};
use crate::links::Breach;
use crate::waits::ADMITTED_US;
use crate::{Core, LinkId, Out};

/// Most batches of a unit that wait for the answer.
const MOST_BATCHES: usize = 16;
/// Most devices in all of them.
const MOST_DEVICES: usize = 256;

/// A unit that is not registered yet, since the answer is not there.
pub struct Asking {
    question: u64,
    link: LinkId,
    /// Name of the unit in the body.
    unit: String,
    until_us: u64,
    /// What it said, in order.
    batches: Vec<(Unit, Vec<Device>)>,
}

impl Core {
    /// The answer to an [`Out::MayRegister`]. With `Err` the unit is refused, and the part hears the sentence. True:
    /// the unit is registered now. False: it is not, also when it was allowed, since its session is over, the time
    /// was, or something else of it is not right.
    pub fn may_register(&mut self, question: u64, answer: Result<(), String>) -> bool {
        let Some(at) = self.asking.iter().position(|one| one.question == question) else {
            return false;
        };
        let asking = self.asking.remove(at);
        match answer {
            Err(text) => {
                self.refuse_unit(&asking, &text);
                false
            }
            Ok(()) => {
                for (unit, devices) in asking.batches {
                    self.take_or_refuse(asking.link, unit, devices);
                }
                self.link_of(&asking.unit) == Some(asking.link)
            }
        }
    }

    /// Takes a batch, or asks first. None of it is there for anybody before the answer.
    pub(crate) fn ask_or_take(
        &mut self,
        link: LinkId,
        mut unit: Unit,
        devices: Vec<Device>,
    ) -> Result<(), Breach> {
        let Some(part) = self.links.get(&link).map(|to| &to.part) else {
            return Ok(());
        };
        let is_known = self.unit_name(&part.name, &unit.name).is_some_and(|name| {
            let known = self.units.get(&name);
            let mut waiting = self.asking.iter();
            known.is_some_and(|known| known.at.is_some())
                || waiting.any(|one| one.link == link && one.unit == name)
        });
        // One that is known and does not say it acts where it did.
        if part.reach != Reach::Unspecified && !(is_known && unit.reach == 0) {
            unit.reach = wider(unit.reach(), part.reach).into();
        }
        // A name that is not allowed is refused at once.
        let name = self.unit_name(&part.name, &unit.name);
        let Some(name) = name.filter(|_| part.asks_to_register) else {
            self.take_or_refuse(link, unit, devices);
            return Ok(());
        };
        if let Some(known) = self.units.get(&name).filter(|known| known.at.is_some()) {
            if unit.reach != 0 && unit.reach() != known.reach() {
                return Err("a unit says in its session that it acts somewhere else".into());
            }
            self.take_or_refuse(link, unit, devices);
            return Ok(());
        }
        let waiting = self.asking.iter().filter(|one| one.link == link);
        let waiting = waiting.flat_map(|one| &one.batches);
        let all: usize = waiting.map(|(_, devices)| said(devices)).sum();
        let is_too_much = all + said(&devices) > MOST_SAID;
        let mut waiting = self.asking.iter_mut();
        if let Some(asking) = waiting.find(|one| one.link == link && one.unit == name) {
            let count: usize = asking
                .batches
                .iter()
                .map(|(_, devices)| devices.len())
                .sum();
            if asking.batches.len() == MOST_BATCHES
                || count + devices.len() > MOST_DEVICES
                || is_too_much
            {
                return Err("a unit says more than waits for its registration".into());
            }
            let first = asking.batches.first().map(|(first, _)| first.reach());
            if unit.reach != 0 && first != Some(unit.reach()) {
                return Err("a unit says in its session that it acts somewhere else".into());
            }
            asking.batches.push((unit, devices));
            return Ok(());
        }
        let here = self.units.values();
        let here = here.filter(|unit| unit.at.is_some_and(|at| at.link == link));
        let waiting = self.asking.iter().filter(|one| one.link == link);
        if here.count() + waiting.count() >= MOST_UNITS || is_too_much {
            let text = "more units than the core holds, with those that wait for an answer";
            self.note_refused(link, name, text);
            self.refuse_batch(link, unit.number, RegisterWhy::TooMany, text);
            return Ok(());
        }
        self.last_question += 1;
        let question = self.last_question;
        self.out.push(Out::MayRegister {
            question,
            link,
            unit: name.clone(),
            reach: wider(unit.reach(), Reach::InBox),
        });
        self.asking.push(Asking {
            question,
            link,
            unit: name,
            until_us: self.now.us + ADMITTED_US,
            batches: Vec::from([(unit, devices)]),
        });
        Ok(())
    }

    fn refuse_unit(&mut self, asking: &Asking, text: &str) {
        self.note_refused(asking.link, asking.unit.clone(), text);
        if let Some((unit, _)) = asking.batches.first() {
            self.refuse_batch(asking.link, unit.number, RegisterWhy::Reach, text);
        }
    }

    /// Whom nobody answered in time is not registered.
    pub(crate) fn tick_asking(&mut self) {
        let now_us = self.now.us;
        let late = self.asking.extract_if(.., |one| now_us > one.until_us);
        for asking in late.collect::<Vec<_>>() {
            self.refuse_unit(&asking, "nobody said in time that it may act there");
        }
    }

    /// The session is over, and with it what it asked for.
    pub(crate) fn asks_no_more(&mut self, link: LinkId) {
        self.asking.retain(|one| one.link != link);
        self.refused.retain(|_, (of, _)| *of != link);
    }

    /// The name of a unit in the body. None: the part may not give it that name.
    pub(crate) fn unit_name(&self, part: &str, own: &str) -> Option<String> {
        match own {
            "" => Some(part.to_string()),
            own => crate::devices::is_name(own).then(|| alloc::format!("{part}/{own}")),
        }
    }
}

/// What is not said counts as the widest.
fn wider(one: Reach, other: Reach) -> Reach {
    match (one, other) {
        (Reach::Unspecified, _) | (_, Reach::Unspecified) => Reach::ThisMachine,
        (Reach::InBox, other) => other,
        (one, Reach::InBox) => one,
        (Reach::Elsewhere, Reach::Elsewhere) => Reach::Elsewhere,
        _ => Reach::ThisMachine,
    }
}
