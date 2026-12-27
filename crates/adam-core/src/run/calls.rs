//! What the host asks through the server of the `Body` contract.

use adam_contract::body::v1alpha1::{
    BrainState, CancelRequest, HaltState, SayRequest, Status, UnitState,
};
use adam_contract::core::v1alpha1::{BrainActivity, Trust};
use adam_contract::plugin::v1alpha1::{HostCancel, HostSaid, Role};

use super::{Core, plugin_state, spec};
use crate::host::{self, Call, Failed};
use crate::journal::brains::Taken;
use crate::journal::halt::Resumed;
use crate::journal::spec::Configured;
use crate::journal::{Effects, JournalError};

fn failed(error: &JournalError) -> Failed {
    if matches!(error, JournalError::DiskFull) {
        return Failed::DiskFull;
    }
    eprintln!("a call of the host failed: {error}");
    Failed::Unavailable(error.to_string())
}

pub(super) fn halt_state(state: crate::journal::halt::HaltState) -> HaltState {
    HaltState {
        halted: state.halted,
        by: state.by,
        reason: state.reason,
        number: state.number,
    }
}

impl Core {
    pub(super) fn host_halt(&mut self, halt: host::Halt) {
        let number = self.halt(None, &halt.reason);
        // The caller may have gone; it halts again then.
        let _ = halt.answer.send(number.map_err(|error| failed(&error)));
    }

    /// A caller that has gone gets no answer and sends the same call again.
    pub(super) fn host_call(&mut self, call: Call) {
        match call {
            Call::Status { answer } => drop(answer.send(self.status())),
            Call::Say { request, answer } => drop(answer.send(self.say(&request))),
            Call::Cancel { request, answer } => drop(answer.send(self.cancel(&request))),
            Call::Resume { number, answer } => drop(answer.send(self.resume(number))),
            Call::Configure {
                spec,
                replaces,
                answer,
            } => drop(answer.send(self.configure(&spec, replaces))),
        }
    }

    fn status(&mut self) -> Result<Status, Failed> {
        let now = self.now();
        let halt = self.journal.halt_state().map_err(|error| failed(&error))?;
        let mut idle = true;
        let mut brains = Vec::new();
        for (name, slot) in &self.plugins {
            if slot.wanted.role != Role::Brain {
                continue;
            }
            let kept = self.journal.kept(name).map_err(|error| failed(&error))?;
            // One that has not said what it does counts as one with a task.
            idle &= slot.report.activity() == BrainActivity::Idle
                && kept.is_none_or(|kept| kept.inputs.is_empty());
            brains.push(BrainState {
                brain: name.clone(),
                activity: slot.report.activity,
                message: slot.report.message.clone(),
            });
        }
        let units = self.registry.units().map(|(unit, devices)| UnitState {
            unit,
            registered: true,
            devices,
            reason: String::new(),
        });
        Ok(Status {
            revision: self.revision,
            run_id: self.run_id.clone(),
            halt: Some(halt_state(halt)),
            idle,
            disk_full: self.journal.disk_full(),
            last_event: self.journal.last_event().map_err(|error| failed(&error))?,
            brains,
            plugins: self
                .plugins
                .iter()
                .map(|(name, slot)| plugin_state(name, slot))
                .collect(),
            units: units.collect(),
            // No action is accepted yet.
            open_actions: Vec::new(),
            launcher_answers: !self.launcher_watch.hung(now),
        })
    }

    /// The brain that a call means: the one it names, the one of the host's route, or the only one.
    fn brain_of(&self, named: &str) -> Result<String, Failed> {
        let brains: Vec<&String> = self
            .plugins
            .iter()
            .filter(|(_, slot)| slot.wanted.role == Role::Brain)
            .map(|(name, _)| name)
            .collect();
        let meant = match (named, &self.host_route) {
            ("", Some(route)) => route.brain.as_str(),
            (named, _) => named,
        };
        if let [only] = brains.as_slice()
            && meant.is_empty()
        {
            return Ok((*only).clone());
        }
        brains
            .into_iter()
            .find(|brain| *brain == meant)
            .cloned()
            .ok_or_else(|| Failed::Invalid(format!("no brain `{meant}`")))
    }

