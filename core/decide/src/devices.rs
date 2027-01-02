//! Units and their devices: what is registered, who holds it, and who is told.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{
    Device as Says, DeviceState, Event, Guard, Limits, Message as _, Register, RegisterWhy,
    Registered, kind::DeliveryClass,
};

use crate::links::Breach;
use crate::shape::check_description;
use crate::{Core, Joined, Kind, Lane, LinkId, Record, Then};

/// Most units of a part, with those that are away and those that wait for an answer ([`crate::Out::MayRegister`]).
pub const MOST_UNITS: usize = 64;
/// Most units of which is kept why they were refused.
const MOST_REFUSED: usize = 64;
/// Most devices of a part, with those of units that are away.
const MOST_DEVICES: usize = 256;
/// Longest `Unit.own` of a unit, in bytes.
const MOST_OWN: usize = 32;
/// The last states of all streams of a part take at most so many times the largest event.
const MOST_LATEST: usize = 4;
/// Longest name of a unit or a device, in bytes, without the part's.
const MOST_NAME: usize = 32;
/// Most bytes of the values of a device.
const MOST_VALUES: usize = 16 << 10;
/// Most bytes of the values of all devices of a part.
const MOST_VALUES_OF_A_PART: usize = 1 << 20;
/// Most bytes of the devices of one batch, and of all batches of a part that wait for an answer.
pub const MOST_SAID: usize = 2 << 20;
/// Longest description of a device, in bytes.
const MOST_DESCRIPTION: usize = 120;
/// Most action types of a device that it says cannot be taken back.
const MOST_LASTING: usize = 32;
/// Most words of a part for what it uses.
const MOST_WORDS: u32 = 32;
/// How long a unit that is read from the disk may be away, until its part says it anew.
const AWAY_AFTER_A_START_MS: u32 = 60_000;

/// One thing with its devices.
pub struct Unit {
    /// Name of the part that gives it.
    part: String,
    /// The core's number for it, towards who uses it.
    number: u32,
    reach: i32,
    own: Vec<u8>,
    /// Names the memory that the thing has of this core's actions. 0: not given yet.
    pub mark: u64,
    /// Where it is now.
    pub at: Option<At>,
    /// Since when it is not there.
    pub away_since_us: u64,
    /// How long it may be away until nobody can tell what became of its actions. The link that says so is gone by
    /// then.
    pub away_after_ms: u32,
}

impl Unit {
    pub fn reach(&self) -> adam_link::Reach {
        adam_link::Reach::try_from(self.reach).unwrap_or_default()
    }

    pub fn part(&self) -> &str {
        &self.part
    }
}

/// Where a unit is reached.
#[derive(Clone, Copy)]
pub struct At {
    pub link: LinkId,
    /// The device side's number for the unit.
    pub number: u32,
}

/// One device of a unit.
pub struct Device {
    pub unit: String,
    pub name: String,
    /// The device side's number for it. 0: it was not registered in this session.
    pub number: u32,
    pub kind: adam_link::Kind,
    /// What the kind says, where it is known.
    pub rules: Option<Arc<Kind>>,
    /// The body brought the kind, and not the part.
    pub trusted: bool,
    values: Vec<u8>,
    /// In the words of who made the part. It counts for nothing here.
    description: String,
    pub limits: Limits,
    generation: u32,
    pub state: DeviceState,
    /// Since when its unit, which is there, has said that it is away.
    pub said_away_us: Option<u64>,
    pub epoch: u32,
    /// Who may act on it.
    pub holder: Option<LinkId>,
    /// It has to say that it stopped under this epoch before anybody uses it.
    pub freeing: Option<u32>,
    /// The last event of each stream of which only the latest counts.
    pub latest: BTreeMap<u32, Event>,
}

impl Device {
    /// Its name in the spec.
    pub fn full_name(&self) -> String {
        format!("{}.{}", self.unit, self.name)
    }

    /// Something other than its program stops it in time.
    pub fn is_guarded(&self) -> bool {
        self.limits.dead_within_ms > 0 && self.limits.guard() != Guard::Unspecified
    }
}

/// A device as the body shows it to who runs it.
pub struct Shown<'a> {
    /// The core's number, which lives for one run.
    pub number: u32,
    /// Its name in the unit.
    pub name: &'a str,
    pub kind: &'a adam_link::Kind,
    /// The digest of the kind's package, where the kind is known.
    pub digest: Option<[u8; 32]>,
    pub values: &'a [u8],
    pub limits: &'a Limits,
    /// Names of the action types that cannot be taken back here, beyond what the kind says.
    pub more_lasting: Vec<&'a str>,
    pub epoch: u32,
    /// An action on it is not refused for its being away.
    pub reachable: bool,
}

