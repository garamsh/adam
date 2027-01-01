//! A brain: what it starts from, what it is told, and the writes of its state.

use adam_contract::body::v1alpha1::{ActionLearned, InputTaken, event::Data};
use adam_contract::core::v1alpha1::{Device, End, KindVersion, Trust};
use adam_contract::plugin::v1alpha1::{
    ActionEnd, ActionState, BodyState, BrainStart, CaughtUp, DeviceList, NotStarted, Role,
    StatePart, StateRecord, StateRefusal, StateRefused, StateSnapshot, StateStored, StateWrite,
    action_state, core_to_plugin, input::What, late_answer, state_refused, state_stored,
    state_write,
};
use bytes::{Bytes, BytesMut};
use std::cell::Cell;
use std::collections::BTreeSet;

use super::session::Session;
use super::streams::key_of;
use super::{Core, to_plugin};
use crate::journal::actions::Ending;
use crate::journal::brains;
use crate::journal::{BrainInput, Effects, JournalError};
use crate::key::RepeatKey;
use crate::queue::Class;

/// Most of a state that goes into one part.
const PART: usize = 8 * 1024 * 1024;
/// Most bytes of one write. More is a fault of the brain.
const MOST_WRITTEN: usize = 256 * 1024 * 1024;

/// What the present session of a brain holds.
#[derive(Default)]
pub(super) struct Brain {
    /// The kinds it can use.
    kinds: Vec<KindVersion>,
    /// The devices it was told last.
    devices: Vec<Device>,
    /// The write whose parts are still coming.
    writing: Option<(state_write::What, BytesMut)>,
    /// It was told all that was kept for it.
    started: bool,
    /// It was told something untrusted, or may have read it elsewhere. Only a brain without its old
    /// state starts without the mark again.
    tainted: Cell<bool>,
}

impl Brain {
    /// Notes what the message, which it is told now, brings with it.
    fn hears(&self, message: &core_to_plugin::Message) {
        if taints(message) {
            self.tainted.set(true);
        }
    }

    /// Whether it had been started, which it has not been from now on.
    pub(super) fn take_started(&mut self) -> bool {
        std::mem::take(&mut self.started)
    }
}

/// The parts of a state.
fn parts(content: &Bytes) -> impl Iterator<Item = StatePart> {
    let count = content.len().div_ceil(PART).max(1);
    (0..count).map(move |index| {
        let end = content.len().min((index + 1) * PART);
        StatePart {
            data: content.slice(index * PART..end),
            last: index + 1 == count,
        }
    })
}

/// Whether the end or the progress of an action brings what somebody else wrote: the content of a file,
/// what a command printed, the words of a server.
fn end_taints(end: &End) -> bool {
    !end.detail.is_empty() || !end.message.is_empty()
}

/// Whether a brain that is told this has read something that the spec does not trust.
fn taints(message: &core_to_plugin::Message) -> bool {
    use core_to_plugin::Message as Told;
    match message {
        Told::StreamEvent(event) => event.trust() != Trust::Trusted,
        Told::ActionOutput(_) => true,
        Told::ActionEnd(ActionEnd { end: Some(end), .. }) => end_taints(end),
        Told::ActionState(ActionState { state, .. }) => match state {
            Some(action_state::State::Ended(end)) => end_taints(end),
            Some(action_state::State::Running(running)) => !running.detail.is_empty(),
            _ => false,
        },
        Told::Input(input) => match &input.what {
            Some(What::Said(said)) => said.trust() != Trust::Trusted,
            Some(What::LateAnswer(answer)) => match &answer.answer {
                Some(late_answer::Answer::Ended(end)) => end_taints(end),
                Some(late_answer::Answer::Running(running)) => !running.detail.is_empty(),
                _ => false,
            },
            // A plugin may say why.
            Some(What::Halted(halted)) => halted.by != "host" && !halted.reason.is_empty(),
            Some(What::Cancel(_)) | None => false,
        },
        _ => false,
    }
}

fn action_end(ending: Ending) -> core_to_plugin::Message {
    core_to_plugin::Message::ActionEnd(ActionEnd {
        repeat_key: ending.key.as_str().to_owned(),
        end: Some(ending.end),
    })
}

impl Core {
    /// Tells a plugin that is a brain something, after all that it was told before.
    pub(super) fn tell_brain(&self, name: &str, message: core_to_plugin::Message) {
        // A device has no number 0: nothing takes these back.
        self.tell_as(Class::Ordered(0), name, message);
    }

    /// As [`Core::tell_brain`], and before all events and outputs that were not written yet.
    fn tell_first(&self, name: &str, message: core_to_plugin::Message) {
        self.tell_as(Class::Fence, name, message);
    }

    pub(super) fn tell_as(&self, class: Class, name: &str, message: core_to_plugin::Message) {
        if let Some(slot) = self.plugins.get(name)
            && let Some(session) = &slot.session
        {
            slot.brain.hears(&message);
            session.send(class, to_plugin(message));
        }
    }

    /// Whether a brain may have read something untrusted.
    pub(super) fn is_tainted(&self, brain: &str) -> bool {
        self.plugins
            .get(brain)
            .is_none_or(|slot| slot.brain.tainted.get())
    }