    /// The number of the input that a call of the host became.
    fn taken(&mut self, taken: Result<Taken, JournalError>) -> Result<u64, Failed> {
        match taken.map_err(|error| failed(&error))? {
            Taken::New(input) => {
                let number = input.input.number;
                self.deliver(Effects {
                    inputs: vec![input],
                    ..Effects::default()
                });
                Ok(number)
            }
            Taken::Before(number) => Ok(number),
            Taken::OtherContent => Err(Failed::Invalid(
                "the key stands for another call".to_owned(),
            )),
            Taken::NoSuchBrain => Err(Failed::Invalid("no such brain".to_owned())),
        }
    }

    fn say(&mut self, request: &SayRequest) -> Result<u64, Failed> {
        let brain = self.brain_of(&request.brain)?;
        self.journal
            .brain_start(&brain)
            .map_err(|error| failed(&error))?;
        let trusted = self.host_route.as_ref().is_some_and(|route| {
            route.brain == brain && route.trusted_sources.contains(&request.source)
        });
        let trust = if trusted {
            Trust::Trusted
        } else {
            Trust::Untrusted
        };
        let said = HostSaid {
            source: request.source.clone(),
            trust: trust.into(),
            heard: request.heard.clone(),
        };
        let now = self.now();
        let taken = self.journal.host_said(&brain, &request.key, &said, now);
        self.taken(taken)
    }

    fn cancel(&mut self, request: &CancelRequest) -> Result<u64, Failed> {
        let brain = self.brain_of(&request.brain)?;
        self.journal
            .brain_start(&brain)
            .map_err(|error| failed(&error))?;
        let cancel = HostCancel {
            reason: request.reason.clone(),
        };
        let now = self.now();
        let taken = self.journal.host_cancel(&brain, &request.key, &cancel, now);
        self.taken(taken)
    }

    fn resume(&mut self, number: u64) -> Result<HaltState, Failed> {
        match self
            .journal
            .resume(number)
            .map_err(|error| failed(&error))?
        {
            Resumed::Done(state) => {
                if !state.halted && self.halted.take().is_some() {
                    self.send_devices();
                    self.send_body_state();
                    self.halt_changed();
                }
                Ok(halt_state(state))
            }
            Resumed::NoSuchHalt => Err(Failed::Invalid("no halt has had this number".to_owned())),
            Resumed::NewerHalt(state) => Err(Failed::Precondition(format!(
                "halt {} is newer and in force",
                state.number
            ))),
        }
    }