/// How many bytes the words about these devices have.
pub fn said(devices: &[Says]) -> usize {
    devices.iter().map(adam_link::Message::encoded_len).sum()
}

type Refusal = (RegisterWhy, String);

fn refuse<T>(why: RegisterWhy, text: impl Into<String>) -> Result<T, Refusal> {
    Err((why, text.into()))
}

impl Core {
    /// Numbers, units and names of all devices.
    pub fn devices(&self) -> impl Iterator<Item = (u32, &str, &str)> {
        self.devices
            .iter()
            .map(|(number, device)| (*number, device.unit.as_str(), device.name.as_str()))
    }

    /// Each unit that is registered, by its name, with its devices.
    pub fn units(&self) -> impl Iterator<Item = (&str, Vec<Shown<'_>>)> {
        self.units.keys().map(|unit| {
            let of_unit = self.devices.iter().filter(|(_, d)| d.unit == *unit);
            let shown = of_unit.map(|(number, device)| Shown {
                number: *number,
                name: &device.name,
                kind: &device.kind,
                digest: device.rules.as_ref().map(|rules| rules.digest),
                values: &device.values,
                limits: &device.limits,
                more_lasting: device.rules.as_ref().map_or_else(Vec::new, |rules| {
                    let numbers = device.limits.lasting.iter();
                    let known = numbers.filter_map(|number| rules.actions.get(number));
                    known.map(|action| action.rule.name.as_str()).collect()
                }),
                epoch: device.epoch,
                reachable: device.number != 0
                    && device.freeing.is_none()
                    && matches!(device.state, DeviceState::Ready | DeviceState::Taken),
            });
            (unit.as_str(), shown.collect())
        })
    }

    pub(crate) fn restore_unit(
        &mut self,
        name: String,
        mark: u64,
        devices: Vec<(String, adam_link::Kind)>,
    ) {
        let part = name.split('/').next().unwrap_or_default().to_string();
        let number = self.unit_number(&name);
        let unit = Unit {
            part,
            number,
            reach: 0,
            own: Vec::new(),
            mark,
            at: None,
            away_since_us: self.now.us,
            away_after_ms: AWAY_AFTER_A_START_MS,
        };
        self.units.insert(name.clone(), unit);
        self.devices.retain(|_, device| {
            device.unit != name || devices.iter().any(|(own, _)| *own == device.name)
        });
        for (own, kind) in devices {
            if self.number_of(&name, &own).is_none() {
                self.last_device += 1;
                let (rules, trusted) = match self.known(&kind, None) {
                    Some((rules, trusted)) => (Some(rules), trusted),
                    None => (None, false),
                };
                let device = Device {
                    unit: name.clone(),
                    name: own,
                    number: 0,
                    kind,
                    rules,
                    trusted,
                    values: Vec::new(),
                    description: String::new(),
                    limits: Limits::default(),
                    generation: 0,
                    state: DeviceState::Away,
                    said_away_us: None,
                    epoch: self.epoch,
                    holder: None,
                    freeing: None,
                    latest: BTreeMap::new(),
                };
                self.devices.insert(self.last_device, device);
            }
        }
    }

    fn unit_number(&self, name: &str) -> u32 {
        let last = self
            .units
            .values()
            .map(|unit| unit.number)
            .max()
            .unwrap_or(0);
        self.units.get(name).map_or(last + 1, |unit| unit.number)
    }

    pub(crate) fn unit_record(&self, name: &str) -> Option<Record> {
        // One that was taken out does not come back with the disk.
        let devices = self
            .devices
            .values()
            .filter(|device| device.unit == name && device.state != DeviceState::Gone);
        Some(Record::Unit {
            unit: name.to_string(),
            mark: self.units.get(name)?.mark,
            devices: devices
                .map(|device| (device.name.clone(), device.kind.clone()))
                .collect(),
        })
    }

    /// The core's number for a device.
    pub(crate) fn number_of(&self, unit: &str, name: &str) -> Option<u32> {
        let mut named = self
            .devices
            .iter()
            .filter(|(_, d)| d.unit == unit && d.name == name);
        named.next().map(|(number, _)| *number)
    }

    /// The core's number for the device that a device side calls so.
    pub(crate) fn given_by(&self, link: LinkId, number: u32) -> Option<u32> {
        let mut given = self.devices.iter().filter(|(_, device)| {
            number != 0 && device.number == number && self.link_of(&device.unit) == Some(link)
        });
        given.next().map(|(number, _)| *number)
    }

