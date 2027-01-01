//! Forgetting the conversation of a brain.

use std::time::Duration;

use adam_contract::body::v1alpha1::{
    Erased, Event, ForgetRequest, ForgetResponse, Forgotten as Gone, event::Data,
};
use adam_contract::plugin::v1alpha1::{
    ActionsErased, EraseActions, core_to_plugin::Message as ToPlugin,
};
use tokio::time::Instant;
use tonic::Status as RpcStatus;

use crate::boxes::random_text;
use crate::fake::FakeError;
use crate::fake::core::disk::{Action, Brain, Erase, Forgotten};
use crate::fake::core::links::Reply;
use crate::fake::core::{Core, HOST};

const WAIT: Duration = Duration::from_secs(10);

/// A call that waits for the units.
pub(super) struct Waiting {
    prefix: String,
    until: Instant,
    reply: Reply<ForgetResponse>,
}

fn is_of(data: &Data, of: &Forgotten) -> bool {
    match data {
        Data::Input(taken) => taken.brain == of.brain,
        Data::Said(said) => said.brain == of.brain,
        Data::ActionSent(sent) => sent.brain == of.brain,
        Data::Brain(state) => state.brain == of.brain,
        Data::ActionOutput(piece) => piece.repeat_key.starts_with(&of.prefix),
        Data::ActionEnded(ended) => ended.repeat_key.starts_with(&of.prefix),
        Data::ActionLearned(learned) => {
            let answer = learned.answer.as_ref();
            answer.is_some_and(|answer| answer.repeat_key.starts_with(&of.prefix))
        }
        _ => false,
    }
}

impl Core {
    pub(super) fn forget(
        &mut self,
        request: &ForgetRequest,
        reply: Reply<ForgetResponse>,
    ) -> Result<(), FakeError> {
        let prefix = match self.forgotten(request)? {
            Ok(prefix) => prefix,
            Err(status) => {
                let _ = reply.send(Err(status));
                return Ok(());
            }
        };
        for unit in self.left(&prefix) {
            self.send_erase(&unit);
        }
        self.forgetting.push(Waiting {
            prefix,
            until: Instant::now() + WAIT,
            reply,
        });
        self.answer_forgetting();
        Ok(())
    }

    /// What the keys of the conversation that this call deletes, or deleted before, begin with.
    fn forgotten(
        &mut self,
        request: &ForgetRequest,
    ) -> Result<Result<String, RpcStatus>, FakeError> {
        if let Some(before) = self.disk.forgotten.get(&request.key) {
            if before.named != request.brain {
                let message = "the key was used for another call";
                return Ok(Err(RpcStatus::invalid_argument(message)));
            }
            if !self.faults.has("forgets-again") {
                return Ok(Ok(before.prefix.clone()));
            }
        }
        if request.key.is_empty() || request.key.len() > 128 {
            let message = "the key has 1 to 128 bytes";
            return Ok(Err(RpcStatus::invalid_argument(message)));
        }
        // One that the spec has left out can still have a conversation.
        let brain = if self.disk.brains.contains_key(&request.brain) {
            request.brain.clone()
        } else if self.disk.revision == 0 {
            let message = "the body is starting: it has no spec yet";
            return Ok(Err(RpcStatus::unavailable(message)));
        } else {
            match self.brain_named(&request.brain) {
                Ok(brain) => brain,
                Err(status) => return Ok(Err(status)),
            }
        };
        self.let_go_of(&brain, request).map(Ok)
    }

    fn let_go_of(&mut self, brain: &str, request: &ForgetRequest) -> Result<String, FakeError> {
        let kept = self.disk.brains.remove(brain).unwrap_or_default();
        let prefix = match kept.prefix {
            none if none.is_empty() => format!("{}-", random_text(12)),
            prefix => prefix,
        };
        let last_input = if self.faults.has("restarts-the-inputs") {
            0
        } else {
            kept.last_input
        };
        // A call that comes once more is still the same one, and what it said is gone.
        let mut host_keys = kept.host_keys;
        if self.faults.has("takes-old-calls") {
            host_keys.clear();
        }
        for asked in host_keys.values_mut() {
            asked.request.clear();
        }
        let anew = Brain {
            last_input,
            host_keys,
            ..Brain::default()
        };
        self.disk.brains.insert(brain.to_owned(), anew);
        if !self.faults.has("forgets-in-silence") {
            for unit in kept.units {
                let of = |(key, action): (&String, &Action)| {
                    (action.unit == unit && key.starts_with(&prefix) && action.may_run())
                        .then(|| key.clone())
                };
                let running = self.disk.actions.iter().filter_map(of).collect();
                self.disk.erase.push(Erase {
                    prefix: prefix.clone(),
                    running,
                    unit,
                });
            }
        }
        let stays = |key: &String| !key.starts_with(&prefix);
        self.disk.actions.retain(|key, _| stays(key));
        self.disk.forget.retain(|key, _| stays(key));
        self.output_to.retain(|key, _| stays(key));
        self.outputs.retain(|key, _| stays(key));
        self.disk.forgotten.insert(
            request.key.clone(),
            Forgotten {
                named: request.brain.clone(),
                brain: brain.to_owned(),
                prefix: prefix.clone(),
                wiped: false,
            },
        );
        self.save()?;
        self.brains.remove(brain);
        self.workless.remove(brain);
        self.parts.remove(brain);
        if !self.faults.has("keeps-the-old-brain") {
            if let Some(plugin) = self.plugins.get_mut(brain) {
                plugin.failures = 0;
            }
            if let Some(start) = self.start_mut(brain) {
                "its conversation is forgotten".clone_into(&mut start.broke);
            }
            self.end_plugin(brain, 0);
        }
        self.wipe()?;
        Ok(prefix)
    }