    fn configure(&mut self, content: &[u8], replaces: u64) -> Result<u64, Failed> {
        // Read before it is kept, so that a core that starts again can read what it kept.
        let read = spec::parse(content).map_err(|error| Failed::Invalid(error.to_string()))?;
        let configured = self.journal.configure(content, replaces);
        match configured.map_err(|error| failed(&error))? {
            Configured::Unchanged(revision) => Ok(revision),
            Configured::New(revision) => {
                self.revision = revision;
                self.apply(read);
                Ok(revision)
            }
            Configured::Replaced(in_force) => Err(Failed::Precondition(format!(
                "revision {in_force} is in force"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use adam_contract::body::v1alpha1::{
        Brain, Connection, Plugin, Route, Spec, event::Data, plugin,
    };
    use adam_contract::command::v1alpha1::Values;
    use adam_contract::core::v1alpha1::{DeviceLimits, Identity, Program};
    use adam_contract::kind::Package;
    use adam_contract::plugin::v1alpha1::input::What;
    use adam_contract::plugin::v1alpha1::{DeviceOffer, Reach, RegisterUnit};
    use adam_contract::text::v1alpha1::Heard;
    use prost::Message;
    use tempfile::TempDir;
    use tokio::sync::mpsc;

    use super::*;
    use crate::host::{Events, Found};
    use crate::journal::{Journal, Options};

    fn plugin(name: &str, role: plugin::Role) -> Plugin {
        Plugin {
            name: name.to_owned(),
            program: Some(Program {
                path: format!("/opt/{name}"),
                ..Program::default()
            }),
            role: Some(role),
            ..Plugin::default()
        }
    }

    fn spec(brains: &[&str], route: Option<&str>) -> Vec<u8> {
        let mut plugins: Vec<Plugin> = brains
            .iter()
            .map(|name| plugin(name, plugin::Role::Brain(Brain::default())))
            .collect();
        plugins.push(plugin(
            "voice",
            plugin::Role::Connection(Connection::default()),
        ));
        let routes = route.map(|brain| Route {
            connection: "host".to_owned(),
            brain: brain.to_owned(),
            trusted_sources: vec!["person".to_owned()],
            ..Route::default()
        });
        Spec {
            plugins,
            routes: routes.into_iter().collect(),
            ..Spec::default()
        }
        .encode_to_vec()
    }

    fn core(folder: &TempDir) -> Core {
        let journal = Journal::open(folder.path(), Options::default()).unwrap();
        Core::new(journal, mpsc::channel(1).0).unwrap()
    }

    fn configured(folder: &TempDir, bytes: &[u8]) -> Core {
        let mut core = core(folder);
        assert_eq!(core.configure(bytes, 0).unwrap(), 1);
        core
    }

    fn said(brain: &str, key: &str, source: &str, text: &str) -> SayRequest {
        SayRequest {
            key: key.to_owned(),
            brain: brain.to_owned(),
            source: source.to_owned(),
            heard: Some(Heard {
                text: text.to_owned(),
                ..Heard::default()
            }),
        }
    }

    fn inputs(core: &mut Core, brain: &str) -> Vec<What> {
        let kept = core.journal.kept(brain).unwrap().unwrap();
        kept.inputs
            .into_iter()
            .filter_map(|input| input.what)
            .collect()
    }

    fn halted(core: &mut Core, reason: &str) -> u64 {
        core.halt(None, reason).unwrap()
    }

    fn plugins(core: &mut Core) -> Vec<String> {
        let status = core.status().unwrap();
        status.plugins.into_iter().map(|held| held.plugin).collect()
    }

    #[test]
    fn a_spec_has_a_revision_and_is_run_at_once_and_after_a_restart() {
        let folder = tempfile::tempdir().unwrap();
        let one = spec(&["brain"], None);
        let two = spec(&["other"], None);
        let mut core = configured(&folder, &one);
        assert_eq!(plugins(&mut core), ["brain", "voice"]);

        assert_eq!(core.configure(&one, 7).unwrap(), 1);
        assert!(matches!(
            core.configure(&two, 7),
            Err(Failed::Precondition(_))
        ));
        assert_eq!(core.configure(&two, 1).unwrap(), 2);
        assert_eq!(plugins(&mut core), ["other", "voice"]);

        drop(core);
        let mut again = self::core(&folder);
        assert_eq!(again.status().unwrap().revision, 2);
        assert_eq!(plugins(&mut again), ["other", "voice"]);
    }

    #[test]
    fn a_spec_that_cannot_be_read_is_not_kept() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = core(&folder);
        assert!(matches!(
            core.configure(&[0xff; 4], 0),
            Err(Failed::Invalid(_))
        ));
        assert!(core.journal.spec().unwrap().is_none());
    }

    #[test]
    fn a_resume_ends_the_halt_it_names_and_no_newer_one() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        let first = halted(&mut core, "stop");
        let state = core.status().unwrap().halt.unwrap();
        assert_eq!(
            (state.halted, state.by.as_str(), state.number),
            (true, "host", first)
        );
        assert!(!core.resume(first).unwrap().halted);
        assert!(core.halted.is_none());

        let second = halted(&mut core, "again");
        // The answer of a resume that was lost, asked for again, ends no later halt.
        assert!(core.resume(first).unwrap().halted);
        let third = halted(&mut core, "and again");
        assert!(matches!(core.resume(second), Err(Failed::Precondition(_))));
        assert!(matches!(core.resume(third + 1), Err(Failed::Invalid(_))));
        assert!(core.halted.is_some());
        assert!(!core.resume(third).unwrap().halted);
        // The same call again, after an answer that was lost.
        assert!(!core.resume(second).unwrap().halted);
    }

    #[test]
    fn what_the_host_says_is_one_input_for_one_key_and_trusted_by_the_route() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain", "other"], Some("brain")));
        let number = core.say(&said("", "k1", "person", "go")).unwrap();
        assert_eq!(core.say(&said("", "k1", "person", "go")).unwrap(), number);
        assert!(matches!(
            core.say(&said("", "k1", "person", "no")),
            Err(Failed::Invalid(_))
        ));
        core.say(&said("brain", "k2", "web", "page")).unwrap();
        core.say(&said("other", "k3", "person", "go")).unwrap();

        let trust = |what: &What| match what {
            What::Said(said) => said.trust(),
            other => panic!("not said: {other:?}"),
        };
        let route: Vec<Trust> = inputs(&mut core, "brain").iter().map(trust).collect();
        assert_eq!(route, [Trust::Trusted, Trust::Untrusted]);
        // The route trusts its sources to its own brain only.
        let beside: Vec<Trust> = inputs(&mut core, "other").iter().map(trust).collect();
        assert_eq!(beside, [Trust::Untrusted]);
    }

    #[test]
    fn what_the_host_brings_about_is_kept_as_events() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        core.say(&said("", "k1", "person", "go")).unwrap();
        let number = halted(&mut core, "stop");
        core.resume(number).unwrap();

        let Found::Kept(events) = core.journal.kept_events().after(0, 100).unwrap() else {
            panic!("expired");
        };
        let types: Vec<&str> = events.iter().map(|event| event.r#type.as_str()).collect();
        // The halt is an input of the brain too.
        assert_eq!(types, ["spec", "input", "input", "halt", "halt"]);
        let last = events.last().unwrap();
        assert!(matches!(&last.data, Some(Data::Halt(state)) if !state.halted));
        assert_eq!(core.status().unwrap().last_event, last.id);
        assert_eq!(*core.told.borrow(), last.id);
    }

    fn with_voice(away_limit_ms: u64, brain_may_halt: bool) -> Vec<u8> {
        let mut spec = Spec::decode(spec(&["brain"], None).as_slice()).unwrap();
        spec.routes.push(Route {
            connection: "voice".to_owned(),
            brain: "brain".to_owned(),
            ..Route::default()
        });
        for held in &mut spec.plugins {
            match &mut held.role {
                Some(plugin::Role::Connection(voice)) => voice.away_limit_ms = away_limit_ms,
                _ => held.may_halt = brain_may_halt,
            }
        }
        spec.encode_to_vec()
    }

    #[test]
    fn a_new_spec_takes_the_units_of_the_connections_it_changes_and_no_others() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &with_voice(1000, false));
        let kinds = Package::common().unwrap();
        let command = kinds
            .iter()
            .find(|kind| kind.version.name.contains("/command/"))
            .unwrap();
        let offer = DeviceOffer {
            name: "voice.command".to_owned(),
            kind: Some(command.version.clone()),
            values: Values {
                os: "linux".to_owned(),
                ..Values::default()
            }
            .encode_to_vec()
            .into(),
            limits: Some(DeviceLimits {
                max_open_actions: 1,
                ..DeviceLimits::default()
            }),
            ..DeviceOffer::default()
        };
        let register = RegisterUnit {
            unit: "voice".to_owned(),
            devices: vec![offer],
            reach: Reach::InBox.into(),
            identity: Some(Identity {
                own: "computer".to_owned(),
                mark: vec![1; 16].into(),
            }),
            ..RegisterUnit::default()
        };
        core.registry.register("voice", register).unwrap();
        let units = |core: &mut Core| core.status().unwrap().units.len();

        // Only the brain changes.
        core.configure(&with_voice(1000, true), 0).unwrap();
        assert_eq!(units(&mut core), 1);
        core.configure(&with_voice(2000, true), 0).unwrap();
        assert_eq!(units(&mut core), 0);
    }

    #[test]
    fn a_call_that_names_no_brain_needs_a_single_one() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain", "other"], None));
        assert!(matches!(
            core.say(&said("", "k1", "person", "go")),
            Err(Failed::Invalid(_))
        ));
        assert!(matches!(
            core.say(&said("voice", "k1", "person", "go")),
            Err(Failed::Invalid(_))
        ));

        assert_eq!(core.configure(&spec(&["other"], None), 0).unwrap(), 2);
        let cancel = CancelRequest {
            key: "c1".to_owned(),
            reason: "enough".to_owned(),
            ..CancelRequest::default()
        };
        core.cancel(&cancel).unwrap();
        assert!(matches!(
            inputs(&mut core, "other").as_slice(),
            [What::Cancel(cancel)] if cancel.reason == "enough"
        ));
        // Work that waits for it.
        assert!(!core.status().unwrap().idle);
    }
}