    /// Where the unit is reached now.
    pub(crate) fn link_of(&self, unit: &str) -> Option<LinkId> {
        Some(self.units.get(unit)?.at?.link)
    }

    fn known(&self, kind: &adam_link::Kind, link: Option<LinkId>) -> Option<(Arc<Kind>, bool)> {
        let is = |known: &&Arc<Kind>| known.version() == *kind;
        if let Some(known) = self.kinds.iter().find(is) {
            return Some((known.clone(), true));
        }
        let session = self.links.get(&link?)?.up.as_ref()?;
        Some((session.kinds.iter().find(is)?.clone(), false))
    }

    /// The body brings these kinds from now on. Who gives a device of a kind that is known or trusted in another
    /// way than before begins anew, and so does who was refused for want of a kind. Nobody else notices.
    pub fn set_kinds(&mut self, kinds: Vec<Kind>) {
        self.kinds = kinds.into_iter().map(Arc::new).collect();
        let mut changed = Vec::new();
        for (number, device) in &self.devices {
            let link = self.link_of(&device.unit);
            let known = self.known(&device.kind, link);
            if known.as_ref().is_some_and(|(_, trusted)| *trusted) != device.trusted {
                changed.push((*number, link, known));
            }
        }
        let wants = |link: &crate::links::Link| link.up.as_ref().is_some_and(|up| up.lacks_kind);
        let lacks = self.links.iter().filter(|(_, link)| wants(link));
        let mut anew: BTreeSet<LinkId> = lacks.map(|(link, _)| *link).collect();
        for (number, link, known) in changed {
            anew.extend(link);
            if let Some(device) = self.devices.get_mut(&number) {
                device.trusted = known.as_ref().is_some_and(|(_, trusted)| *trusted);
                device.rules = known.map(|(rules, _)| rules);
            }
        }
        for link in anew {
            self.bye(
                link,
                adam_link::ByeWhy::NoSession,
                "the kinds of the body are others now",
                0,
            );
            self.lost(link, crate::Lost::NewKinds);
        }
    }

    pub(crate) fn register(&mut self, link: LinkId, next: Register) -> Result<(), Breach> {
        let Some(session) = self.up(link) else {
            return Ok(());
        };
        let mut batch = match (session.batch.take(), &next.unit) {
            (Some(mut batch), None) => {
                batch.devices.extend(next.devices);
                batch
            }
            (None, Some(_)) => next.clone(),
            (Some(_), Some(_)) => return Err("a batch began before the last one was whole".into()),
            (None, None) => return Err("a batch has no unit".into()),
        };
        if batch.devices.len() > MOST_DEVICES {
            return Err("a batch has more devices than the core holds".into());
        }
        if said(&batch.devices) > MOST_SAID {
            return Err("a batch says more of its devices than the core holds".into());
        }
        if next.more {
            session.batch = Some(batch);
            return Ok(());
        }
        let Some(unit) = batch.unit.take() else {
            return Ok(());
        };
        self.ask_or_take(link, unit, batch.devices)
    }

    pub(crate) fn take_or_refuse(
        &mut self,
        link: LinkId,
        unit: adam_link::Unit,
        devices: Vec<Says>,
    ) {
        let number = unit.number;
        let part = self.links.get(&link).map(|to| &to.part.name);
        let name = part.and_then(|part| self.unit_name(part, &unit.name));
        let taken = self.take_batch(link, unit, devices);
        if let Some(name) = name {
            match &taken {
                Ok(()) => drop(self.refused.remove(&name)),
                Err((_, text)) => self.note_refused(link, name, text),
            }
        }
        if let Err((why, text)) = taken {
            if let Some(session) = self.up(link) {
                session.lacks_kind |= why == RegisterWhy::Kind;
            }
            self.refuse_batch(link, number, why, &text);
        }
    }

    /// Keeps why a unit was refused, for who asks how the body is.
    pub(crate) fn note_refused(&mut self, link: LinkId, name: String, text: &str) {
        if self.refused.len() < MOST_REFUSED || self.refused.contains_key(&name) {
            let why = (link, crate::links::shorten(text, 120));
            self.refused.insert(name, why);
        }
    }

    /// The units that were refused by a session that still goes, and why.
    pub fn refused(&self) -> impl Iterator<Item = (&str, &str)> {
        let all = self.refused.iter();
        all.map(|(name, (_, why))| (name.as_str(), why.as_str()))
    }

    /// Whether a registered unit is not reached now.
    pub fn is_away(&self, unit: &str) -> bool {
        self.units.get(unit).is_some_and(|unit| unit.at.is_none())
    }