    /// Empties the events of conversations that are forgotten.
    pub(super) fn wipe(&mut self) -> Result<(), FakeError> {
        let all = self.disk.forgotten.values();
        let left: Vec<Forgotten> = all.filter(|one| !one.wiped).cloned().collect();
        for one in &left {
            if !self.faults.has("keeps-the-events") {
                self.events.change(|event: &mut Event| {
                    if event.data.as_ref().is_some_and(|data| is_of(data, one)) {
                        "erased".clone_into(&mut event.r#type);
                        event.data = Some(Data::Erased(Erased {}));
                    }
                })?;
            }
            let brain = one.brain.clone();
            self.event("core", Data::Forgotten(Gone { brain }))?;
        }
        if left.is_empty() {
            return Ok(());
        }
        for one in self.disk.forgotten.values_mut() {
            one.wiped = true;
        }
        self.save()
    }

    /// A unit that gets an action may keep something of it.
    pub(super) fn note_unit(&mut self, brain: &str, unit: &str) {
        let units = &mut self.disk.brains.entry(brain.to_owned()).or_default().units;
        if unit != HOST && !units.iter().any(|one| one == unit) {
            units.push(unit.to_owned());
        }
    }

    /// The units that have yet to delete something of this conversation.
    fn left(&self, prefix: &str) -> Vec<String> {
        let of = self
            .disk
            .erase
            .iter()
            .filter(|erase| erase.prefix == prefix);
        of.map(|erase| erase.unit.clone()).collect()
    }

    /// The unit where an action of a forgotten conversation may still run.
    pub(super) fn erasing(&self, key: &str) -> Option<&String> {
        if self.faults.has("forgets-what-still-runs") {
            return None;
        }
        let mut all = self.disk.erase.iter();
        let of = all.find(|erase| erase.running.iter().any(|one| one == key));
        of.map(|erase| &erase.unit)
    }

    pub(super) fn send_erase(&self, unit: &str) {
        let Some(run) = self.units.get(unit).filter(|run| run.reachable) else {
            return;
        };
        for erase in self.disk.erase.iter().filter(|erase| erase.unit == unit) {
            self.tell(
                &run.plugin,
                ToPlugin::EraseActions(EraseActions {
                    unit: unit.to_owned(),
                    key_prefix: erase.prefix.clone(),
                }),
            );
        }
    }

    pub(super) fn on_erased(
        &mut self,
        name: &str,
        erased: &ActionsErased,
    ) -> Result<(), FakeError> {
        if !self.owns(name, &erased.unit) {
            return Ok(());
        }
        let is = |one: &Erase| one.unit == erased.unit && one.prefix == erased.key_prefix;
        let (gone, left) = std::mem::take(&mut self.disk.erase)
            .into_iter()
            .partition(is);
        self.disk.erase = left;
        if let Some(start) = self.start_mut(name)
            && start.halting.is_some()
        {
            let gone: Vec<Erase> = gone;
            let keys = gone.into_iter().flat_map(|one| one.running);
            start.let_go.extend(keys);
        }
        self.save()?;
        self.answer_forgetting();
        Ok(())
    }

    pub(super) fn answer_forgetting(&mut self) {
        for waiting in std::mem::take(&mut self.forgetting) {
            let units_left = self.left(&waiting.prefix);
            // One that is not reached cannot answer.
            let reached = |unit: &String| self.units.get(unit).is_some_and(|run| run.reachable);
            let waits = units_left.iter().any(reached) || self.faults.has("waits-for-the-away");
            if waits && !units_left.is_empty() && Instant::now() < waiting.until {
                self.forgetting.push(waiting);
                continue;
            }
            let units_left = if self.faults.has("hides-what-is-left") {
                Vec::new()
            } else {
                units_left
            };
            // A caller that is gone needs no answer.
            let _ = waiting.reply.send(Ok(ForgetResponse { units_left }));
        }
    }
}