    /// The session of a brain that has been told all that was kept.
    pub(super) fn caught_up_session(&self, name: &str) -> Option<&Session> {
        let slot = self.plugins.get(name).filter(|slot| slot.brain.started)?;
        slot.session.as_ref()
    }

    /// The brains that have been told all that was kept, and so are told what changes.
    fn started_brains(&self) -> Vec<String> {
        self.plugins
            .iter()
            .filter(|(_, slot)| slot.wanted.role == Role::Brain && slot.brain.started)
            .filter(|(_, slot)| slot.session.is_some())
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// Whether the brain was told of a device of this number.
    pub(super) fn brain_has(&self, name: &str, number: u64) -> bool {
        self.plugins
            .get(name)
            .is_some_and(|slot| slot.brain.devices.iter().any(|held| held.number == number))
    }

    /// Sends what was kept for a brain that said hello, in the order of the contract.
    pub(super) fn start_brain(&mut self, name: &str, kinds: Vec<KindVersion>) {
        let kept = self.journal.brain_start(name).and_then(|_| {
            let kept = self.journal.kept(name)?;
            kept.ok_or_else(|| JournalError::Broken("the brain is not there".to_owned()))
        });
        let kept = match kept {
            Ok(kept) => kept,
            Err(error) => {
                crate::log::line(format_args!("`{name}` cannot start: {error}"));
                self.give_up_on(name, "its state cannot be read or begun");
                return;
            }
        };
        let devices = self.registry.devices_of(name, &kinds);
        let numbers = devices.iter().map(|device| device.number).collect();
        let events = self.latest_of(&numbers);
        if let Some(slot) = self.plugins.get_mut(name) {
            slot.brain.kinds = kinds;
            slot.brain.devices = devices.clone();
            slot.brain.started = true;
            let tainted = kept.start.tainted || slot.wanted.reads_outside;
            slot.brain.tainted.set(tainted);
        }
        let start = BrainStart {
            key_prefix: kept.start.key_prefix,
            next_record: kept.start.next_record,
        };
        self.tell_brain(name, core_to_plugin::Message::BrainStart(start));
        if let Some((last_record, content)) = kept.snapshot {
            for part in parts(&content) {
                let snapshot = StateSnapshot {
                    last_record,
                    part: Some(part),
                };
                self.tell_brain(name, core_to_plugin::Message::StateSnapshot(snapshot));
            }
        }
        for (number, content) in kept.records {
            for part in parts(&content) {
                let record = StateRecord {
                    number,
                    part: Some(part),
                };
                self.tell_brain(name, core_to_plugin::Message::StateRecord(record));
            }
        }
        let halted = self.halted.is_some();
        self.tell_brain(
            name,
            core_to_plugin::Message::BodyState(BodyState { halted }),
        );
        self.tell_first(
            name,
            core_to_plugin::Message::DeviceList(DeviceList { devices }),
        );
        for event in events {
            self.tell_brain(name, core_to_plugin::Message::StreamEvent(event));
        }
        for input in kept.inputs {
            self.tell_brain(name, core_to_plugin::Message::Input(input));
        }
        for ending in kept.ends {
            self.tell_brain(name, action_end(ending));
        }
        self.tell_first(name, core_to_plugin::Message::CaughtUp(CaughtUp {}));
    }

    /// Sends each brain its devices, where they changed, with the last events of the state streams of
    /// those that are new to it.
    pub(super) fn send_devices(&mut self) {
        for name in self.started_brains() {
            let Some(slot) = self.plugins.get_mut(&name) else {
                continue;
            };
            let devices = self.registry.devices_of(&name, &slot.brain.kinds);
            if devices == slot.brain.devices {
                continue;
            }
            let had: BTreeSet<u64> = slot.brain.devices.iter().map(|held| held.number).collect();
            slot.brain.devices = devices.clone();
            let new = devices.iter().map(|device| device.number);
            let new = new.filter(|number| !had.contains(number)).collect();
            let list = DeviceList { devices };
            self.tell_first(&name, core_to_plugin::Message::DeviceList(list));
            for event in self.latest_of(&new) {
                // After the list, and a newer event of the stream takes the place of this one.
                let class = Class::State(key_of(&event));
                self.tell_as(class, &name, core_to_plugin::Message::StreamEvent(event));
            }
        }
    }

    pub(super) fn send_body_state(&self) {
        let halted = self.halted.is_some();
        for name in self.started_brains() {
            let state = BodyState { halted };
            self.tell_brain(&name, core_to_plugin::Message::BodyState(state));
        }
    }

    /// Sends what a write lets the core send to the brains. A brain that does not run is told when
    /// it starts.
    pub(super) fn deliver(&mut self, effects: Effects) {
        let brains = self.started_brains();
        for BrainInput { brain, input } in effects.inputs {
            if let Some(What::LateAnswer(answer)) = &input.what {
                let learned = ActionLearned {
                    answer: Some(answer.clone()),
                };
                self.action_learned(&brain, learned);
            }
            let taken = InputTaken {
                brain: brain.clone(),
                input: Some(input.clone()),
            };
            self.happened("core", Data::Input(taken));
            if brains.contains(&brain) {
                self.tell_brain(&brain, core_to_plugin::Message::Input(input));
            }
        }
        for started in effects.started {
            if brains.contains(&started.brain) {
                let state = ActionState {
                    repeat_key: started.key.as_str().to_owned(),
                    state: Some(action_state::State::Running(started.running)),
                };
                self.tell_brain(&started.brain, core_to_plugin::Message::ActionState(state));
            }
        }
        for ending in effects.ends {
            self.action_ended(&ending.brain, &ending.key, &ending.end);
            if brains.contains(&ending.brain)
                && let Some(slot) = self.plugins.get(&ending.brain)
                && let Some(session) = &slot.session
            {
                // The output that still waits goes before the end.
                let stream = ending.key.as_str().to_owned();
                let end = action_end(ending);
                slot.brain.hears(&end);
                session.send_after(&stream, to_plugin(end));
            }
        }
        self.send_stops(effects.stops);
        for unstarted in effects.not_started {
            if brains.contains(&unstarted.brain) {
                let state = ActionState {
                    repeat_key: unstarted.key.as_str().to_owned(),
                    state: Some(action_state::State::NotStarted(NotStarted {})),
                };
                self.tell_brain(
                    &unstarted.brain,
                    core_to_plugin::Message::ActionState(state),
                );
            }
        }
    }

    pub(super) fn state_write(&mut self, name: &str, write: StateWrite) {
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        let (Some(what), Some(part), true) = (write.what, write.part, slot.brain.started) else {
            self.give_up_on(name, "it wrote nothing, or before it was told its state");
            return;
        };
        let mut content = match slot.brain.writing.take() {
            None => BytesMut::new(),
            Some((before, content)) if before == what => content,
            Some(_) => {
                self.give_up_on(name, "it began a write inside another");
                return;
            }
        };
        if content.len() + part.data.len() > MOST_WRITTEN {
            self.give_up_on(name, "its write is too large");
            return;
        }
        content.extend_from_slice(&part.data);
        if !part.last {
            slot.brain.writing = Some((what, content));
            return;
        }
        let content = content.freeze();
        let write = match what {
            state_write::What::Record(number) => {
                let keys = write.settled_keys.iter().map(|key| RepeatKey::parse(key));
                let Ok(settled_keys) = keys.collect() else {
                    self.give_up_on(name, "it settled what is no repeat key");
                    return;
                };
                brains::StateWrite::Record {
                    number,
                    content,
                    held_inputs: write.held_inputs,
                    settled_keys,
                }
            }
            state_write::What::SnapshotUpTo(up_to) => {
                brains::StateWrite::Snapshot { up_to, content }
            }
        };
        if self.is_tainted(name) {
            self.journal.taint(name);
        }
        // Whose they are is known only before the write drops them.
        let units: BTreeSet<String> = match &write {
            brains::StateWrite::Record { settled_keys, .. } => settled_keys
                .iter()
                .filter_map(|key| self.journal.of_key(key).ok().flatten())
                .map(|(unit, _)| unit)
                .collect(),
            brains::StateWrite::Snapshot { .. } => BTreeSet::new(),
        };
        let answer = match self.journal.write_state(name, &write) {
            Ok(brains::Stored::Yes) => {
                for unit in units {
                    self.send_forget(&unit);
                }
                stored(what)
            }
            Ok(brains::Stored::WrongNumber) => refused(
                what,
                StateRefusal::Number,
                "the number is used or is not the next",
            ),
            Ok(brains::Stored::OpenKey) => refused(
                what,
                StateRefusal::OpenKey,
                "a settled key is of an open action",
            ),
            Ok(brains::Stored::ForeignKey) => refused(
                what,
                StateRefusal::Unspecified,
                "a settled key is not the brain's",
            ),
            Err(JournalError::DiskFull) => {
                refused(what, StateRefusal::DiskFull, "there is no room")
            }
            Err(error) => {
                crate::log::line(format_args!(
                    "the state of `{name}` is not on the disk: {error}"
                ));
                self.give_up_on(name, "its state could not be written");
                return;
            }
        };
        self.tell_brain(name, answer);
    }
}

fn stored(what: state_write::What) -> core_to_plugin::Message {
    let what = match what {
        state_write::What::Record(number) => state_stored::What::Record(number),
        state_write::What::SnapshotUpTo(number) => state_stored::What::SnapshotUpTo(number),
    };
    core_to_plugin::Message::StateStored(StateStored { what: Some(what) })
}

fn refused(
    what: state_write::What,
    refusal: StateRefusal,
    reason: &str,
) -> core_to_plugin::Message {
    let what = match what {
        state_write::What::Record(number) => state_refused::What::Record(number),
        state_write::What::SnapshotUpTo(number) => state_refused::What::SnapshotUpTo(number),
    };
    core_to_plugin::Message::StateRefused(StateRefused {
        what: Some(what),
        refusal: refusal.into(),
        reason: reason.to_owned(),
    })
}