    pub(crate) fn refuse_batch(&mut self, link: LinkId, unit: u32, why: RegisterWhy, text: &str) {
        let refused = Registered {
            unit,
            why: why.into(),
            text: crate::links::shorten(text, 120),
            ..Registered::default()
        };
        self.send(link, Lane::Sure, W::Registered(refused));
    }

    fn take_batch(
        &mut self,
        link: LinkId,
        says: adam_link::Unit,
        devices: Vec<Says>,
    ) -> Result<(), Refusal> {
        let Some(part) = self.links.get(&link).map(|link| link.part.name.clone()) else {
            return Ok(());
        };
        let Some(name) = self.unit_name(&part, &says.name) else {
            return refuse(RegisterWhy::Name, "the unit has a name that is not allowed");
        };
        let known = self.units.get(&name).and_then(|unit| unit.at);
        if known.is_some_and(|at| at.number != says.number) {
            return refuse(RegisterWhy::Name, "two units have the same name");
        }
        let here = self
            .units
            .iter()
            .filter(|(_, unit)| unit.at.is_some_and(|at| at.link == link));
        let mut others = here.filter(|(other, _)| **other != name);
        if others.any(|(_, unit)| unit.at.is_some_and(|at| at.number == says.number)) {
            return refuse(RegisterWhy::Name, "two units have the same number");
        }
        if says.own.len() > MOST_OWN {
            return refuse(
                RegisterWhy::Values,
                "what the unit says of itself is too long",
            );
        }
        let checked = self.check_devices(link, &name, known.is_none(), devices)?;
        let is_new = |device: &Device| {
            let named = |new: &Device| new.name == device.name;
            device.unit == name && checked.iter().any(named)
        };
        let others = self.devices.values().filter(|device| {
            let of = self.units.get(&device.unit);
            of.is_some_and(|of| of.part == part) && !is_new(device)
        });
        let values = others.chain(&checked).map(|device| device.values.len());
        if values.sum::<usize>() > MOST_VALUES_OF_A_PART {
            return refuse(
                RegisterWhy::Values,
                "the values of all devices of the part are too large",
            );
        }
        let mut gone = self.make_room(&part, &name, &checked)?;

        let first = known.is_none();
        let before = self.units.get(&name).map_or(0, |unit| unit.mark);
        // Only a mark that this core gave counts. A thing that was at another core has another memory.
        let remembers = before != 0 && says.mark == before;
        let mark = match first && !remembers {
            true => self.random(),
            false => before,
        };
        let away_after_ms = self
            .links
            .get(&link)
            .map_or(AWAY_AFTER_A_START_MS, |link| link.part.away_after_ms);
        let unit = Unit {
            part,
            number: self.unit_number(&name),
            reach: match self.units.get(&name) {
                // It was said before in this session.
                Some(unit) if !first && says.reach == 0 => unit.reach,
                _ => says.reach,
            },
            own: says.own,
            mark,
            at: Some(At {
                link,
                number: says.number,
            }),
            away_since_us: 0,
            away_after_ms,
        };
        let old = self.unit_record(&name);
        self.units.insert(name.clone(), unit);
        for number in &gone {
            if let Some(device) = self.devices.get_mut(number) {
                device.state = DeviceState::Gone;
            }
        }
        for device in checked {
            if device.state == DeviceState::Gone {
                gone.extend(self.number_of(&name, &device.name));
            }
            let number = self.number_of(&name, &device.name).unwrap_or_else(|| {
                self.last_device += 1;
                self.last_device
            });
            self.devices.insert(number, device);
        }
        let record = self.unit_record(&name);
        if let Some(record) = record.filter(|record| old.as_ref() != Some(record)) {
            self.write(record, Then::Unit(name.clone()));
        }
        let registered = Registered {
            unit: says.number,
            mark,
            epoch: self.epoch,
            readers: match self.up(link).is_some_and(|session| session.has_pools) {
                true => self.settings.readers,
                false => 0,
            },
            taken: true,
            ..Registered::default()
        };
        self.send(link, Lane::Sure, W::Registered(registered));
        if first {
            self.unit_is_back(&name, remembers);
        }
        self.assign_holders();
        self.mark_misled();
        // Who cannot read this, cannot have it, or closes a circle with it hears so before anything moves.
        let others = self.links.keys().copied().filter(|other| *other != link);
        for user in core::iter::once(link).chain(others).collect::<Vec<_>>() {
            if let Some(text) = self.misfit(user) {
                self.does_not_fit(user, &text);
            }
        }
        self.tell(&name);
        for number in gone {
            self.close_pools_of(None, Some(number));
            self.devices.remove(&number);
            self.device_gone(&name, number);
        }
        self.send_waiting(&name);
        Ok(())
    }

