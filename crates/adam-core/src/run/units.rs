//! The units of the connections: each is registered once the launcher says that it may be on this
//! machine, and dies with its connection, when it is withdrawn, or when it stays away too long.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::body::v1alpha1::{UnitState, event::Data};
use adam_contract::launcher::v1alpha1::{CheckUnit, UnitChecked, UnitGone, core_to_launcher};
use adam_contract::plugin::v1alpha1::{
    AskOpen, Reach, RegisterUnit, UnitReach, UnitRefusal, UnitRefused, UnitRegistered,
    UnitTakenOut, core_to_plugin,
};

use super::{Core, to_plugin};
use crate::devices::Connection;
use crate::journal::actions::GivenUp;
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

/// A registered unit.
struct Held {
    connection: String,
    reach: Reach,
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

    /// Whether the routes of a new spec say another thing of this connection.
    pub(super) fn route_changes(
        &self,
        connection: &str,
        routes: &BTreeMap<String, Connection>,
    ) -> bool {
        self.routes.get(connection) != routes.get(connection)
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
            // Refused by the list of devices itself, with its words.
            self.hold_unit(connection, register, true);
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
            let Some(reach) = self.units.held.get(&name).map(|held| held.reach) else {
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

    pub(super) fn unit_checked(&mut self, id: u64, checked: UnitChecked) {
        if let Some(name) = self.units.again.remove(&id) {
            if !checked.allowed
                && let Some(held) = self.units.held.remove(&name)
            {
                self.registry.withdraw(&held.connection, &name);
                self.unit_changed(&name, &checked.reason);
                self.refuse(&held.connection, &name, checked.reason);
                self.send_devices();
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
        if checked.allowed {
            let unit = pending.register.unit.clone();
            if !self.hold_unit(&pending.connection, pending.register, pending.reachable) {
                self.release(&unit);
            }
        } else {
            self.refuse(&pending.connection, &pending.register.unit, checked.reason);
        }
    }

    fn tell_connection(&self, connection: &str, message: core_to_plugin::Message) {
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

    /// Says whether it holds the unit now.
    fn hold_unit(&mut self, connection: &str, register: RegisterUnit, reachable: bool) -> bool {
        let unit = register.unit.clone();
        let identity = register.identity.clone().unwrap_or_default();
        let reach = self.units.reach(connection, register.reach());
        let registered = match self.registry.register(connection, register) {
            Ok(registered) => registered,
            Err(refused) => {
                let refused = UnitRefused {
                    unit,
                    refusal: refused.refusal.into(),
                    reason: refused.reason,
                };
                self.tell_connection(connection, core_to_plugin::Message::UnitRefused(refused));
                return false;
            }
        };
        let now = self.now();
        let kept = match self.journal.registered(&unit, &identity, now) {
            Ok(kept) => kept,
            Err(error) => {
                // Without the write the core does not know what to ask. The connection is started
                // again and registers anew.
                eprintln!("the registration of `{unit}` is not on the disk: {error}");
                self.registry.withdraw(connection, &unit);
                // Also one of the same name that this would have replaced.
                self.units.held.remove(&unit);
                self.give_up_on(connection, "its registration could not be written");
                return false;
            }
        };
        let held = Held {
            connection: connection.to_owned(),
            reach,
        };
        self.units.held.insert(unit.clone(), held);
        let answer = UnitRegistered {
            unit: unit.clone(),
            device_numbers: registered.numbers,
            epoch: registered.epoch,
        };
        self.tell_connection(connection, core_to_plugin::Message::UnitRegistered(answer));
        // Nothing is sent to a unit yet, so there is never anything to ask.
        let ask = AskOpen {
            unit: unit.clone(),
            sendings: Vec::new(),
        };
        self.tell_connection(connection, core_to_plugin::Message::AskOpen(ask));
        self.registry
            .answered(connection, &unit, registered.registration);
        if !reachable {
            self.registry.reach(connection, &unit, false, now);
        }
        self.unit_changed(&unit, "");
        self.deliver(kept.effects);
        self.send_devices();
        true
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
            self.unit_changed(&reach.unit, "");
            self.send_devices();
        }
    }

    pub(super) fn withdraw_unit(&mut self, connection: &str, unit: &str) {
        let waiting = self.units.pending.len();
        self.units
            .pending
            .retain(|pending| pending.connection != connection || pending.register.unit != unit);
        if self.registry.withdraw(connection, unit) {
            self.gone(unit, "its connection withdrew it");
            self.send_devices();
        } else if self.units.pending.len() < waiting {
            self.release(unit);
        }
    }

    /// The session of a connection is over, and its units with it.
    pub(super) fn connection_lost(&mut self, connection: &str) {
        let waiting: Vec<String> = self
            .units
            .pending
            .extract_if(.., |pending| pending.connection == connection)
            .map(|pending| pending.register.unit)
            .collect();
        let lost = self.registry.lost(connection);
        for unit in &lost {
            self.gone(unit, "its connection is over");
        }
        for unit in waiting.iter().filter(|unit| !lost.contains(unit)) {
            self.release(unit);
        }
        if !lost.is_empty() {
            self.send_devices();
        }
    }

    /// Has the launcher let go of a unit that it was asked about and that the core does not come
    /// to hold.
    fn release(&mut self, unit: &str) {
        let waited_for = self
            .units
            .pending
            .iter()
            .any(|pending| pending.register.unit == unit);
        if waited_for || self.units.held.contains_key(unit) {
            return;
        }
        let gone = UnitGone {
            unit: unit.to_owned(),
        };
        self.ask(core_to_launcher::Request::UnitGone(gone), Vec::new());
    }

    /// Tells the readers of the body what a unit is now, with why when it is not registered.
    fn unit_changed(&mut self, unit: &str, why: &str) {
        let devices = self.registry.units().find(|(name, _)| name == unit);
        let state = UnitState {
            unit: unit.to_owned(),
            registered: devices.is_some(),
            devices: devices.map(|(_, devices)| devices).unwrap_or_default(),
            reason: why.to_owned(),
        };
        self.happened(unit, Data::Unit(state));
    }

    fn gone(&mut self, unit: &str, why: &str) {
        self.unit_changed(unit, why);
        self.units.held.remove(unit);
        self.units.again.retain(|_, name| name != unit);
        let gone = UnitGone {
            unit: unit.to_owned(),
        };
        self.ask(core_to_launcher::Request::UnitGone(gone), Vec::new());
    }

    pub(super) fn take_out_overdue(&mut self) {
        let now = self.now();
        let overdue = self.registry.take_out_overdue(now);
        if overdue.is_empty() {
            return;
        }
        for unit in overdue {
            let effects = self.journal.open_of(&unit).and_then(|open| {
                self.journal
                    .give_up(&unit, &open, GivenUp::AwayTooLong, now)
            });
            match effects {
                Ok(effects) => self.deliver(effects),
                Err(error) => eprintln!("the ends of `{unit}` are not on the disk: {error}"),
            }
            if let Some(connection) = self.units.held.get(&unit).map(|h| h.connection.clone()) {
                let taken = UnitTakenOut { unit: unit.clone() };
                self.tell_connection(&connection, core_to_plugin::Message::UnitTakenOut(taken));
            }
            self.gone(&unit, "it was away too long");
        }
        self.send_devices();
    }
}
