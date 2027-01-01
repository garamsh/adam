//! The devices of one run of the core: the units that connections register, the numbers their
//! devices get, the routes to brains, and the check of an action before it goes anywhere.
//!
//! Nothing here is on the disk. A number lives as long as the run at most.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::core::v1alpha1::{ActionContent, Device, DeviceLimits, Identity, KindVersion};
use adam_contract::kind::DeliveryClass;
use adam_contract::kind::{Action, Package};
use adam_contract::plugin::v1alpha1::{DeviceOffer, Reach, Refusal, RegisterUnit, UnitRefusal};
use adam_contract::unknown::unknown_parts;
use prost::Message;

use crate::checkers::{Checkers, Route};

/// The connection and unit of the core's own device. No plugin has this name.
pub const HOST: &str = "host";
/// The one device the core serves itself.
pub const HOST_TEXT: &str = "host.text";
const TEXT_KIND: &str = "adam.garam.sh/text/v1alpha1";
/// The core's own device has no thing behind it that could be another one.
static HOST_IDENTITY: Identity = Identity {
    own: String::new(),
    mark: bytes::Bytes::new(),
};

/// Open actions on a device that says nothing else.
const DEFAULT_MAX_OPEN: u32 = 64;

/// The fewest random bytes a unit's mark has.
const MIN_MARK: usize = 16;

/// How long a unit may be away when the spec says nothing.
const DEFAULT_AWAY_MS: u64 = 15 * 60 * 1000;

/// How long a device waits for the end of an output of the brain before until the log says so.
const LONG_KEPT_NS: i64 = 10_000_000_000;

const NO_CHECKER: &str = "a checker of the device is not there";

/// What the spec says of a connection, as far as devices need it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Connection {
    /// The brain that gets its devices.
    pub brain: String,
    /// How long a unit may be away. 0: 15 minutes.
    pub away_limit_ms: u64,
    /// Where its actions have their effect, when the spec says it.
    pub reach: Option<Reach>,
}

impl Connection {
    /// Whether the other says the same but for the brain, so that the connection need not start
    /// again.
    pub fn is_same_for_another_brain(&self, other: &Self) -> bool {
        self.away_limit_ms == other.away_limit_ms && self.reach == other.reach
    }
}

/// Devices that got a new epoch: the epoch, and the numbers that each connection has.
pub type Released = (u64, BTreeMap<String, Vec<u64>>);

/// A registration that holds.
#[derive(Debug, PartialEq, Eq)]
pub struct Registered {
    /// Which registration this is. [`Registry::answered`] takes it.
    pub registration: u64,
    /// The numbers of its devices, in the order they were offered.
    pub numbers: Vec<u64>,
    /// Their epoch.
    pub epoch: u64,
    /// Where its actions have their effect: the wider of what the connection and the spec say.
    pub reach: Reach,
}

/// Why a registration does not hold.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused {
    /// The kind of reason.
    pub refusal: UnitRefusal,
    /// One plain sentence.
    pub reason: String,
}

impl Refused {
    fn new(refusal: UnitRefusal, reason: impl Into<String>) -> Self {
        Self {
            refusal,
            reason: reason.into(),
        }
    }
}

/// An action that the core's check let pass.
#[derive(Debug)]
pub struct Admitted<'a> {
    /// The unit of the device.
    pub unit: &'a str,
    /// Which thing is behind the unit.
    pub identity: &'a Identity,
    /// The connection that has the unit.
    pub connection: &'a str,
    /// The device's name.
    pub device: &'a str,
    /// The action type.
    pub action_type: String,
    /// What the kind says of the type.
    pub action: &'a Action,
    /// The type is lasting on this device beyond what its kind says. Who decides whether an intent
    /// is needed asks this beside the kind.
    pub more_lasting: bool,
    /// How far ahead the device takes the pieces of an output that flows.
    pub max_ahead: u64,
    /// The checkers that stand before the device. All of them are there.
    pub checkers: BTreeSet<&'a str>,
}

/// Why the core's check does not let an action pass.
#[derive(Debug, PartialEq, Eq)]
pub struct Denied {
    /// The kind of reason.
    pub refusal: Refusal,
    /// One plain sentence.
    pub reason: &'static str,
}