    /// The spec names these parts and no other. The units of any other are taken out, and who uses them is told.
    /// What another one remembers stays, as with [`Core::retire`]. Its way has to be closed before.
    pub fn keep_parts(&mut self, named: &BTreeSet<&str>) {
        self.parts = named.iter().map(|name| (*name).into()).collect();
        let units = self.units.iter();
        let gone: Vec<String> = units
            .filter(|(_, of)| !named.contains(of.part.as_str()))
            .map(|(name, _)| name.clone())
            .collect();
        for name in &gone {
            let own = self.devices.iter().filter(|(_, of)| of.unit == *name);
            let numbers: Vec<u32> = own.map(|(number, _)| *number).collect();
            for number in &numbers {
                if let Some(device) = self.devices.get_mut(number) {
                    device.state = DeviceState::Gone;
                }
            }
            self.tell(name);
            self.units.remove(name);
            for number in numbers {
                self.close_pools_of(None, Some(number));
                self.devices.remove(&number);
                self.device_gone(name, number);
            }
            self.write(Record::Forgotten(name.clone()), Then::Nothing);
        }
        if !gone.is_empty() {
            self.assign_holders();
        }
        let retired = self.memories.keys();
        let retired = retired.filter(|part| !named.contains(part.as_str()));
        for part in retired.cloned().collect::<Vec<_>>() {
            self.retire(&part);
        }
    }

    /// Forgets what is away until this batch has room: first devices of the unit that this session has not named,
    /// then units of the part, the one first that is away the longest. Nothing with an open action or with something to
    /// erase is forgotten.
    /// The numbers of these devices are given back, and when there is no room nothing is forgotten at all.
    fn make_room(&mut self, part: &str, unit: &str, batch: &[Device]) -> Result<Vec<u32>, Refusal> {
        let of_part = |device: &&Device| {
            let of = self.units.get(&device.unit);
            of.is_some_and(|of| of.part == part)
        };
        let is_named = |device: &Device| {
            device.unit == unit && batch.iter().any(|new| new.name == device.name)
        };
        let devices = self.devices.values().filter(of_part);
        let devices = devices.filter(|device| !is_named(device)).count() + batch.len();
        let mut too_many = devices.saturating_sub(MOST_DEVICES);
        let unnamed = self.devices.iter().filter(|(number, device)| {
            device.unit == unit
                && device.number == 0
                && !is_named(device)
                && !self.open.values().any(|open| open.device == **number)
        });
        let unnamed: Vec<u32> = unnamed.take(too_many).map(|(number, _)| *number).collect();
        too_many -= unnamed.len();

        let others = self
            .units
            .iter()
            .filter(|(name, of)| of.part == part && *name != unit);
        let mut units = others.clone().count() + 1;
        let is_open = |name: &str| {
            self.has_to_erase(name) || self.open.values().any(|open| open.unit == name)
        };
        let mut away: Vec<_> = others
            .filter(|(name, of)| of.at.is_none() && !is_open(name))
            .collect();
        away.sort_by_key(|(_, of)| of.away_since_us);
        let mut oldest = Vec::new();
        for (name, _) in away {
            if units <= MOST_UNITS && too_many == 0 {
                break;
            }
            let own = self.devices.values().filter(|device| device.unit == *name);
            too_many = too_many.saturating_sub(own.count());
            units -= 1;
            oldest.push(name.clone());
        }
        if units > MOST_UNITS || too_many > 0 {
            return refuse(
                RegisterWhy::TooMany,
                "more units or devices than the core holds",
            );
        }
        for name in oldest {
            let own = self.devices.values_mut();
            for device in own.filter(|device| device.unit == name) {
                device.state = DeviceState::Gone;
            }
            self.tell(&name);
            self.units.remove(&name);
            self.devices.retain(|_, device| device.unit != name);
            self.write(Record::Forgotten(name), Then::Nothing);
        }
        Ok(unnamed)
    }

