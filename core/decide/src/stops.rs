//! Stop: one action, the devices of who is gone, or the whole body. A stop is sent before it is written, and is
//! said again until it is carried out.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{DeviceState, Stop, StopAll, StopOne, StopRelease, Stopped, Why, stop};

use crate::actions::Open;
use crate::links::Breach;
use crate::waits::STOPPED_US;
use crate::{ActionId, Core, Lane, LinkId, Out, Record, Then, Ticket};

/// Most stops of a session that the core remembers before the action has come.
const MOST_EARLY: usize = 64;
/// Most devices that one word lets go.
const MOST_RELEASED: usize = 64;

impl Core {
    /// Halts the body. It is done when the ticket is written, and the devices say on their own when they have
    /// stopped ([`Out::Stopped`]).
    pub fn halt(&mut self) -> Ticket {
        self.halts = self.halts.max(self.resumed) + 1;
        self.epoch += 1;
        let epoch = self.epoch;
        for open in self.open.values_mut() {
            open.stop = true;
        }
        for unit in self.units.keys().cloned().collect::<Vec<_>>() {
            self.stop_unit(&unit, epoch);
        }
        self.end_waiting(|_, _| true, Why::Halted);
        let ticket = self.write(Record::Halted(self.halts), Then::Halt);
        self.halt_is_input();
        self.tell_everybody();
        ticket
    }

    /// Ends this halt and those before it, once that is written. None: a halt came after it, it is over, or it is
    /// not on the disk itself yet.
    pub fn resume(&mut self, number: u64) -> Option<Ticket> {
        let is_written = !self.tickets.values().any(|then| matches!(then, Then::Halt));
        let is_last = is_written && self.halted() == Some(number);
        is_last.then(|| self.write(Record::Resumed(number), Then::Resume(number)))
    }

    pub(crate) fn resume_now(&mut self, number: u64) {
        self.resumed = self.resumed.max(number);
        if self.halted().is_none() {
            self.tell_everybody();
        }
    }

    /// Tells a unit that has just come that the body is halted.
    pub(crate) fn halt_unit(&mut self, unit: &str) {
        if self.halted().is_some() {
            self.epoch += 1;
            self.stop_unit(unit, self.epoch);
        }
    }

    fn stop_unit(&mut self, unit: &str, epoch: u32) {
        let at = self.link_of(unit);
        for device in self
            .devices
            .values_mut()
            .filter(|device| device.unit == unit)
        {
            device.epoch = epoch;
            device.freeing = at.map(|_| epoch);
        }
        let Some(link) = at else { return };
        let until_us = self.now.us + STOPPED_US;
        let Some(session) = self.up(link) else { return };
        // One word halts all units of a part.
        if session.stops.insert(epoch, (until_us, true)).is_none() {
            let what = Some(stop::What::Halt(StopAll::default()));
            self.send(link, Lane::Urgent, W::Stop(Stop { what, epoch }));
        }
    }

    /// A part says that something has to stop.
    pub(crate) fn stop(&mut self, link: LinkId, stop: Stop) -> Result<(), Breach> {
        let own = |core: &Self, id: &ActionId| {
            let origin = core
                .links
                .get(&link)
                .and_then(|to| to.up.as_ref())
                .map(|up| up.origin);
            origin == Some(id.origin)
        };
        match stop.what {
            Some(stop::What::One(one)) => {
                let Some(key) = one.key else {
                    return Err("a stop has no key".into());
                };
                let id = ActionId::from(key);
                if own(self, &id) {
                    self.remember_stop(link, id.number);
                    if self.mark_to_stop(id) {
                        self.send_stop(id);
                    }
                }
            }
            Some(stop::What::Release(release)) => {
                if release.devices.len() > MOST_RELEASED {
                    return Err("one stop lets go of more devices than it may".into());
                }
                let holds = |number: &&u32| {
                    self.devices
                        .get(number)
                        .is_some_and(|device| device.holder == Some(link))
                };
                let devices: BTreeSet<u32> =
                    release.devices.iter().filter(holds).copied().collect();
                let devices: Vec<u32> = devices.into_iter().collect();
                self.release(&devices);
            }
            _ if self.links.get(&link).is_some_and(|to| to.part.may_halt) => {
                self.halt();
            }
            // Who may not halt the body stops all that is its own.
            _ => {
                let all: Vec<ActionId> = self
                    .open
                    .keys()
                    .filter(|id| own(self, id))
                    .copied()
                    .collect();
                for id in all {
                    if self.mark_to_stop(id) {
                        self.send_stop(id);
                    }
                }
                // What it sent before this and comes later names a lower epoch.
                self.epoch += 1;
                let epoch = self.epoch;
                if let Some(session) = self.up(link) {
                    session.epoch = epoch;
                }
                for unit in self.units.keys().cloned().collect::<Vec<_>>() {
                    self.tell_one(&unit, link);
                }
            }
        }
        Ok(())
    }

    /// A part says a stop twice: before everything that waits, and behind the action itself. In between the
    /// action is not started when it comes.
    fn remember_stop(&mut self, link: LinkId, number: u64) {
        let is_open = |origin| self.open.contains_key(&ActionId { origin, number });
        let Some(session) = self.links.get(&link).and_then(|to| to.up.as_ref()) else {
            return;
        };
        let can_come = number > session.highest
            || session.unstarted.contains_key(&number)
            || is_open(session.origin);
        let Some(session) = self.up(link).filter(|session| session.origin != 0) else {
            return;
        };
        if session.early_stops.remove(&number) || !can_come {
            return;
        }
        session.early_stops.insert(number);
        if session.early_stops.len() > MOST_EARLY
            && let Some(first) = session.early_stops.pop_first()
        {
            // No stop is forgotten: then nothing up to this one is started that has not come yet.
            session.stopped_to = session.stopped_to.max(first);
        }
    }