const fn deny(refusal: Refusal, reason: &'static str) -> Denied {
    Denied { refusal, reason }
}

/// A stream of a device that is alive.
pub struct StreamOf<'a> {
    /// The brain that holds the device.
    pub brain: &'a str,
    /// The device's name.
    pub device: &'a str,
    /// How the kind says it is delivered.
    pub delivery: DeliveryClass,
}

struct Held {
    number: u64,
    offer: DeviceOffer,
    kind: usize,
}

struct Unit {
    connection: String,
    registration: u64,
    identity: Identity,
    devices: Vec<Held>,
    epoch: u64,
    /// The connection says that it reaches the unit.
    reached: bool,
    /// The connection has answered what the core asked after the registration.
    answered: bool,
    away_since_ns: Option<i64>,
}

/// The devices of one run.
pub struct Registry {
    /// The brain that holds `host.text`, the device's number and its epoch.
    host: Option<(String, u64, u64)>,
    connections: BTreeMap<String, Connection>,
    kinds: Vec<Package>,
    units: BTreeMap<String, Unit>,
    /// The connections that went to another brain and have not said that they stopped what the brain
    /// before had, with the epoch of the hand over. Their units are not reachable until then.
    stopping: BTreeMap<String, u64>,
    /// The outputs of a brain before that have not ended, by the name of their device and their key, with
    /// when the log is told of one that lasts. Their devices are not reachable until then. A device that
    /// is registered again has another number, and the output flows on.
    unstopped: BTreeMap<(String, String), Option<i64>>,
    checkers: Checkers,
    next_number: u64,
    next_registration: u64,
    epoch: u64,
}

impl Registry {
    /// A run with no unit yet. `kinds` are the common ones and those of the spec.
    pub fn new(connections: BTreeMap<String, Connection>, kinds: Vec<Package>) -> Self {
        Self {
            host: None,
            connections,
            kinds,
            units: BTreeMap::new(),
            stopping: BTreeMap::new(),
            unstopped: BTreeMap::new(),
            checkers: Checkers::default(),
            next_number: 1,
            next_registration: 1,
            epoch: 1,
        }
    }

    /// Gives `host.text` to the brain that the spec routes `host` to. Another holder gets it with a
    /// new epoch, as in [`Registry::hand_over`]. Nothing has to stop first: a text is over at once.
    pub fn set_host(&mut self, brain: Option<&str>) {
        let had = self.host.as_ref();
        if had.map(|(holder, ..)| holder.as_str()) == brain {
            return;
        }
        let number = had.map(|&(_, number, _)| number);
        self.host = brain.map(|brain| {
            if number.is_some() {
                self.epoch += 1;
            }
            let number = number.unwrap_or_else(|| {
                let number = self.next_number;
                self.next_number += 1;
                number
            });
            (brain.to_owned(), number, self.epoch)
        });
    }

    /// Takes the checkers of a spec. Says whether they stand elsewhere than before.
    pub fn set_checkers(&mut self, routes: BTreeMap<String, Route>) -> bool {
        self.checkers.set_routes(routes)
    }