    /// The devices as they are with this batch. Nothing is changed yet, since of a batch that is refused
    /// nothing holds.
    fn check_devices(
        &self,
        link: LinkId,
        unit: &str,
        first: bool,
        says: Vec<Says>,
    ) -> Result<Vec<Device>, Refusal> {
        let own = self.devices.values().filter(|device| device.unit == unit);
        let mut numbers = BTreeSet::new();
        let mut checked: Vec<Device> = Vec::new();
        for say in &says {
            let at = say.number;
            if at == 0 || !numbers.insert(at) {
                return refuse(
                    RegisterWhy::Name,
                    format!("the number {at} is there twice, or is 0"),
                );
            }
            let before = match say.name.as_str() {
                "" => own.clone().find(|device| !first && device.number == at),
                name => own.clone().find(|device| device.name == name),
            };
            let given = self
                .given_by(link, at)
                .and_then(|number| self.devices.get(&number));
            if given.is_some_and(|given| {
                given.unit != unit || before.is_none_or(|b| b.name != given.name)
            }) {
                return refuse(
                    RegisterWhy::Name,
                    format!("the number {at} is another device's"),
                );
            }
            let name = match (say.name.as_str(), before) {
                ("", None) => {
                    return refuse(RegisterWhy::Name, format!("the device {at} has no name"));
                }
                ("", Some(before)) => before.name.clone(),
                (name, _) if is_name(name) => name.to_string(),
                _ => {
                    return refuse(
                        RegisterWhy::Name,
                        format!("the device {at} has a name that is not allowed"),
                    );
                }
            };
            if checked.iter().any(|other| other.name == name) {
                return refuse(RegisterWhy::Name, format!("{name} is there twice"));
            }
            // What was said in another session does not hold any more.
            let before = before.filter(|before| !first && before.number == at);
            let device = self.check_device(link, unit, name, say, before)?;
            checked.push(device);
        }
        Ok(checked)
    }

    fn check_device(
        &self,
        link: LinkId,
        unit: &str,
        name: String,
        say: &Says,
        before: Option<&Device>,
    ) -> Result<Device, Refusal> {
        let kind = match (&say.kind, before) {
            (Some(kind), None) => kind.clone(),
            (Some(kind), Some(before)) if *kind == before.kind => kind.clone(),
            (None, Some(before)) => before.kind.clone(),
            (Some(_), Some(_)) => {
                return refuse(RegisterWhy::Values, format!("{name} changes its kind"));
            }
            (None, None) => return refuse(RegisterWhy::Kind, format!("{name} has no kind")),
        };
        let Some((rules, trusted)) = self.known(&kind, Some(link)) else {
            let text = format!(
                "the core does not know {} minor {} with this digest",
                kind.name, kind.minor
            );
            return refuse(RegisterWhy::Kind, text);
        };
        let values = match (&say.values, before) {
            (Some(values), _) => values.clone(),
            (None, Some(before)) => before.values.clone(),
            (None, None) => Vec::new(),
        };
        if values.len() > MOST_VALUES {
            return refuse(
                RegisterWhy::Values,
                format!("the values of {name} are too large"),
            );
        }
        if let Err(problem) = rules.check_values(&values) {
            return refuse(
                RegisterWhy::Values,
                format!("the values of {name}: {problem}"),
            );
        }
        let description = match (say.description.as_str(), before) {
            ("", Some(before)) => before.description.clone(),
            (description, _) => description.to_string(),
        };
        if let Err(problem) = check_description(&description, MOST_DESCRIPTION) {
            return refuse(RegisterWhy::Values, format!("{name} {problem}"));
        }
        let limits = match (&say.limits, before) {
            (Some(limits), _) => limits.clone(),
            (None, Some(before)) => before.limits.clone(),
            (None, None) => Limits::default(),
        };
        if limits.lasting.len() > MOST_LASTING || !rules.actions.is_empty() && limits.max_open == 0
        {
            return refuse(
                RegisterWhy::Values,
                format!("the limits of {name} are not allowed"),
            );
        }
        let moves = rules
            .actions
            .values()
            .any(|action| !(trusted && action.rule.needs_no_guard));
        let takes_pieces = rules.actions.values().any(|action| action.takes.is_some());
        if takes_pieces && limits.max_ahead == 0 {
            let text = format!("{name} takes pieces and does not say how many");
            return refuse(RegisterWhy::Values, text);
        }
        if moves && limits.safe_within_ms == 0 {
            let text = format!("{name} can move and does not say within which time it is safe");
            return refuse(RegisterWhy::Values, text);
        }
        let old = self
            .number_of(unit, &name)
            .and_then(|number| self.devices.get(&number));
        Ok(Device {
            unit: unit.to_string(),
            name,
            number: say.number,
            kind,
            rules: Some(rules),
            trusted,
            values,
            description,
            limits,
            generation: say
                .generation
                .max(before.map_or(0, |before| before.generation)),
            state: match say.state() {
                DeviceState::Unspecified | DeviceState::Halted => DeviceState::Away,
                state => state,
            },
            said_away_us: matches!(
                say.state(),
                DeviceState::Away | DeviceState::Unspecified | DeviceState::Halted
            )
            .then(|| {
                before
                    .and_then(|before| before.said_away_us)
                    .unwrap_or(self.now.us)
            }),
            epoch: before.map_or(self.epoch, |before| before.epoch),
            holder: old.and_then(|old| old.holder),
            freeing: before.and_then(|before| before.freeing),
            latest: before.map_or_else(BTreeMap::new, |before| before.latest.clone()),
        })
    }

