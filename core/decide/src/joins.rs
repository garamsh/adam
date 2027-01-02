//! Which part uses what of which other, as the spec joins them: who holds a device, what does not fit, and what
//! stands behind a device whose part uses others.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use adam_link::DeviceState;
use adam_link::kind::Lasting;

use crate::devices::Device;
use crate::{Core, LinkId};

/// What a part is joined to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Joined {
    /// To every device of another part whose kind it can read. For a body in which one part alone uses others.
    All,
    /// To the devices of these parts: the part's own word for what it uses (`Use.name`), and the name of the part
    /// that the spec puts behind it. At most 32.
    To(Vec<(String, String)>),
}

/// How a part uses a device.
#[derive(Clone, Copy)]
pub struct Used {
    /// The place in [`Joined::To`] of the word under which it knows the device.
    pub word: Option<usize>,
    /// It acts on it, and does not only read it.
    pub holds: bool,
}

impl Core {
    /// How the part uses this device. None: not at all, or the part is not there.
    pub(crate) fn uses(&self, link: LinkId, device: &Device) -> Option<Used> {
        let to = self.links.get(&link)?;
        let of = self.units.get(&device.unit)?.part();
        let uses = &to.up.as_ref()?.uses;
        let holds = |word: Option<&str>| {
            uses.iter()
                .filter(|u| {
                    u.kind == device.kind.name
                        && word.is_none_or(|word| u.name.is_empty() || u.name == word)
                })
                .map(|u| u.holds)
                .reduce(|one, other| one || other)
        };
        if of == to.part.name {
            return None;
        }
        match &to.part.joined {
            Joined::All => holds(None).map(|holds| Used { word: None, holds }),
            Joined::To(joined) => joined.iter().enumerate().find_map(|(at, (word, part))| {
                let holds = holds(Some(word)).filter(|_| part == of)?;
                Some(Used {
                    word: Some(at),
                    holds,
                })
            }),
        }
    }

    fn wants_to_hold(&self, link: LinkId, device: &Device) -> bool {
        self.uses(link, device).is_some_and(|used| used.holds)
    }

    /// Gives each device that nobody holds to the part that wants it.
    pub(crate) fn assign_holders(&mut self) {
        let free = self
            .devices
            .iter()
            .filter(|(_, device)| device.holder.is_none());
        let holder = |device: &Device| {
            let mut links = self.links.keys().copied();
            links.find(|link| self.wants_to_hold(*link, device))
        };
        let holders: Vec<_> = free
            .filter_map(|(number, device)| Some((*number, holder(device)?)))
            .collect();
        for (number, holder) in holders {
            if let Some(device) = self.devices.get_mut(&number) {
                device.holder = Some(holder);
            }
        }
    }

    /// Why the part cannot be what the spec makes of it, as one sentence.
    pub(crate) fn misfit(&self, link: LinkId) -> Option<String> {
        let to = self.links.get(&link)?;
        let (name, uses) = (&to.part.name, &to.up.as_ref()?.uses);
        if let Joined::To(joined) = &to.part.joined {
            let lacks = uses.iter().find(|u| {
                let named = |(word, _): &(String, String)| u.name.is_empty() || u.name == *word;
                !u.can_lack && !joined.iter().any(named)
            });
            if let Some(lacks) = lacks {
                return Some(format!("{name}.{} is joined to nothing", lacks.name));
            }
            for (word, of) in joined {
                let wants = uses
                    .iter()
                    .filter(|u| u.name.is_empty() || u.name == *word)
                    .map(|u| u.kind.as_str());
                let wants: BTreeSet<&str> = wants.collect();
                let gives = self.devices.values().filter(|device| {
                    let unit = self.units.get(&device.unit);
                    device.state != DeviceState::Gone
                        && unit.is_some_and(|unit| unit.at.is_some() && unit.part() == of)
                });
                let gives: BTreeSet<&str> = gives.map(|d| d.kind.name.as_str()).collect();
                if wants.is_empty() {
                    return Some(format!("{name} uses nothing that it calls {word}"));
                }
                if !gives.is_empty() && gives.is_disjoint(&wants) {
                    let list = |kinds: BTreeSet<&str>| Vec::from_iter(kinds).join(", ");
                    let (wants, gives) = (list(wants), list(gives));
                    return Some(format!("{name}.{word} wants {wants}, {of} gives {gives}"));
                }
            }
        }
        for device in self.devices.values() {
            let holder = device.holder.filter(|holder| *holder != link);
            if let Some(holder) = holder.and_then(|holder| self.links.get(&holder))
                && self.wants_to_hold(link, device)
            {
                let (holder, device) = (&holder.part.name, device.full_name());
                return Some(format!("{holder} holds {device}, and {name} wants to"));
            }
        }
        let mut circle = Vec::new();
        self.leads_back(link, link, &mut circle)
            .then(|| format!("parts act on each other in a circle: {}", circle.join(", ")))
    }

