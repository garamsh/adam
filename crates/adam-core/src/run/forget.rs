//! Forgetting the conversation of a brain (ADR 0025): the call of the host, and what connections have
//! yet to delete.

use adam_contract::body::v1alpha1::{self as body, ForgetRequest, event::Data};
use adam_contract::plugin::v1alpha1::{ActionsErased, BrainReport, EraseActions, core_to_plugin};

use super::Core;
use super::calls::failed;
use crate::host::{Answer, Failed};
use crate::journal::JournalError;
use crate::journal::forget::{Asked, Forgotten};
use crate::key::{RepeatKey, prefix_of};

/// How long a call waits for the units that are reached.
const WAIT_NS: i64 = 10_000_000_000;

/// A call whose conversation is gone from the core and not yet from every unit.
pub(super) struct Waiting {
    key_prefix: String,
    until_ns: i64,
    answer: Answer<Vec<String>>,
}

impl Core {
    pub(super) fn forget(&mut self, request: &ForgetRequest, answer: Answer<Vec<String>>) {
        let key_prefix = match self.forgotten(request) {
            Ok(key_prefix) => key_prefix,
            // The caller may have gone; it sends the same call again then.
            Err(error) => return drop(answer.send(Err(error))),
        };
        match self.journal.units_left(&key_prefix) {
            Ok(units) => {
                for unit in units {
                    self.send_erase(&unit);
                }
                self.forgetting.push(Waiting {
                    key_prefix,
                    until_ns: self.now().saturating_add(WAIT_NS),
                    answer,
                });
                self.answer_forgetting();
            }
            Err(error) => drop(answer.send(Err(failed(&error)))),
        }
    }

    /// Takes a conversation out of use and off the core's disk, unless this call did before. Returns
    /// what its repeat keys began with.
    fn forgotten(&mut self, request: &ForgetRequest) -> Result<String, Failed> {
        let asked = self.journal.forget_asked(&request.key, &request.brain);
        let forgotten = match asked.map_err(|error| failed(&error))? {
            Asked::Before(forgotten) => forgotten,
            Asked::OtherBrain => {
                return Err(Failed::Invalid(
                    "the key stands for another call".to_owned(),
                ));
            }
            Asked::New => {
                let brain = self.brain_to_forget(&request.brain)?;
                self.take_out_of_use(&brain, request)?
            }
        };
        if !forgotten.wiped {
            self.wipe().map_err(|error| failed(&error))?;
        }
        Ok(forgotten.key_prefix)
    }

    /// One that the spec has left out can still have a conversation.
    fn brain_to_forget(&mut self, named: &str) -> Result<String, Failed> {
        let known = !named.is_empty() && self.journal.knows_brain(named).map_err(|e| failed(&e))?;
        if known {
            Ok(named.to_owned())
        } else {
            self.brain_of(named)
        }
    }

    fn take_out_of_use(
        &mut self,
        brain: &str,
        request: &ForgetRequest,
    ) -> Result<Forgotten, Failed> {
        let forgotten = self
            .journal
            .forget(brain, &request.key, &request.brain)
            .map_err(|error| failed(&error))?;
        // From here on the brain that runs is one of a conversation that is over. What it says counts
        // for nothing, and its next start gets no state.
        if let Some(slot) = self.plugins.get_mut(brain) {
            slot.watch.start_at_once();
            slot.report = BrainReport::default();
            slot.report_untold = false;
        }
        self.give_up_on(brain, "its conversation is forgotten");
        let outputs = self.actions.outputs.keys();
        let its_own = |key: &&RepeatKey| prefix_of(key.as_str()) == forgotten.key_prefix;
        let over: Vec<RepeatKey> = outputs.filter(its_own).cloned().collect();
        for key in over {
            self.output_over(&key);
        }
        self.actions.forget(&forgotten.key_prefix);
        self.prune_unconfirmed();
        Ok(forgotten)
    }

    /// Deletes from the disk what conversations that are out of use left there.
    pub(super) fn wipe(&mut self) -> Result<(), JournalError> {
        let left = self.journal.unwiped()?;
        if left.is_empty() {
            return Ok(());
        }
        self.journal.wipe(&left)?;
        for forgotten in &left {
            let brain = forgotten.brain.clone();
            self.happened("core", Data::Forgotten(body::Forgotten { brain }));
        }
        self.journal.wiped(&left)
    }

    /// Tells the connection of a unit to delete what it kept of conversations that are forgotten.
    pub(super) fn send_erase(&self, unit: &str) {
        match self.journal.to_erase(unit) {
            Ok(prefixes) => {
                for key_prefix in prefixes {
                    let erase = EraseActions {
                        unit: unit.to_owned(),
                        key_prefix,
                    };
                    self.tell_reached(unit, core_to_plugin::Message::EraseActions(erase));
                }
            }
            Err(error) => crate::log::line(format_args!(
                "what `{unit}` has to delete cannot be read: {error}"
            )),
        }
    }

    pub(super) fn actions_erased(&mut self, connection: &str, erased: &ActionsErased) {
        if !self.units.holds(connection, &erased.unit) {
            return;
        }
        match self.journal.erased(&erased.unit, &erased.key_prefix) {
            Ok(true) => {
                if let Some(slot) = self.plugins.get_mut(connection)
                    && slot.watch.owes_halt_done()
                {
                    slot.erased.insert(erased.key_prefix.clone());
                }
                self.prune_unconfirmed();
                self.answer_forgetting();
            }
            Ok(false) => {}
            // It is told again when the unit is reached again, or at the same call.
            Err(error) => crate::log::line(format_args!(
                "what `{connection}` deleted is not on the disk: {error}"
            )),
        }
    }

    /// Answers the calls whose conversation is gone everywhere, and those that waited long enough.
    pub(super) fn answer_forgetting(&mut self) {
        let now = self.now();
        for waiting in std::mem::take(&mut self.forgetting) {
            match self.journal.units_left(&waiting.key_prefix) {
                // One that is not reached cannot answer.
                Ok(left)
                    if now < waiting.until_ns
                        && left
                            .iter()
                            .any(|unit| self.registry.reached_by(unit).is_some()) =>
                {
                    self.forgetting.push(waiting);
                }
                left => drop(waiting.answer.send(left.map_err(|error| failed(&error)))),
            }
        }
    }
}