    /// The record of a unit could not be written, and without it its actions would not be found again.
    pub(crate) fn unit_not_written(&mut self, unit: &str) {
        let at = self.link_of(unit);
        if let Some(unit) = self.units.get_mut(unit) {
            unit.mark = 0;
        }
        let Some(link) = at else { return };
        self.bye(
            link,
            adam_link::ByeWhy::Unspecified,
            "the core has no room on its disk",
            5_000,
        );
        self.lost(link, crate::Lost::Left);
    }

    /// The units of this link are not reached any more.
    pub(crate) fn units_away(&mut self, link: LinkId) {
        let now_us = self.now.us;
        let mut away = Vec::new();
        for (name, unit) in &mut self.units {
            if unit.at.is_some_and(|at| at.link == link) {
                unit.at = None;
                unit.away_since_us = now_us;
                away.push(name.clone());
            }
        }
        for name in away {
            for device in self
                .devices
                .values_mut()
                .filter(|device| device.unit == name)
            {
                // It makes itself safe when it loses the core, and is READY only after that.
                device.state = DeviceState::Away;
                device.said_away_us = None;
                device.number = 0;
                device.freeing = None;
                device.latest.clear();
            }
            self.end_waiting(|open, _| open.unit == name, adam_link::Why::Away);
            self.cut_off_pieces(&name);
            self.tell(&name);
        }
    }

    /// Tells all who use something of the unit how it is now.
    pub(crate) fn tell(&mut self, unit: &str) {
        for link in self.links.keys().copied().collect::<Vec<_>>() {
            self.tell_one(unit, link);
        }
    }

    pub(crate) fn tell_everybody(&mut self) {
        for unit in self.units.keys().cloned().collect::<Vec<_>>() {
            self.tell(&unit);
        }
    }

    /// Tells a part that has just come how all is that it uses, with the last state of each stream.
    pub(crate) fn tell_all_units(&mut self, link: LinkId) {
        for unit in self.units.keys().cloned().collect::<Vec<_>>() {
            self.tell_one(&unit, link);
        }
        let used = self
            .devices
            .values()
            .filter(|device| self.uses(link, device).is_some());
        let latest: Vec<Event> = used
            .flat_map(|device| device.latest.values().cloned())
            .collect();
        for event in latest {
            self.give(link, Lane::Newest, &event);
        }
    }

    pub(crate) fn tell_one(&mut self, unit: &str, link: LinkId) {
        let Some(of) = self.units.get(unit) else {
            return;
        };
        let halted = self.halted().is_some();
        let session = self.links.get(&link).and_then(|to| to.up.as_ref());
        let stopped = session.map_or(0, |session| session.epoch);
        let max_word = session.map_or(0, |session| session.max_word);
        let says = |(number, device): (&u32, &Device)| Says {
            number: *number,
            name: device.name.clone(),
            kind: Some(device.kind.clone()),
            values: Some(device.values.clone()),
            limits: Some(device.limits.clone()),
            generation: device.generation,
            state: match device.state {
                DeviceState::Gone => DeviceState::Gone,
                _ if halted => DeviceState::Halted,
                _ if device.freeing.is_some() => DeviceState::Away,
                state => state,
            }
            .into(),
            epoch: device.epoch.max(stopped),
            description: device.description.clone(),
        };
        // A part knows a unit by each of its own words behind which the spec puts it.
        let mut by_word = BTreeMap::<Option<usize>, Vec<Says>>::new();
        let of_unit = self.devices.iter().filter(|(_, d)| d.unit == unit);
        for (number, device) in of_unit {
            if let Some(used) = self.uses(link, device) {
                by_word
                    .entry(used.word)
                    .or_default()
                    .push(says((number, device)));
            }
        }
        let joined = self.links.get(&link).map(|to| &to.part.joined);
        let mut batches = Vec::new();
        for (at, devices) in by_word {
            let word = match (joined, at) {
                (Some(Joined::To(joined)), Some(at)) => joined.get(at),
                _ => None,
            };
            let own = unit.strip_prefix(of.part.as_str()).unwrap_or_default();
            let unit = adam_link::Unit {
                number: of.number * MOST_WORDS + at.unwrap_or(0) as u32,
                name: word.map_or_else(|| unit.to_string(), |(word, _)| format!("{word}{own}")),
                own: of.own.clone(),
                mark: 0,
                reach: of.reach,
            };
            let fits = |device: &Says| {
                let alone = Register {
                    unit: Some(unit.clone()),
                    devices: Vec::from([device.clone()]),
                    more: true,
                };
                crate::word(W::Register(alone)).encoded_len() <= max_word
            };
            let devices = devices.into_iter().filter_map(|mut device| {
                if !fits(&device) {
                    device.description = String::new();
                }
                if !fits(&device) {
                    // It cannot use what it cannot be told.
                    device.values = None;
                    device.state = DeviceState::Away.into();
                }
                fits(&device).then_some(device)
            });
            let devices: Vec<Says> = devices.collect();
            if !devices.is_empty() {
                batches.push(Register {
                    unit: Some(unit),
                    devices,
                    more: false,
                });
            }
        }
        for register in batches {
            self.send(link, Lane::Sure, W::Register(register));
        }
    }