    /// The parts whose devices this one wants to hold.
    fn acts_on(&self, link: LinkId) -> BTreeSet<LinkId> {
        let held = self
            .devices
            .values()
            .filter(|device| self.wants_to_hold(link, device));
        held.filter_map(|device| {
            let part = self.units.get(&device.unit)?.part();
            let of = self.links.iter().find(|(_, to)| to.part.name == part)?;
            Some(*of.0)
        })
        .collect()
    }

    /// Whether one comes from `at` to `first` by what parts act on. `way` is the names of who is on it, and holds
    /// also who was looked at in vain.
    fn leads_back(&self, first: LinkId, at: LinkId, way: &mut Vec<String>) -> bool {
        let Some(name) = self.links.get(&at).map(|to| &to.part.name) else {
            return false;
        };
        if way.contains(name) {
            return false;
        }
        way.push(name.clone());
        let next = self.acts_on(at);
        next.contains(&first) || next.iter().any(|next| self.leads_back(first, *next, way))
    }

    /// Sees which parts can read what may not hold an instruction. A part keeps what it read, so this does not end
    /// while the core runs.
    pub(crate) fn mark_misled(&mut self) {
        loop {
            let misled = self.links.iter().find(|(link, to)| {
                let reads = |device: &&Device| self.uses(**link, device).is_some();
                !self.misled.contains(&to.part.name)
                    && self
                        .devices
                        .values()
                        .filter(reads)
                        .any(|device| !self.trusts_all_of(device))
            });
            let Some((_, to)) = misled else { return };
            self.misled.insert(to.part.name.clone());
        }
    }

    /// The spec says that this may hold an instruction, and the part has read nothing that may not.
    pub(crate) fn trusts(&self, device: &Device, stream: Option<&str>) -> bool {
        let Some(part) = self.units.get(&device.unit).map(|unit| unit.part()) else {
            return false;
        };
        let to = self.links.values().find(|to| to.part.name == part);
        let named = to.is_some_and(|to| {
            let whole = device.full_name();
            to.part.trusted.iter().any(|name| {
                let rest = name.strip_prefix(&whole);
                rest == Some("")
                    || stream.is_some() && rest.and_then(|r| r.strip_prefix('.')) == stream
            })
        });
        named && !self.misled.contains(part)
    }

    fn trusts_all_of(&self, device: &Device) -> bool {
        // Of a kind that came over a link it is not known what its actions give.
        let rules = device.rules.as_ref().filter(|_| device.trusted);
        let says_nothing_else = rules.is_some_and(|rules| {
            rules.actions.values().all(|action| {
                let rule = &action.rule;
                let details = [&rule.running, &rule.end, &rule.failure];
                action.gives.is_none() && details.iter().all(|name| name.is_empty())
            }) && rules
                .streams
                .values()
                .all(|stream| self.trusts(device, Some(&stream.name)))
        });
        says_nothing_else && !self.misled_part(device) || self.trusts(device, None)
    }

    fn misled_part(&self, device: &Device) -> bool {
        let unit = self.units.get(&device.unit);
        unit.is_none_or(|unit| self.misled.contains(unit.part()))
    }

    /// Something behind this part lasts: what it does on the devices that it holds cannot be taken back, or that
    /// is not known.
    pub(crate) fn holds_what_lasts(&self, part: &str) -> bool {
        let mut looked = BTreeSet::new();
        let mut parts = Vec::from([part]);
        while let Some(part) = parts.pop() {
            if !looked.insert(part) {
                continue;
            }
            let link = self.links.iter().find(|(_, to)| to.part.name == part);
            let Some((link, _)) = link else { continue };
            let held = self
                .devices
                .values()
                .filter(|device| self.wants_to_hold(*link, device));
            for device in held {
                let rules = device.rules.as_ref().filter(|_| device.trusted);
                let harmless = |rules: &crate::Kind| {
                    let mut actions = rules.actions.values();
                    actions.all(|action| action.rule.lasting() == Lasting::Never)
                };
                if !device.limits.lasting.is_empty() || !rules.is_some_and(|r| harmless(r)) {
                    return true;
                }
                parts.extend(self.units.get(&device.unit).map(|unit| unit.part()));
            }
        }
        false
    }
}
