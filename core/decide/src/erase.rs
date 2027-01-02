//! Forgetting all that a part remembers, and what things keep of its actions. One write begins it, and a core that
//! dies later goes on with it.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{ByeWhy, Erase, Erased, Outcome, Why};

use crate::memory::Memory;
use crate::waits::ERASE_AGAIN_US;
use crate::{ActionId, Core, Lane, LinkId, Lost, Record, Then, Ticket, ended};

/// What is still to be erased of a memory that is forgotten.
#[derive(Clone, PartialEq, Debug)]
pub struct Erasure {
    /// Name of the part.
    pub part: String,
    /// `Key.origin` of the actions.
    pub origin: u64,
    /// Names of the units that keep something of them, or may.
    pub units: Vec<String>,
}

/// An erasure that goes on.
pub struct Erasing {
    part: String,
    origin: u64,
    /// It is on the disk, so the units may hear of it.
    is_written: bool,
    /// The units that are left, with when each is told again.
    units: BTreeMap<String, u64>,
    /// Actions that a unit may forget once it is on the disk. Before, a core that dies knows them again.
    settles: Vec<(String, ActionId)>,
}

impl Erasing {
    pub fn settle_later(&mut self, unit: &str, id: ActionId) {
        let settle = (unit.to_string(), id);
        if !self.settles.contains(&settle) {
            self.settles.push(settle);
        }
    }

    fn begin(erasure: Erasure, is_written: bool) -> Self {
        Self {
            part: erasure.part,
            origin: erasure.origin,
            is_written,
            units: erasure.units.into_iter().map(|unit| (unit, 0)).collect(),
            settles: Vec::new(),
        }
    }
}

impl Core {
    /// Forgets the state of a part, what was said to it and its actions. Its session is over, and it begins anew
    /// as one that never ran. What still runs of it is stopped, and [`Core::left_to_erase`] says which units may
    /// still keep something. It is done when the ticket is written. None: the core keeps nothing of this part.
    pub fn forget(&mut self, part: &str) -> Option<Ticket> {
        if !self.memories.contains_key(part) {
            return None;
        }
        let to = self.links.iter().find(|(_, to)| to.part.name == part);
        if let Some(link) = to.map(|(link, _)| *link) {
            self.bye(
                link,
                ByeWhy::NoSession,
                "what it remembered is forgotten",
                0,
            );
            self.lost(link, Lost::Forgotten);
        }
        let origin = self.random();
        let known = self.memories.get_mut(part)?;
        let anew = known.anew(origin, u64::MAX);
        let before = core::mem::replace(known, anew);
        let memory = known.as_memory(part);
        let own = |id: &ActionId| before.is_of(id.origin);
        let open = self.open.iter().filter(|(id, _)| own(id));
        let mut units: BTreeSet<String> = open.clone().map(|(_, open)| open.unit.clone()).collect();
        let open: Vec<ActionId> = open.map(|(id, _)| *id).collect();
        units.extend(before.units.iter().cloned());
        units.retain(|unit| self.units.contains_key(unit));
        let erasure = Erasure {
            part: part.to_string(),
            origin: before.origin(),
            units: units.into_iter().collect(),
        };
        let then = Then::Forget(part.to_string(), erasure.origin, origin);
        self.erasing.push(Erasing::begin(erasure.clone(), false));
        let ticket = self.write(Record::Forget { memory, erasure }, then);
        for id in open {
            if self.mark_to_stop(id) {
                self.send_stop(id);
            }
        }
        for kept in before.ends.values() {
            self.settle_at(&kept.end.unit, kept.end.id);
        }
        Some(ticket)
    }

    /// The origin of the actions of a part and the number of its last input, where the core keeps anything of it.
    /// What [`Core::forget`] takes out of use is named so.
    #[must_use]
    pub fn kept_of(&self, part: &str) -> Option<(u64, u64)> {
        let known = self.memories.get(part)?;
        Some((known.origin(), known.last_input()))
    }

    /// A way leads to the unit.
    #[must_use]
    pub fn is_reached(&self, unit: &str) -> bool {
        self.units.get(unit).is_some_and(|unit| unit.at.is_some())
    }

    /// Units that may still keep something of actions of this part that are forgotten.
    pub fn left_to_erase(&self, part: &str) -> BTreeSet<&str> {
        let of_part = self.erasing.iter().filter(|erasing| erasing.part == part);
        of_part
            .flat_map(|erasing| erasing.units.keys().map(String::as_str))
            .collect()
    }

    /// That it is forgotten is on the disk.
    pub(crate) fn forget_written(&mut self, part: &str, before: u64, origin: u64) {
        let mut settles = Vec::new();
        for erasing in self.erasing.iter_mut().filter(|one| one.origin == before) {
            erasing.is_written = true;
            settles.append(&mut erasing.settles);
        }
        for (unit, id) in settles {
            self.settle_at(&unit, id);
        }
        self.tick_erasing();
        self.erasing
            .retain(|one| !one.is_written || !one.units.is_empty());
        self.memory_written(part, origin);
    }

    /// The actions of this origin are forgotten, and the disk does not hold that yet.
    pub(crate) fn forgets(&mut self, origin: u64) -> Option<&mut Erasing> {
        let mut all = self.erasing.iter_mut();
        all.find(|one| one.origin == origin && !one.is_written)
    }

