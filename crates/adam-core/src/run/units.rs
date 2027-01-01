//! The units of the connections: each is registered once the launcher says that it may be on this
//! machine, and dies with its connection, when it is withdrawn, or when it stays away too long.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::OwnedFd;

use adam_contract::body::v1alpha1::{UnitState, event::Data};
use adam_contract::launcher::v1alpha1::{CheckUnit, UnitChecked, core_to_launcher};
use adam_contract::plugin::v1alpha1::{
    AskOpen, HaltToPlugin, OpenSending, Reach, RegisterUnit, Release, Role, UnitReach, UnitRefusal,
    UnitRefused, UnitRegistered, UnitTakenOut, core_to_plugin, halt_to_plugin,
};
use rustix::fs::{FlockOperation, flock};

use super::{Core, to_plugin};
use crate::devices::{Connection, Released};
use crate::pools::SLOT_READERS;
use crate::queue::Class;

/// A registration that waits for the launcher's word.
struct Pending {
    connection: String,
    register: RegisterUnit,
    /// What the connection said last of whether the unit is reached.
    reachable: bool,
    /// The request that asks, while one is on its way.
    asked: Option<u64>,
}

/// The lock that keeps every brain with a key off this machine.
struct Outside(OwnedFd);

impl Drop for Outside {
    /// Closing alone would leave it held for as long as a process that the launcher is just starting
    /// has a copy of the file.
    fn drop(&mut self) {
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

/// The launcher's word that a unit may be here.
struct Allowed {
    reach: Reach,
    /// There is one exactly when the unit acts on this machine outside a box.
    _outside: Option<Outside>,
}

impl Allowed {
    /// Reads the answer about a unit of this reach, or says why it may not be here.
    fn read(reach: Reach, checked: UnitChecked, files: Vec<OwnedFd>) -> Result<Self, String> {
        if !checked.allowed {
            return Err(checked.reason);
        }
        let outside = if reach == Reach::ThisMachine {
            let [lock] = <[OwnedFd; 1]>::try_from(files).map_err(|files| {
                format!(
                    "it acts on this machine outside a box, and the launcher gave {} locks for it \
                     where one is due",
                    files.len()
                )
            })?;
            Some(Outside(lock))
        } else {
            None
        };
        Ok(Self {
            reach,
            _outside: outside,
        })
    }
}

/// A registered unit.
struct Held {
    connection: String,
    allowed: Allowed,
}

pub(super) struct Units {
    routes: BTreeMap<String, Connection>,
    pending: Vec<Pending>,
    held: BTreeMap<String, Held>,
    /// The requests that ask again after a new connection to the launcher.
    again: BTreeMap<u64, String>,
    /// The units whose second look could not be asked yet.
    to_ask: BTreeSet<String>,
}

impl Units {
    pub(super) fn new(routes: BTreeMap<String, Connection>) -> Self {
        Self {
            routes,
            pending: Vec::new(),
            held: BTreeMap::new(),
            again: BTreeMap::new(),
            to_ask: BTreeSet::new(),
        }
    }

    /// Takes the routes of a new spec.
    pub(super) fn set_routes(&mut self, routes: BTreeMap<String, Connection>) {
        self.routes = routes;
    }

    /// Whether the routes of a new spec say another thing of this connection, but for its brain:
    /// another one gets it by a hand over.
    pub(super) fn route_changes(
        &self,
        connection: &str,
        routes: &BTreeMap<String, Connection>,
    ) -> bool {
        match (self.routes.get(connection), routes.get(connection)) {
            (Some(was), Some(is)) => !was.is_same_for_another_brain(is),
            (was, is) => was.is_some() != is.is_some(),
        }
    }

    /// Whether the unit is this connection's.
    pub(super) fn holds(&self, connection: &str, unit: &str) -> bool {
        self.held
            .get(unit)
            .is_some_and(|held| held.connection == connection)
    }

    /// Whether the unit is another connection's.
    pub(super) fn held_by_another(&self, connection: &str, unit: &str) -> bool {
        self.held
            .get(unit)
            .is_some_and(|held| held.connection != connection)
    }

    /// Whether the launcher has answered for every unit since it was connected to.
    pub(super) fn checked_again(&self) -> bool {
        self.again.is_empty() && self.to_ask.is_empty()
    }

    /// Where the actions of a unit would have their effect: the wider of what it and the spec say.
    fn reach(&self, connection: &str, offered: Reach) -> Reach {
        self.routes
            .get(connection)
            .and_then(|route| route.reach)
            .filter(|&said| said as i32 > offered as i32)
            .unwrap_or(offered)
    }
}

fn check(unit: &str, reach: Reach) -> core_to_launcher::Request {
    core_to_launcher::Request::CheckUnit(CheckUnit {
        unit: unit.to_owned(),
        reach: reach.into(),
    })
}

impl Core {
    pub(super) fn register_unit(&mut self, connection: &str, register: RegisterUnit) {
        if register.reach() == Reach::Unspecified {
            let reason = "it does not say where its actions have their effect";
            self.refuse(connection, &register.unit, reason.to_owned());
            return;
        }
        let reach = self.units.reach(connection, register.reach());
        let asked = self.ask(check(&register.unit, reach), Vec::new());
        self.units.pending.push(Pending {
            connection: connection.to_owned(),
            register,
            reachable: true,
            asked,
        });
    }

    /// Asks again for every unit, before anything is started on a new connection.
    pub(super) fn check_units_again(&mut self) {
        self.units.again.clear();
        self.units.to_ask = self.units.held.keys().cloned().collect();
        while let Some(name) = self.units.to_ask.pop_first() {
            let Some(reach) = self.units.held.get(&name).map(|held| held.allowed.reach) else {
                continue;
            };
            if let Some(id) = self.ask(check(&name, reach), Vec::new()) {
                self.units.again.insert(id, name);
            }
        }
        for index in 0..self.units.pending.len() {
            let pending = &self.units.pending[index];
            let reach = self
                .units
                .reach(&pending.connection, pending.register.reach());
            let request = check(&pending.register.unit, reach);
            let asked = self.ask(request, Vec::new());
            self.units.pending[index].asked = asked;
        }
    }

    /// `files` came with the answer. One that nothing here takes is closed.
    pub(super) fn unit_checked(&mut self, id: u64, checked: UnitChecked, files: Vec<OwnedFd>) {
        if let Some(name) = self.units.again.remove(&id) {
            if let Some(held) = self.units.held.get_mut(&name) {
                match Allowed::read(held.allowed.reach, checked, files) {
                    Ok(allowed) => held.allowed = allowed,
                    Err(reason) => self.take_out(&name, &reason),
                }
            }
            return;
        }
        let Some(index) = self
            .units
            .pending
            .iter()
            .position(|pending| pending.asked == Some(id))
        else {
            return;
        };
        let pending = self.units.pending.remove(index);
        let reach = self
            .units
            .reach(&pending.connection, pending.register.reach());
        match Allowed::read(reach, checked, files) {
            Ok(allowed) => self.hold_unit(pending, allowed),
            Err(reason) => self.refuse(&pending.connection, &pending.register.unit, reason),
        }
    }

    /// The launcher does not allow the unit any more.
    fn take_out(&mut self, unit: &str, reason: &str) {
        let Some(held) = self.units.held.get(unit) else {
            return;
        };
        let connection = held.connection.clone();
        self.registry.withdraw(&connection, unit);
        self.units.held.remove(unit);
        self.give_up_open(unit);
        self.unit_changed(unit, reason);
        let taken = UnitTakenOut {
            unit: unit.to_owned(),
        };
        self.tell_connection(&connection, core_to_plugin::Message::UnitTakenOut(taken));
        self.send_devices();
    }

    pub(super) fn tell_connection(&self, connection: &str, message: core_to_plugin::Message) {
        if let Some(session) = self
            .plugins
            .get(connection)
            .and_then(|slot| slot.session.as_ref())
        {
            session.send(Class::Ordered(0), to_plugin(message));
        }
    }

    fn refuse(&self, connection: &str, unit: &str, reason: String) {
        let refused = UnitRefused {
            unit: unit.to_owned(),
            refusal: UnitRefusal::Reach.into(),
            reason,
        };
        self.tell_connection(connection, core_to_plugin::Message::UnitRefused(refused));
    }

    fn hold_unit(&mut self, pending: Pending, allowed: Allowed) {
        let Pending {
            connection,
            register,
            reachable,
            asked: _,
        } = pending;
        let connection = connection.as_str();
        let unit = register.unit.clone();
        let identity = register.identity.clone().unwrap_or_default();
        let registered = match self.registry.register(connection, register) {
            Ok(registered) => registered,
            Err(refused) => {
                let refused = UnitRefused {
                    unit,
                    refusal: refused.refusal.into(),
                    reason: refused.reason,
                };
                self.tell_connection(connection, core_to_plugin::Message::UnitRefused(refused));
                return;
            }
        };
        let now = self.now();
        let kept = match self.journal.registered(&unit, &identity, now) {
            Ok(kept) => kept,
            Err(error) => {
                // Without the write the core does not know what to ask. The connection is started
                // again and registers anew.
                crate::log::line(format_args!(
                    "the registration of `{unit}` is not on the disk: {error}"
                ));
                self.registry.withdraw(connection, &unit);
                self.note_gone(&unit, connection);
                // Also one of the same name that this would have replaced.
                self.units.held.remove(&unit);
                self.give_up_on(connection, "its registration could not be written");
                return;
            }
        };
        let held = Held {
            connection: connection.to_owned(),
            allowed,
        };
        self.units.held.insert(unit.clone(), held);
        let answer = UnitRegistered {
            unit: unit.clone(),
            device_numbers: registered.numbers,
            epoch: registered.epoch,
            slot_readers: SLOT_READERS,
        };
        self.tell_connection(connection, core_to_plugin::Message::UnitRegistered(answer));
        let sendings = kept.ask.iter().map(|asked| OpenSending {
            repeat_key: asked.key.as_str().to_owned(),
            sending: asked.sending,
            device: asked.device.clone(),
            r#type: asked.action_type.clone(),
            output_from: self.output_to(&asked.key),
        });
        let ask = AskOpen {
            unit: unit.clone(),
            sendings: sendings.collect(),
        };
        self.tell_connection(connection, core_to_plugin::Message::AskOpen(ask));
        let asked = kept.ask.into_iter().map(|asked| (asked.key, asked.sending));
        self.await_answers(&unit, connection, registered.registration, asked.collect());
        if !reachable {
            self.registry.reach(connection, &unit, false, now);
        }
        self.forget_keys(&unit, &kept.forget);
        self.send_erase(&unit);
        self.unit_changed(&unit, "");
        self.deliver(kept.effects);
        self.send_devices();
    }

    pub(super) fn unit_reach(&mut self, connection: &str, reach: &UnitReach) {
        let now = self.now();
        for pending in &mut self.units.pending {
            if pending.connection == connection && pending.register.unit == reach.unit {
                pending.reachable = reach.reachable;
            }
        }
        if self
            .registry
            .reach(connection, &reach.unit, reach.reachable, now)
        {
            if reach.reachable {
                self.send_due(&reach.unit);
            }
            self.unit_changed(&reach.unit, "");
            self.send_devices();
        }
    }

    pub(super) fn withdraw_unit(&mut self, connection: &str, unit: &str) {
        self.units
            .pending
            .retain(|pending| pending.connection != connection || pending.register.unit != unit);
        if self.registry.withdraw(connection, unit) {
            self.note_gone(unit, connection);
            self.gone(unit, "its connection withdrew it");
            self.send_devices();
        }
    }

    /// The session of a connection is over, and its units with it.
    pub(super) fn connection_lost(&mut self, connection: &str) {
        self.release_of(connection);
        self.slots_of_session_over(connection);
        self.units
            .pending
            .retain(|pending| pending.connection != connection);
        let lost = self.registry.lost(connection);
        for unit in &lost {
            self.note_gone(unit, connection);
            self.gone(unit, "its connection is over");
        }
        if !lost.is_empty() {
            self.send_devices();
        }
    }

    /// When the plugin was a brain that had been started: what it sent and has not started does
    /// not start.
    fn release_of(&mut self, plugin: &str) {
        let Some(slot) = self.plugins.get_mut(plugin) else {
            return;
        };
        if slot.wanted.role != Role::Brain || !slot.brain.take_started() {
            return;
        }
        if let Some(released) = self.registry.release(plugin) {
            self.tell_released(released, false);
            self.send_devices();
        }
    }

    /// Gives the connections that a new spec leads to another brain to that one. They go on running.
    /// What the brain before had flowing out is cut off by them, and it hears of each end.
    pub(super) fn hand_over(&mut self, routes: &BTreeMap<String, Connection>) {
        let mut connections = BTreeSet::new();
        for (name, was) in &self.units.routes {
            if routes.get(name).is_some_and(|is| is.brain != was.brain) {
                connections.insert(name.clone());
            }
        }
        if let Some(released) = self.registry.hand_over(&connections) {
            self.tell_released(released, true);
        }
    }

    fn tell_released(&mut self, (epoch, released): Released, handed_over: bool) {
        let now = self.now();
        for (connection, device_numbers) in released {
            let Some(slot) = self.plugins.get_mut(&connection) else {
                continue;
            };
            if let Some(session) = &slot.session
                && slot.watch.is_running()
            {
                let release = Release {
                    device_numbers,
                    epoch,
                    handed_over,
                };
                session.halt(&HaltToPlugin {
                    message: Some(halt_to_plugin::Message::Release(release)),
                });
                slot.watch.halt_sent(epoch, now);
            }
        }
        self.take_old_pieces_back();
    }

    /// From now on the unit's actions wait for it only as long as after a loss.
    fn note_gone(&mut self, unit: &str, connection: &str) {
        let limit = self.registry.away_limit_ns(connection);
        let due = self.now().saturating_add(limit);
        self.actions.unit_gone(unit, due);
        if self.list_unanswered() {
            self.halt_changed();
        }
    }

    /// Tells the readers of the body what a unit is now, with why when it is not registered.
    pub(super) fn unit_changed(&mut self, unit: &str, why: &str) {
        let devices = self.registry.units().find(|(name, _)| name == unit);
        let state = UnitState {
            unit: unit.to_owned(),
            registered: devices.is_some(),
            devices: devices.map(|(_, devices)| devices).unwrap_or_default(),
            reason: why.to_owned(),
        };
        self.happened(unit, Data::Unit(state));
    }

    /// The numbers of a unit are dead, so its lock may go.
    fn gone(&mut self, unit: &str, why: &str) {
        self.unit_changed(unit, why);
        self.units.held.remove(unit);
        self.units.again.retain(|_, name| name != unit);
    }

    pub(super) fn take_out_overdue(&mut self) {
        let now = self.now();
        let overdue = self.registry.take_out_overdue(now);
        if overdue.is_empty() {
            return;
        }
        for unit in overdue {
            self.give_up_open(&unit);
            if let Some(connection) = self.units.held.get(&unit).map(|h| h.connection.clone()) {
                let taken = UnitTakenOut { unit: unit.clone() };
                self.tell_connection(&connection, core_to_plugin::Message::UnitTakenOut(taken));
            }
            self.gone(&unit, "it was away too long");
        }
        self.send_devices();
    }
}