    /// A checker was welcomed, or has ended. Returns the units whose devices it stands before.
    pub fn set_checker(&mut self, checker: &str, there: bool) -> Vec<String> {
        self.checkers.set_there(checker, there);
        let before = self.checkers.before(checker);
        let units = self.units.iter();
        units
            .filter(|(_, unit)| before.contains(unit.connection.as_str()))
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// The checkers before a device.
    pub fn checkers_of(&self, connection: &str, device: &str) -> BTreeSet<&str> {
        self.checkers.of(connection, device)
    }

    /// Whether all of them are there.
    pub fn is_checked(&self, connection: &str, device: &str) -> bool {
        self.checkers.are_there(connection, device)
    }

    /// The unit and the version of the kind of a device that is alive.
    pub fn place_of(&self, number: u64) -> Option<(&str, &KindVersion)> {
        if let Some((_, own, _)) = &self.host
            && *own == number
        {
            return Some((HOST, &self.host_kind()?.version));
        }
        self.units.iter().find_map(|(name, unit)| {
            let held = unit.devices.iter().find(|held| held.number == number)?;
            Some((name.as_str(), &self.kinds[held.kind].version))
        })
    }

    fn host_kind(&self) -> Option<&Package> {
        self.kinds
            .iter()
            .find(|kind| kind.version.name == TEXT_KIND)
    }

    fn host_device(&self, number: u64, epoch: u64) -> Option<Device> {
        Some(Device {
            number,
            name: HOST_TEXT.to_owned(),
            unit: HOST.to_owned(),
            kind: Some(self.host_kind()?.version.clone()),
            values: bytes::Bytes::new(),
            limits: Some(limits_of(&DeviceOffer::default())),
            more_lasting: Vec::new(),
            seen_on: String::new(),
            epoch,
            reachable: self.checkers.are_there(HOST, HOST_TEXT),
        })
    }

    /// Takes a registration of `connection`. It replaces one of the same unit, whose numbers are
    /// dead from then on. Its devices are not reachable until [`Registry::answered`].
    pub fn register(
        &mut self,
        connection: &str,
        register: RegisterUnit,
    ) -> Result<Registered, Refused> {
        let name = register.unit.as_str();
        let Some(spec) = self.connections.get(connection) else {
            return Err(Refused::new(
                UnitRefusal::Name,
                "the spec has no such connection",
            ));
        };
        let own = name == connection
            || name
                .strip_prefix(connection)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(is_part);
        if !own {
            return Err(Refused::new(
                UnitRefusal::Name,
                format!("`{name}` is not a unit of `{connection}`"),
            ));
        }
        let offered = register.reach();
        if offered == Reach::Unspecified {
            return Err(Refused::new(
                UnitRefusal::Reach,
                "it does not say where its actions have their effect",
            ));
        }
        let reach = spec
            .reach
            .filter(|&said| said as i32 > offered as i32)
            .unwrap_or(offered);

        let mut kinds = Vec::with_capacity(register.devices.len());
        for (index, offer) in register.devices.iter().enumerate() {
            let device = offer.name.as_str();
            let inside = device
                .strip_prefix(name)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(is_part);
            let twice = register.devices[..index]
                .iter()
                .any(|before| before.name == device);
            if !inside || twice {
                return Err(Refused::new(
                    UnitRefusal::Name,
                    format!("`{device}` is not one device of `{name}`"),
                ));
            }
            let seen_on = offer.seen_on.as_str();
            if !seen_on.is_empty() && register.devices.iter().all(|other| other.name != seen_on) {
                return Err(Refused::new(
                    UnitRefusal::Name,
                    format!("`{device}` is seen on `{seen_on}`, which the unit does not offer"),
                ));
            }
            kinds.push(self.kind_of(offer)?);
        }

        let identity = register.identity.unwrap_or_default();
        // A short one could be that of another thing, which would then be asked of actions it never
        // had.
        if !identity.mark.is_empty() && identity.mark.len() < MIN_MARK {
            return Err(Refused::new(
                UnitRefusal::Unspecified,
                format!("the mark of `{name}` has fewer than {MIN_MARK} bytes"),
            ));
        }
        let registration = self.next_registration;
        self.next_registration += 1;
        let mut numbers = Vec::with_capacity(kinds.len());
        let devices = register
            .devices
            .into_iter()
            .zip(kinds)
            .map(|(offer, kind)| {
                let number = self.next_number;
                self.next_number += 1;
                numbers.push(number);
                Held {
                    number,
                    offer,
                    kind,
                }
            })
            .collect();
        self.units.insert(
            register.unit,
            Unit {
                connection: connection.to_owned(),
                registration,
                identity,
                devices,
                epoch: self.epoch,
                reached: true,
                answered: false,
                away_since_ns: None,
            },
        );
        Ok(Registered {
            registration,
            numbers,
            epoch: self.epoch,
            reach,
        })
    }

    fn kind_of(&self, offer: &DeviceOffer) -> Result<usize, Refused> {
        let device = offer.name.as_str();
        let KindVersion {
            name,
            minor,
            digest,
        } = offer.kind.clone().unwrap_or_default();
        let index = self
            .kinds
            .iter()
            .position(|kind| kind.version.name == name && kind.version.minor == minor)
            .ok_or_else(|| {
                Refused::new(
                    UnitRefusal::Kind,
                    format!("`{device}`: the kind `{name}` minor {minor} is not known"),
                )
            })?;
        let package = &self.kinds[index];
        if package.version.digest != digest {
            return Err(Refused::new(
                UnitRefusal::Kind,
                format!("`{device}`: the digest is not that of `{name}` minor {minor}"),
            ));
        }
        let fits = match &package.values {
            Some(message) => {
                unknown_parts(message, &offer.values).is_ok_and(|unknown| unknown.is_empty())
            }
            None => offer.values.is_empty(),
        };
        if !fits {
            return Err(Refused::new(
                UnitRefusal::Values,
                format!("`{device}`: the values are not those of its kind"),
            ));
        }
        let takes_pieces = package
            .actions
            .values()
            .any(|action| action.piece.is_some());
        if takes_pieces != (limits_of(offer).max_ahead > 0) {
            return Err(Refused::new(
                UnitRefusal::Values,
                format!("`{device}`: `max_ahead` is for the kinds whose actions take pieces"),
            ));
        }
        Ok(index)
    }

    /// What the core asked after one registration is answered, or the time for it is over. It opens
    /// the unit only while that registration is the unit's present one. Says whether it was.
    pub fn answered(&mut self, connection: &str, unit: &str, registration: u64) -> bool {
        match self.units.get_mut(unit) {
            Some(unit) if unit.connection == connection && unit.registration == registration => {
                unit.answered = true;
                true
            }
            _ => false,
        }
    }

    /// The connection that has the unit, while it reaches it.
    pub fn reached_by(&self, unit: &str) -> Option<&str> {
        let unit = self.units.get(unit).filter(|unit| unit.reached)?;
        Some(&unit.connection)
    }

    /// Whether a connection has registered the unit.
    pub fn is_registered(&self, unit: &str) -> bool {
        self.units.contains_key(unit)
    }

    /// How long a unit of the connection may be away.
    pub fn away_limit_ns(&self, connection: &str) -> i64 {
        let said = self
            .connections
            .get(connection)
            .map_or(0, |connection| connection.away_limit_ms);
        let limit_ms = if said == 0 { DEFAULT_AWAY_MS } else { said };
        i64::try_from(limit_ms.saturating_mul(1_000_000)).unwrap_or(i64::MAX)
    }

    /// The connection says whether it reaches the unit. Says whether there is such a unit of it.
    pub fn reach(&mut self, connection: &str, unit: &str, reached: bool, now_ns: i64) -> bool {
        match self.units.get_mut(unit) {
            Some(unit) if unit.connection == connection => {
                unit.reached = reached;
                unit.away_since_ns = (!reached).then(|| unit.away_since_ns.unwrap_or(now_ns));
                true
            }
            _ => false,
        }
    }

    /// The unit is gone: its numbers are dead. Says whether the connection had it.
    pub fn withdraw(&mut self, connection: &str, unit: &str) -> bool {
        let had = self
            .units
            .get(unit)
            .is_some_and(|unit| unit.connection == connection);
        if had {
            self.units.remove(unit);
        }
        had
    }

    /// The connection ended: all its numbers are dead. Returns its units.
    pub fn lost(&mut self, connection: &str) -> Vec<String> {
        self.stopping.remove(connection);
        self.take(|unit| unit.connection == connection)
    }

    /// Takes out the units that were away for longer than the spec allows, and returns them.
    pub fn take_out_overdue(&mut self, now_ns: i64) -> Vec<String> {
        let limits: BTreeMap<&str, u64> = self
            .connections
            .iter()
            .map(|(name, connection)| {
                let limit = match connection.away_limit_ms {
                    0 => DEFAULT_AWAY_MS,
                    said => said,
                };
                (name.as_str(), limit)
            })
            .collect();
        let overdue: Vec<String> = self
            .units
            .iter()
            .filter(|(_, unit)| {
                unit.away_since_ns.is_some_and(|since| {
                    let limit_ms = limits.get(unit.connection.as_str()).copied();
                    let limit_ns = limit_ms
                        .unwrap_or(DEFAULT_AWAY_MS)
                        .saturating_mul(1_000_000);
                    u64::try_from(now_ns.saturating_sub(since)).is_ok_and(|gone| gone > limit_ns)
                })
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in &overdue {
            self.units.remove(name);
        }
        overdue
    }

    fn take(&mut self, which: impl Fn(&Unit) -> bool) -> Vec<String> {
        let taken: Vec<String> = self
            .units
            .iter()
            .filter(|(_, unit)| which(unit))
            .map(|(name, _)| name.clone())
            .collect();
        for name in &taken {
            self.units.remove(name);
        }
        taken
    }

    /// Voids what was decided before now on every device, as a halt does.
    pub fn raise_epochs(&mut self) {
        self.epoch += 1;
        for unit in self.units.values_mut() {
            unit.epoch = self.epoch;
        }
        if let Some((.., epoch)) = &mut self.host {
            *epoch = self.epoch;
        }
    }

    /// The holder of these devices is gone: they get a new epoch, so that what it sent and has not
    /// started does not start. Returns the epoch and the numbers each connection has, or nothing
    /// when the brain holds no device.
    pub fn release(&mut self, brain: &str) -> Option<Released> {
        let own = self
            .host
            .as_ref()
            .is_some_and(|(holder, ..)| holder == brain);
        let routed = self.connections.iter();
        let routed = routed.filter(|(_, connection)| connection.brain == brain);
        let names = routed.map(|(name, _)| name.clone()).collect();
        let released = self.raise(&names);
        if released.is_empty() && !own {
            return None;
        }
        self.epoch += 1;
        if own && let Some((.., epoch)) = &mut self.host {
            *epoch = self.epoch;
        }
        Some((self.epoch, released))
    }

    /// These connections go to another brain. Their devices get a new epoch and keep their numbers,
    /// and are not reachable until [`Registry::stopped`]. Returns what [`Registry::release`] does.
    pub fn hand_over(&mut self, connections: &BTreeSet<String>) -> Option<Released> {
        let released = self.raise(connections);
        if released.is_empty() {
            return None;
        }
        self.epoch += 1;
        for connection in released.keys() {
            self.stopping.insert(connection.clone(), self.epoch);
        }
        Some((self.epoch, released))
    }

    /// Gives the units of these connections the epoch after the present one. The caller takes it.
    fn raise(&mut self, connections: &BTreeSet<String>) -> BTreeMap<String, Vec<u64>> {
        let mut released: BTreeMap<String, Vec<u64>> = BTreeMap::new();
        for unit in self.units.values_mut() {
            if connections.contains(&unit.connection) {
                unit.epoch = self.epoch + 1;
                let numbers = released.entry(unit.connection.clone()).or_default();
                numbers.extend(unit.devices.iter().map(|held| held.number));
            }
        }
        released
    }

    /// The connection said that its devices stopped for this epoch. Says whether that opens units
    /// that were handed over.
    pub fn stopped(&mut self, connection: &str, epoch: u64) -> bool {
        let waits = self.stopping.get(connection);
        let over = waits.is_some_and(|&handed| epoch >= handed);
        if over {
            self.stopping.remove(connection);
        }
        over
    }

    /// This output of the brain before may still flow into a device that was handed over.
    pub fn keep(&mut self, device: &str, output: &str, now_ns: i64) {
        let kept = (device.to_owned(), output.to_owned());
        let due = now_ns.saturating_add(LONG_KEPT_NS);
        self.unstopped.entry(kept).or_insert(Some(due));
    }

    /// That output has ended. Says whether the device waited for it.
    pub fn let_go(&mut self, device: &str, output: &str) -> bool {
        let kept = (device.to_owned(), output.to_owned());
        self.unstopped.remove(&kept).is_some()
    }

    /// The devices that have waited long for the end of an output, each with that output's key. Each is
    /// named once.
    pub fn long_kept(&mut self, now_ns: i64) -> Vec<(String, String)> {
        let kept = self.unstopped.iter_mut();
        let long = kept.filter(|(_, due)| due.is_some_and(|due| now_ns >= due));
        long.map(|(kept, due)| {
            *due = None;
            kept.clone()
        })
        .collect()
    }

    /// The epoch the last raise gave every device.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Takes the connections and kinds of a new spec. The units of the connections whose settings
    /// changed, all of them when the kinds did, have to be lost before.
    pub fn reconfigure(&mut self, connections: BTreeMap<String, Connection>, kinds: Vec<Package>) {
        self.connections = connections;
        self.kinds = kinds;
    }

    /// Every unit, with its devices.
    pub fn units(&self) -> impl Iterator<Item = (String, Vec<Device>)> + '_ {
        self.units.iter().map(|(name, unit)| {
            let devices = unit
                .devices
                .iter()
                .map(|held| self.device(name, unit, held));
            (name.clone(), devices.collect())
        })
    }

    /// Who is told an event of a stream of a device of this connection, if the device is alive
    /// and its kind names the stream.
    pub fn stream(&self, connection: &str, number: u64, stream: &str) -> Option<StreamOf<'_>> {
        let (held, unit) = self
            .units
            .values()
            .filter(|unit| unit.connection == connection)
            .flat_map(|unit| unit.devices.iter().map(move |held| (held, unit)))
            .find(|(held, _)| held.number == number)?;
        let rule = &self.kinds[held.kind].streams.get(stream)?.rule;
        Some(StreamOf {
            brain: &self.connections.get(&unit.connection)?.brain,
            device: &held.offer.name,
            delivery: rule.delivery(),
        })
    }

    /// Whether a device of this number is alive.
    pub fn has_number(&self, number: u64) -> bool {
        let mut devices = self.units.values().flat_map(|unit| &unit.devices);
        devices.any(|held| held.number == number)
    }

    /// Whether what was decided on this device in this epoch still holds.
    pub fn holds(&self, number: u64, epoch: u64) -> bool {
        self.units.values().any(|unit| {
            unit.epoch == epoch && unit.devices.iter().any(|held| held.number == number)
        })
    }

    /// The action of this type of a unit's device, while the device is there.
    pub fn action_of(&self, unit: &str, device: &str, action_type: &str) -> Option<&Action> {
        let mut devices = self.units.get(unit)?.devices.iter();
        let held = devices.find(|held| held.offer.name == device)?;
        self.kinds[held.kind].actions.get(action_type)
    }

    /// The devices of the brain's routes whose kind it can use.
    pub fn devices_of(&self, brain: &str, kinds: &[KindVersion]) -> Vec<Device> {
        let mut devices: Vec<Device> = self
            .units
            .iter()
            .filter(|(_, unit)| self.routed(&unit.connection, brain))
            .flat_map(|(name, unit)| {
                unit.devices.iter().filter_map(move |held| {
                    let version = &self.kinds[held.kind].version;
                    let usable = kinds.iter().any(|kind| kind.name == version.name);
                    usable.then(|| self.device(name, unit, held))
                })
            })
            .collect();
        if let Some((holder, number, epoch)) = &self.host
            && holder == brain
            && let Some(device) = self.host_device(*number, *epoch)
            && kinds.iter().any(|kind| kind.name == TEXT_KIND)
        {
            devices.push(device);
        }
        devices.sort_by_key(|device| device.number);
        devices
    }

    fn device(&self, name: &str, unit: &Unit, held: &Held) -> Device {
        Device {
            number: held.number,
            name: held.offer.name.clone(),
            unit: name.to_owned(),
            kind: Some(self.kinds[held.kind].version.clone()),
            values: held.offer.values.clone(),
            limits: Some(limits_of(&held.offer)),
            more_lasting: held.offer.more_lasting.clone(),
            seen_on: held.offer.seen_on.clone(),
            epoch: unit.epoch,
            reachable: self.reachable(unit, &held.offer.name),
        }
    }

    fn reachable(&self, unit: &Unit, device: &str) -> bool {
        unit.reached
            && unit.answered
            && !self.stopping.contains_key(&unit.connection)
            && !self.unstopped.keys().any(|(kept, _)| kept == device)
            && self.checkers.are_there(&unit.connection, device)
    }

    /// Whether the devices of this connection are the brain's.
    pub fn routed(&self, connection: &str, brain: &str) -> bool {
        self.connections
            .get(connection)
            .is_some_and(|connection| connection.brain == brain)
    }

    /// The core's check of an action: the number is alive and is the device the content names,
    /// the brain holds it, its kind has the type, the epoch is the present one, the unit is reached,
    /// and the device has room. `open` says how many actions are open on the device of that name.
    pub fn admit(
        &self,
        brain: &str,
        content: &[u8],
        number: u64,
        epoch: u64,
        open: impl FnOnce(&str) -> u32,
    ) -> Result<Admitted<'_>, Denied> {
        let content = ActionContent::decode(content)
            .map_err(|_| deny(Refusal::Invalid, "the content is not an action"))?;
        if let Some((holder, own, current)) = &self.host
            && *own == number
        {
            return self.admit_host(holder == brain, content, epoch == *current);
        }
        let (name, unit, held) = self
            .units
            .iter()
            .find_map(|(name, unit)| {
                let held = unit.devices.iter().find(|held| held.number == number)?;
                Some((name, unit, held))
            })
            .ok_or(deny(Refusal::Gone, "no device has this number"))?;
        if held.offer.name != content.device {
            return Err(deny(
                Refusal::Gone,
                "the number is not that of the device the content names",
            ));
        }
        let action = self.kinds[held.kind].actions.get(&content.r#type);
        let held_by_brain = self.routed(&unit.connection, brain);
        if !held_by_brain && !action.is_some_and(|action| action.rule.needs_no_hold) {
            return Err(deny(Refusal::NotHeld, "the brain does not hold the device"));
        }
        let action = action.ok_or(deny(
            Refusal::NoSuchType,
            "the device's kind has no such action",
        ))?;
        if epoch != unit.epoch {
            return Err(deny(Refusal::OldEpoch, "the device's epoch is another"));
        }
        if !self.checkers.are_there(&unit.connection, &held.offer.name) {
            return Err(deny(Refusal::Away, NO_CHECKER));
        }
        if !self.reachable(unit, &held.offer.name) {
            let reason = "the unit is away, still asked or being handed over";
            return Err(deny(Refusal::Away, reason));
        }
        if open(&held.offer.name) >= limits_of(&held.offer).max_open_actions {
            return Err(deny(
                Refusal::TooManyOpen,
                "as many actions are open on the device as it allows",
            ));
        }
        Ok(Admitted {
            unit: name,
            identity: &unit.identity,
            connection: &unit.connection,
            device: &held.offer.name,
            more_lasting: held.offer.more_lasting.contains(&content.r#type),
            max_ahead: limits_of(&held.offer).max_ahead,
            action_type: content.r#type,
            action,
            checkers: self.checkers.of(&unit.connection, &held.offer.name),
        })
    }
}

impl Registry {
    /// The same check for the core's own device, which is always reached.
    fn admit_host(
        &self,
        held: bool,
        content: ActionContent,
        current: bool,
    ) -> Result<Admitted<'_>, Denied> {
        if content.device != HOST_TEXT {
            return Err(deny(
                Refusal::Gone,
                "the number is not that of the device the content names",
            ));
        }
        if !held {
            return Err(deny(Refusal::NotHeld, "the brain does not hold the device"));
        }
        let action = self
            .host_kind()
            .and_then(|kind| kind.actions.get(&content.r#type))
            .ok_or(deny(
                Refusal::NoSuchType,
                "the device's kind has no such action",
            ))?;
        if !current {
            return Err(deny(Refusal::OldEpoch, "the device's epoch is another"));
        }
        if !self.checkers.are_there(HOST, HOST_TEXT) {
            return Err(deny(Refusal::Away, NO_CHECKER));
        }
        Ok(Admitted {
            unit: HOST,
            identity: &HOST_IDENTITY,
            connection: HOST,
            device: HOST_TEXT,
            more_lasting: false,
            max_ahead: 0,
            action_type: content.r#type,
            action,
            checkers: self.checkers.of(HOST, HOST_TEXT),
        })
    }
}

/// One part of a name.
fn is_part(part: &str) -> bool {
    !part.is_empty() && !part.contains('.')
}

fn limits_of(offer: &DeviceOffer) -> DeviceLimits {
    let mut limits = offer.limits.clone().unwrap_or_default();
    if limits.max_open_actions == 0 {
        limits.max_open_actions = DEFAULT_MAX_OPEN;
    }
    limits
}