    /// The part was forgotten once more since this memory was to be written, and whether its newer memory is on the
    /// disk. None: this is the newest.
    pub(crate) fn newer_memory(&self, memory: &Memory) -> Option<bool> {
        let known = self.memories.get(&memory.part)?;
        (known.origin() != memory.origin).then(|| known.is_written())
    }

    /// The unit is reached anew, so it is told at once.
    pub(crate) fn erase_now(&mut self, unit: &str) {
        for erasing in &mut self.erasing {
            if let Some(again_us) = erasing.units.get_mut(unit) {
                *again_us = 0;
            }
        }
        self.tick_erasing();
    }

    /// Tells each unit that has something to erase and is reached, when it is time.
    pub(crate) fn tick_erasing(&mut self) {
        let mut say = Vec::new();
        let mut done = Vec::new();
        for erasing in self.erasing.iter().filter(|erasing| erasing.is_written) {
            for (unit, again_us) in &erasing.units {
                let Some(at) = self.units.get(unit).and_then(|unit| unit.at) else {
                    continue;
                };
                let session = self.links.get(&at.link).and_then(|to| to.up.as_ref());
                let origin = erasing.origin;
                let runs = |(id, open): (&ActionId, &crate::actions::Open)| {
                    id.origin == origin && open.unit == *unit
                };
                match session.is_some_and(|session| session.can_erase) {
                    true if self.now.us >= *again_us => {
                        say.push((at.link, at.number, origin, unit.clone()));
                    }
                    // It keeps nothing of what is settled.
                    false if !self.open.iter().any(runs) => done.push((unit.clone(), origin)),
                    _ => {}
                }
            }
        }
        for (link, number, origin, unit) in say {
            let again_us = self.now.us + ERASE_AGAIN_US;
            for erasing in self.erasing.iter_mut().filter(|one| one.origin == origin) {
                erasing.units.insert(unit.clone(), again_us);
            }
            let erase = Erase {
                unit: number,
                origin,
            };
            self.send(link, Lane::Sure, W::Erase(erase));
        }
        for (unit, origin) in done {
            self.is_erased(&unit, origin);
        }
    }

    /// A device side says that nothing is left of it.
    pub(crate) fn erased(&mut self, link: LinkId, erased: &Erased) {
        let here = self.units.iter().find(|(_, unit)| {
            unit.at
                .is_some_and(|at| at.link == link && at.number == erased.unit)
        });
        let Some(unit) = here.map(|(name, _)| name.clone()) else {
            return;
        };
        let is_asked = |one: &Erasing| one.origin == erased.origin && one.units.contains_key(&unit);
        if !self.erasing.iter().any(is_asked) {
            return;
        }
        let own = self.open.iter();
        let own = own.filter(|(id, open)| id.origin == erased.origin && open.unit == unit);
        for id in own.map(|(id, _)| *id).collect::<Vec<_>>() {
            let text = "what is kept of it is erased";
            self.over(id, ended(Outcome::Stopped, Why::Unspecified, text));
        }
        self.is_erased(&unit, erased.origin);
    }

    /// The thing has lost all that it kept of this core's actions.
    pub(crate) fn nothing_is_kept_at(&mut self, unit: &str) {
        let at = self
            .erasing
            .iter()
            .filter(|one| one.units.contains_key(unit));
        for origin in at.map(|one| one.origin).collect::<Vec<_>>() {
            self.is_erased(unit, origin);
        }
    }

    fn is_erased(&mut self, unit: &str, origin: u64) {
        self.restore_erased(unit, origin);
        let unit = unit.to_string();
        self.write(Record::Erased { unit, origin }, Then::Nothing);
    }

    pub(crate) fn restore_erased(&mut self, unit: &str, origin: u64) {
        for erasing in self.erasing.iter_mut().filter(|one| one.origin == origin) {
            erasing.units.remove(unit);
        }
        // One that is not on the disk yet says so itself.
        self.erasing
            .retain(|one| !one.is_written || !one.units.is_empty());
    }

    pub(crate) fn restore_forgotten(&mut self, memory: Memory, erasure: Erasure) {
        let known = self.memories.entry(memory.part.clone()).or_default();
        *known = known.anew(memory.origin, memory.last_input);
        self.restore_memory(memory);
        self.restore_erasure(erasure);
    }

    pub(crate) fn restore_erasure(&mut self, erasure: Erasure) {
        let of_forgotten = self.open.iter_mut();
        for (_, open) in of_forgotten.filter(|(id, _)| id.origin == erasure.origin) {
            open.stop = true;
        }
        if !erasure.units.is_empty() {
            self.erasing.push(Erasing::begin(erasure, true));
        }
    }

    pub(crate) fn erasure_records(&self) -> impl Iterator<Item = Record> {
        self.erasing.iter().map(|erasing| {
            Record::Erase(Erasure {
                part: erasing.part.clone(),
                origin: erasing.origin,
                units: erasing.units.keys().cloned().collect(),
            })
        })
    }

    /// The unit has something to erase, so it is not forgotten itself.
    pub(crate) fn has_to_erase(&self, unit: &str) -> bool {
        self.erasing.iter().any(|one| one.units.contains_key(unit))
    }
}