    /// What has no room among the last states of a part is not there for who comes later.
    fn keep_few_states(&mut self, link: LinkId, event: &Event) {
        let of_part = self
            .devices
            .values()
            .filter(|device| self.link_of(&device.unit) == Some(link));
        let latest = of_part.flat_map(|device| device.latest.values());
        let all: usize = latest.map(|event| event.data.len()).sum();
        if all > MOST_LATEST * self.settings.max_event as usize
            && let Some(device) = self.devices.get_mut(&event.device)
        {
            device.latest.remove(&event.stream);
            if let Some(slot) = event.slot {
                self.free_slot(slot.pool, slot.slot);
            }
        }
    }

    pub(crate) fn event(&mut self, link: LinkId, next: Event) -> Result<(), Breach> {
        let most = self.settings.max_event as usize;
        let Some(session) = self.up(link) else {
            return Ok(());
        };
        let more = next.more;
        let mut event = match session.event.take() {
            Some(mut event) => {
                let same = |e: &Event| (e.device, e.stream, e.sequence);
                if same(&event) != same(&next) {
                    return Err("an event began before the last one was whole".into());
                }
                event.data.extend_from_slice(&next.data);
                event
            }
            None => next,
        };
        if event.data.len() > most {
            return Err("an event is larger than the core takes".into());
        }
        if more {
            session.event = Some(event);
            return Ok(());
        }
        // Of a batch that was refused, or of a device that is gone.
        let Some(number) = self.given_by(link, event.device) else {
            return Ok(());
        };
        let Some(device) = self.devices.get(&number) else {
            return Ok(());
        };
        let stream = device
            .rules
            .as_ref()
            .and_then(|rules| rules.streams.get(&event.stream));
        let Some(stream) = stream else {
            return Err("an event is of a stream that the kind does not have".into());
        };
        let name = stream.name.clone();
        let lane = match stream.delivery() {
            DeliveryClass::State => Lane::Newest,
            DeliveryClass::Every => Lane::Sure,
            DeliveryClass::Log => Lane::Log,
            DeliveryClass::Stream | DeliveryClass::Unspecified => Lane::Bounded,
        };
        let trusted = self
            .devices
            .get(&number)
            .is_some_and(|device| self.trusts(device, Some(&name)));
        if event.slot.is_some() && lane != Lane::Newest {
            return Err("an event of a stream that is no state is in a pool".into());
        }
        event.slot = self.slot_of(link, number, &event)?;
        event.device = number;
        event.more = false;
        event.trusted = trusted;
        if lane == Lane::Newest
            && let Some(device) = self.devices.get_mut(&number)
        {
            let before = device.latest.insert(event.stream, event.clone());
            if let Some(slot) = before.and_then(|before| before.slot) {
                self.free_slot(slot.pool, slot.slot);
            }
        }
        let users = self.links.keys().copied();
        let uses = |link: &LinkId| {
            self.devices
                .get(&number)
                .is_some_and(|device| self.uses(*link, device).is_some())
        };
        for user in users.filter(uses).collect::<Vec<_>>() {
            self.give(user, lane, &event);
        }
        if lane == Lane::Newest {
            self.keep_few_states(link, &event);
        }
        Ok(())
    }
}

pub fn is_name(name: &str) -> bool {
    let allowed = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
    !name.is_empty() && name.len() <= MOST_NAME && name.bytes().all(allowed)
}