    /// Tells the device side to stop one action: before all that waits, and once more behind the action itself,
    /// so that it does not wait for one that never comes.
    pub(crate) fn send_stop(&mut self, id: ActionId) {
        let Some((retry, Some(link))) = self.running_at(id) else {
            return;
        };
        self.say_stop(link, id, retry);
    }

    pub(crate) fn say_stop(&mut self, link: LinkId, id: ActionId, retry: u32) {
        let one = StopOne {
            key: Some(id.into()),
            retry,
        };
        let stop = Stop {
            what: Some(stop::What::One(one)),
            epoch: 0,
        };
        self.send(link, Lane::Urgent, W::Stop(stop.clone()));
        self.send(link, Lane::Sure, W::Stop(stop));
    }

    /// The session of a part is over. Nobody leads what it held, and nobody waits for what it wanted.
    pub(crate) fn user_gone(&mut self, link: LinkId) {
        let held = self
            .devices
            .iter()
            .filter(|(_, device)| device.holder == Some(link));
        let held: Vec<u32> = held.map(|(number, _)| *number).collect();
        let own = self.orphan(link);
        self.release(&held);
        for id in own {
            // Who remembers comes back for what the thing keeps for it.
            let goes_on = self.open.get(&id).is_some_and(Open::goes_on_alone);
            if !(goes_on && self.remembers(id)) && self.mark_to_stop(id) {
                self.send_stop(id);
            }
        }
    }

    /// These devices lose who held them. The next one gets each when it has said that it stopped.
    fn release(&mut self, devices: &[u32]) {
        if devices.is_empty() {
            return;
        }
        self.end_waiting(|_, device| devices.contains(&device), Why::OldEpoch);
        let mut at = BTreeMap::<LinkId, Vec<u32>>::new();
        for number in devices {
            let Some(device) = self.devices.get(number) else {
                continue;
            };
            // One that has not answered the last stop is stopping already, and nothing went to it since.
            if let Some(link) = self.link_of(&device.unit)
                && device.freeing.is_none()
            {
                at.entry(link).or_default().push(*number);
            }
        }
        // Who is away made itself safe, so an epoch is enough.
        self.epoch += 1;
        for number in devices {
            if let Some(device) = self.devices.get_mut(number) {
                (device.holder, device.epoch) = (None, self.epoch);
            }
        }
        let until_us = self.now.us + STOPPED_US;
        for (link, numbers) in at {
            // Each number takes at most 5 bytes, and the rest of the word less than 32.
            let most = self
                .up(link)
                .map_or(1, |to| to.room_for(32) / 5)
                .clamp(1, MOST_RELEASED);
            for some in numbers.chunks(most) {
                self.epoch += 1;
                let epoch = self.epoch;
                let mut local = Vec::new();
                for number in some {
                    if let Some(device) = self.devices.get_mut(number) {
                        (device.epoch, device.freeing) = (epoch, Some(epoch));
                        local.push(device.number);
                    }
                }
                if let Some(session) = self.up(link) {
                    session.stops.insert(epoch, (until_us, false));
                }
                let what = StopRelease {
                    devices: local,
                    handed_over: false,
                };
                let what = Some(stop::What::Release(what));
                self.send(link, Lane::Urgent, W::Stop(Stop { what, epoch }));
            }
        }
        self.assign_holders();
        self.tell_everybody();
    }

    /// A device side says that it has stopped.
    pub(crate) fn stopped(&mut self, link: LinkId, stopped: Stopped) -> Result<(), Breach> {
        let Some(session) = self.up(link) else {
            return Ok(());
        };
        let Some((_, halt)) = session.stops.get(&stopped.epoch).copied() else {
            return Ok(());
        };
        if !stopped.more {
            // A halt answers for every stop before it.
            session
                .stops
                .retain(|epoch, _| *epoch > stopped.epoch || !halt && *epoch != stopped.epoch);
        }
        let unsure: Vec<u32> = stopped
            .unsure_devices
            .iter()
            .filter_map(|number| self.given_by(link, *number))
            .collect();
        for number in &unsure {
            if let Some(device) = self.devices.get_mut(number) {
                // Until the device side says anew how it is.
                device.state = DeviceState::Away;
            }
        }
        if !stopped.more {
            let here: Vec<u32> = self
                .devices
                .iter()
                .filter(|(_, device)| self.link_of(&device.unit) == Some(link))
                .map(|(number, _)| *number)
                .collect();
            for number in here {
                let Some(device) = self.devices.get_mut(&number) else {
                    continue;
                };
                let answers = |epoch| epoch == stopped.epoch || halt && epoch < stopped.epoch;
                if device.freeing.is_some_and(answers) {
                    device.freeing = None;
                }
            }
        }
        self.out.push(Out::Stopped {
            link,
            unsure: stopped.unsure.into_iter().map(ActionId::from).collect(),
            unsure_devices: unsure,
        });
        self.tell_everybody();
        Ok(())
    }
}
