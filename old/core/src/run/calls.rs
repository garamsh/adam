//! What the host asks through the server of the `Body` contract.

use adam_contract::body::v1beta1::{
    BrainState, CancelRequest, HaltState, SayRequest, Status, UnitState,
};
use adam_contract::core::v1beta1::{BrainActivity, Trust};
use adam_contract::plugin::v1beta1::{HostCancel, HostSaid, Role};
use prost::Message;

use super::{Core, plugin_state, spec};
use crate::host::{self, Call, Failed};
use crate::journal::brains::{HostCall, Taken};
use crate::journal::halt::Resumed;
use crate::journal::spec::Configured;
use crate::journal::{Effects, JournalError};

pub(super) fn failed(error: &JournalError) -> Failed {
    if matches!(error, JournalError::DiskFull) {
        return Failed::DiskFull;
    }
    crate::log::line(format_args!("a call of the host failed: {error}"));
    Failed::Unavailable(error.to_string())
}

/// What status says of a halt that is not on the disk, and what a resume is refused with then.
const UNWRITTEN: &str =
    "a halt is not on the disk yet: no resume ends it before it is and has a number";

pub(super) fn halt_state(state: crate::journal::halt::HaltState) -> HaltState {
    HaltState {
        halted: state.halted,
        by: state.by,
        reason: state.reason,
        number: state.number,
        unconfirmed: Vec::new(),
        more_unconfirmed: false,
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
            Call::Forget { request, answer } => self.forget(&request, answer),
            Call::Resume { number, answer } => drop(answer.send(self.resume(number))),
            Call::Configure {
                spec,
                replaces,
                answer,
            } => drop(answer.send(self.configure(&spec, replaces))),
            Call::Attach { connection, answer } => drop(answer.send(self.attach(&connection))),
        }
    }

    fn status(&mut self) -> Result<Status, Failed> {
        let now = self.now();
        let halt = self.halt_now().map_err(|error| failed(&error))?;
        let open = self.journal.open_keys().map_err(|error| failed(&error))?;
        let mut idle = open.is_empty();
        let mut brains = Vec::new();
        for (name, slot) in &self.plugins {
            if slot.wanted.role != Role::Brain {
                continue;
            }
            let waiting = self.journal.has_inputs(name);
            // One that has not said what it does counts as one with a task.
            let rests = match slot.report.activity() {
                BrainActivity::Idle => true,
                BrainActivity::Stuck => slot.report.no_work,
                _ => false,
            };
            idle &= rests && !waiting.map_err(|error| failed(&error))?;
            brains.push(BrainState {
                brain: name.clone(),
                activity: slot.report.activity,
                message: slot.report.message.clone(),
                cause: slot.report.cause,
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
            halt: Some(halt),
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
            open_actions: open.iter().map(|key| key.as_str().to_owned()).collect(),
            launcher_answers: !self.launcher_watch.hung(now),
        })
    }

    /// The brain that a call means: the one it names, the one of the host's route, or the only one.
    pub(super) fn brain_of(&self, named: &str) -> Result<String, Failed> {
        // A body that has no spec yet has no brain either, and will have: the caller sends again.
        if self.revision == 0 {
            return Err(Failed::Unavailable(
                "the body is starting: it has no spec yet".to_owned(),
            ));
        }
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
            .ok_or_else(|| {
                Failed::Invalid(if !meant.is_empty() {
                    format!("no brain `{meant}`")
                } else if self
                    .plugins
                    .values()
                    .any(|slot| slot.wanted.role == Role::Brain)
                {
                    "the spec has several brains: name one".to_owned()
                } else {
                    "the spec has no brain".to_owned()
                })
            })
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

    /// Whether the body is halted, as the disk has it or, for a halt that is not on it, the core.
    pub(super) fn halt_now(&mut self) -> Result<HaltState, JournalError> {
        let mut state = halt_state(self.journal.halt_state()?);
        if let Some((by, reason)) = &self.unwritten {
            state.halted = true;
            by.clone_into(&mut state.by);
            state.reason = format!("{reason} ({UNWRITTEN})");
        }
        (state.unconfirmed, state.more_unconfirmed) = self.actions.unconfirmed();
        Ok(state)
    }

    /// The number of the input that this call became before, if it did.
    fn before(&mut self, call: HostCall, key: &str, asked: &[u8]) -> Result<Option<u64>, Failed> {
        let now = self.now();
        let taken = self.journal.host_taken(call, key, asked, now);
        match taken.map_err(|error| failed(&error))? {
            Some(taken) => self.taken(Ok(taken)).map(Some),
            None => Ok(None),
        }
    }

    fn say(&mut self, request: &SayRequest) -> Result<u64, Failed> {
        // Before the brain and the trust are chosen: a new spec may choose others.
        let asked = request.encode_to_vec();
        if let Some(number) = self.before(HostCall::Say, &request.key, &asked)? {
            return Ok(number);
        }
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
        let taken = self
            .journal
            .host_said(&brain, &request.key, &asked, &said, now);
        self.taken(taken)
    }

    fn cancel(&mut self, request: &CancelRequest) -> Result<u64, Failed> {
        let asked = request.encode_to_vec();
        if let Some(number) = self.before(HostCall::Cancel, &request.key, &asked)? {
            return Ok(number);
        }
        let brain = self.brain_of(&request.brain)?;
        self.journal
            .brain_start_to_stop(&brain)
            .map_err(|error| failed(&error))?;
        let cancel = HostCancel {
            reason: request.reason.clone(),
        };
        let now = self.now();
        let taken = self
            .journal
            .host_cancel(&brain, &request.key, &asked, &cancel, now);
        self.taken(taken)
    }

    fn resume(&mut self, number: u64) -> Result<HaltState, Failed> {
        // A halt that is not on the disk has no number yet, so no resume can mean it.
        if self.unwritten.is_some() {
            let state = self.halt_now().map_err(|error| failed(&error))?;
            let kept = self.journal.halt_state().map_err(|error| failed(&error))?;
            return if number == 0 || number > state.number {
                Err(Failed::Invalid("no halt has had this number".to_owned()))
            } else if kept.halted {
                Err(Failed::Precondition(UNWRITTEN.to_owned()))
            } else {
                Ok(state)
            };
        }
        match self
            .journal
            .resume(number)
            .map_err(|error| failed(&error))?
        {
            Resumed::Done(state) => {
                if !state.halted && self.halted.take().is_some() {
                    self.actions.forget_more();
                    self.send_devices();
                    self.send_body_state();
                    self.halt_changed();
                }
                let mut state = halt_state(state);
                (state.unconfirmed, state.more_unconfirmed) = self.actions.unconfirmed();
                Ok(state)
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
    use std::collections::BTreeMap;
    use std::os::unix::net::UnixStream as StdUnixStream;
    use std::time::Duration;

    use adam_contract::body::v1beta1::{
        Brain, Connection, HostConnection, KindPackage, Plugin, Route, Spec, event::Data, plugin,
    };
    use adam_contract::command::v1beta1::Values;
    use adam_contract::core::v1beta1::{DeviceLimits, Identity, Program, StreamEvent};
    use adam_contract::kind::Package;
    use adam_contract::launcher::v1beta1::core_to_launcher::Request;
    use adam_contract::plugin::v1beta1::input::What;
    use adam_contract::plugin::v1beta1::{
        BrainReport, CoreToPlugin, DeviceOffer, Hello, PluginToCore, Reach, RegisterUnit,
        StreamPiece, core_to_plugin, plugin_to_core,
    };
    use adam_contract::pool::v1alpha1::ReturnSlot;
    use adam_contract::text::v1beta1::Heard;
    use adam_sdk::channel::{self, Receiver};
    use adam_sdk::pool::Pool;
    use adam_sdk::session::CONTRACT;
    use tempfile::TempDir;
    use tokio::net::UnixStream;
    use tokio::sync::{mpsc, oneshot};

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
    fn a_reason_of_a_halt_is_cut_to_4_kib_between_two_characters() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        // Its character starts one byte before the end.
        let long = format!("{}\u{e9}{}", "x".repeat(4095), "y".repeat(100));
        halted(&mut core, &long);
        let halt = core.status().unwrap().halt.unwrap();
        assert_eq!(halt.reason, "x".repeat(4095));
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
    fn a_halt_that_is_not_on_the_disk_is_ended_by_no_resume_of_an_earlier_one() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        let first = halted(&mut core, "stop");
        core.resume(first).unwrap();
        core.journal.refuse_halts_that_say("unwritable");
        let (answer, mut answered) = oneshot::channel();
        core.host_halt(host::Halt {
            reason: "unwritable".to_owned(),
            answer,
        });
        assert!(answered.try_recv().unwrap().is_err());

        let state = core.status().unwrap().halt.unwrap();
        assert_eq!((state.halted, state.by.as_str()), (true, "host"));
        assert_eq!(state.reason, format!("unwritable ({UNWRITTEN})"));
        assert!(core.resume(first).unwrap().halted);
        assert!(core.halted.is_some());

        // One that is written is ended by its own resume.
        let second = halted(&mut core, "stop");
        assert!(!core.resume(second).unwrap().halted);
        assert!(core.halted.is_none());
    }

    #[test]
    fn a_say_that_comes_again_is_the_same_input_under_a_new_spec() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], Some("brain")));
        let said_by_name = said("", "k1", "person", "go");
        let number = core.say(&said_by_name).unwrap();
        // Neither the trust nor the brain that the call meant is the same.
        core.configure(&spec(&["other"], None), 0).unwrap();
        assert_eq!(core.say(&said_by_name).unwrap(), number);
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

    #[test]
    fn a_body_with_no_spec_yet_is_starting_and_takes_nothing() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = core(&folder);
        let cancel = CancelRequest {
            key: "c1".to_owned(),
            ..CancelRequest::default()
        };
        for refused in [
            core.say(&said("", "k1", "person", "go")),
            core.cancel(&cancel),
        ] {
            assert!(matches!(refused, Err(Failed::Unavailable(why)) if why.contains("starting")));
        }

        core.configure(&spec(&["brain"], None), 0).unwrap();
        core.say(&said("", "k1", "person", "go")).unwrap();
        assert!(matches!(
            inputs(&mut core, "brain").as_slice(),
            [What::Said(_)]
        ));
    }

    #[test]
    fn a_refusal_for_want_of_a_brain_says_which_want() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&[], None));
        let why = |core: &mut Core, brain| match core.say(&said(brain, "k1", "person", "go")) {
            Err(Failed::Invalid(why)) => why,
            other => panic!("{other:?}"),
        };
        assert_eq!(why(&mut core, ""), "the spec has no brain");
        assert_eq!(why(&mut core, "mind"), "no brain `mind`");

        core.configure(&spec(&["brain", "other"], None), 0).unwrap();
        assert_eq!(why(&mut core, ""), "the spec has several brains: name one");
    }

    type Asked = mpsc::UnboundedReceiver<crate::run::launcher::Request>;

    /// Has a launcher that starts what the spec wants. Returns what it is asked from then on and
    /// the main socket of each plugin, as the plugin holds it.
    fn launched(core: &mut Core) -> (Asked, BTreeMap<String, Receiver<CoreToPlugin>>) {
        let (launcher, mut asked) = mpsc::unbounded_channel();
        core.take(crate::run::Event::LauncherUp(launcher));
        core.listed = true;
        core.tick();
        let mut sockets = BTreeMap::new();
        while let Ok((message, files)) = asked.try_recv() {
            if let Some(Request::StartPlugin(start)) = message.request {
                let main = StdUnixStream::from(files.into_iter().next().unwrap());
                main.set_nonblocking(true).unwrap();
                let main = UnixStream::from_std(main).unwrap();
                let (_, receiver) = channel::channel::<PluginToCore, CoreToPlugin>(main);
                sockets.insert(start.plugin, receiver);
            }
        }
        (asked, sockets)
    }

    fn says(core: &mut Core, plugin: &str, message: plugin_to_core::Message) {
        let message = PluginToCore {
            message: Some(message),
        };
        core.plugin_said(plugin, message, None);
    }

    fn greets(core: &mut Core, plugin: &str, role: Role) {
        let hello = Hello {
            contract: CONTRACT.to_owned(),
            role: role.into(),
            ..Hello::default()
        };
        says(core, plugin, plugin_to_core::Message::Hello(hello));
    }

    fn ended(asked: &mut Asked) -> Vec<String> {
        let mut ended = Vec::new();
        while let Ok((message, _)) = asked.try_recv() {
            if let Some(Request::EndPlugin(end)) = message.request {
                ended.push(end.plugin);
            }
        }
        ended
    }

    #[tokio::test]
    async fn a_brain_that_runs_is_told_of_a_halt_and_of_its_resume() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        let (_asked, mut sockets) = launched(&mut core);
        greets(&mut core, "brain", Role::Brain);
        let socket = sockets.get_mut("brain").unwrap();
        let number = halted(&mut core, "stop");
        told_of_the_body(socket, true).await;
        core.resume(number).unwrap();
        told_of_the_body(socket, false).await;
    }

    /// Reads until the brain is told that the body is `halted`, or not. A state that is not read
    /// yet gives way to a newer one.
    async fn told_of_the_body(socket: &mut Receiver<CoreToPlugin>, halted: bool) {
        loop {
            let next = tokio::time::timeout(Duration::from_secs(10), socket.receive()).await;
            let message = next.unwrap().unwrap().unwrap().message;
            if matches!(message, Some(core_to_plugin::Message::BodyState(state)) if state.halted == halted)
            {
                return;
            }
        }
    }

    #[tokio::test]
    async fn a_new_spec_ends_what_it_leaves_out_and_restarts_connections_on_new_kinds() {
        let folder = tempfile::tempdir().unwrap();
        let mut both = Spec::decode(spec(&["brain"], None).as_slice()).unwrap();
        both.host_connections = vec![HostConnection {
            name: "call".to_owned(),
            ..HostConnection::default()
        }];
        let mut core = configured(&folder, &both.encode_to_vec());
        let (mut asked, _sockets) = launched(&mut core);
        let call = core.attach("call").unwrap();

        let mut more = both.clone();
        let command = include_bytes!("../../../../contract/proto/kindpkg/command.v1beta1.binpb");
        let files = include_bytes!("../../../../contract/proto/kindpkg/files.v1beta1.binpb");
        more.kinds = [command.to_vec(), files.to_vec()]
            .map(|package| KindPackage {
                package: package.into(),
            })
            .to_vec();
        core.configure(&more.encode_to_vec(), 0).unwrap();
        assert_eq!(ended(&mut asked), ["voice"]);
        assert_eq!(*call.ended.borrow(), "the spec changed");

        // The numbers of the devices lead to places in this list.
        let call = core.attach("call").unwrap();
        more.kinds.reverse();
        core.configure(&more.encode_to_vec(), 0).unwrap();
        assert_eq!(*call.ended.borrow(), "the spec changed");
        more.host_connections.clear();

        more.plugins.retain(|plugin| plugin.name == "voice");
        core.configure(&more.encode_to_vec(), 0).unwrap();
        assert_eq!(ended(&mut asked), ["brain"]);
        assert_eq!(plugins(&mut core), ["voice"]);
    }

    #[tokio::test]
    async fn what_a_brain_says_it_does_is_an_event_and_is_gone_when_it_starts_again() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        let (_asked, _sockets) = launched(&mut core);
        greets(&mut core, "brain", Role::Brain);
        let report = BrainReport {
            message: "reading".to_owned(),
            ..BrainReport::default()
        };
        says(
            &mut core,
            "brain",
            plugin_to_core::Message::BrainReport(report),
        );
        assert_eq!(core.status().unwrap().brains[0].message, "reading");

        let Found::Kept(events) = core.journal.kept_events().after(0, 100).unwrap() else {
            panic!("expired");
        };
        assert!(events.iter().any(|event| matches!(
            &event.data,
            Some(Data::Brain(state)) if state.message == "reading"
        )));

        core.start("brain", "again".to_owned());
        assert_eq!(core.status().unwrap().brains[0].message, "");
    }

    /// What the plugin was told and has not read yet.
    async fn heard(socket: &mut Receiver<CoreToPlugin>) -> Vec<core_to_plugin::Message> {
        let mut heard = Vec::new();
        let soon = Duration::from_millis(100);
        while let Ok(next) = tokio::time::timeout(soon, socket.receive()).await {
            heard.extend(next.unwrap().unwrap().message);
        }
        heard
    }

    /// The writers of the sockets get no turn before the test waits, so what is told at once waits too.
    #[tokio::test]
    async fn a_state_in_a_slot_that_waits_gives_way_and_its_slot_is_free() {
        use core_to_plugin::Message as Told;

        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &with_voice(1000, false));
        let (_asked, mut sockets) = launched(&mut core);
        greets(&mut core, "voice", Role::Connection);
        let kinds = Package::common().unwrap();
        let tools = kinds
            .iter()
            .find(|kind| kind.version.name.contains("/tools/"))
            .unwrap();
        let register = RegisterUnit {
            unit: "voice".to_owned(),
            devices: vec![DeviceOffer {
                name: "voice.tools".to_owned(),
                kind: Some(tools.version.clone()),
                ..DeviceOffer::default()
            }],
            reach: Reach::InBox.into(),
            ..RegisterUnit::default()
        };
        let number = core.registry.register("voice", register).unwrap().numbers[0];
        let hello = Hello {
            contract: CONTRACT.to_owned(),
            role: Role::Brain.into(),
            kinds: vec![tools.version.clone()],
            ..Hello::default()
        };
        says(&mut core, "brain", plugin_to_core::Message::Hello(hello));

        let mut pools: Vec<Pool> = (1..=2)
            .map(|number| Pool::new(number, 1, 16).unwrap())
            .collect();
        let opens = |core: &mut Core, pool: &Pool| {
            let (offer, file) = pool.offer(number, "tools").unwrap();
            let message = PluginToCore {
                message: Some(plugin_to_core::Message::OpenPool(offer)),
            };
            core.plugin_said("voice", message, Some(file));
        };
        let shows = |core: &mut Core, pool: &mut Pool| {
            let slot = pool.write(|bytes| bytes.len());
            let piece = StreamPiece {
                event: Some(StreamEvent {
                    device_number: number,
                    stream: "tools".to_owned(),
                    slot: Some(slot.unwrap()),
                    ..StreamEvent::default()
                }),
            };
            says(core, "voice", plugin_to_core::Message::StreamPiece(piece));
        };
        opens(&mut core, &pools[0]);
        for _ in 0..3 {
            shows(&mut core, &mut pools[0]);
        }
        let free: Vec<u32> = heard(sockets.get_mut("voice").unwrap())
            .await
            .into_iter()
            .filter_map(|told| match told {
                Told::SlotFree(free) => Some(free.slot),
                _ => None,
            })
            .collect();
        assert_eq!(free, [0, 1]);
        let brain = sockets.get_mut("brain").unwrap();
        let told = heard(brain).await;
        let [.., Told::PoolOpened(opened), Told::StreamEvent(event)] = told.as_slice() else {
            panic!("{told:?}");
        };
        let slot = event.slot.unwrap();
        assert_eq!((slot.pool, slot.slot), (opened.pool, 2));
        says(
            &mut core,
            "brain",
            plugin_to_core::Message::ReturnSlot(ReturnSlot {
                pool: slot.pool,
                slot: slot.slot,
            }),
        );

        // One that still waits goes with its pool.
        pools[0].freed(0);
        shows(&mut core, &mut pools[0]);
        opens(&mut core, &pools[1]);
        let told = heard(sockets.get_mut("brain").unwrap()).await;
        assert!(
            matches!(told.as_slice(), [Told::PoolClosed(closed)] if closed.pool == slot.pool),
            "{told:?}"
        );
        shows(&mut core, &mut pools[1]);
        let told = heard(sockets.get_mut("brain").unwrap()).await;
        assert!(
            matches!(told.as_slice(), [Told::PoolOpened(_), Told::StreamEvent(_)]),
            "{told:?}"
        );
    }

    #[test]
    fn a_full_disk_and_a_launcher_that_is_silent_are_said_as_they_are() {
        assert!(matches!(failed(&JournalError::DiskFull), Failed::DiskFull));

        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        assert!(core.status().unwrap().launcher_answers);
        core.started -= Duration::from_secs(20);
        assert!(!core.status().unwrap().launcher_answers);
    }

    #[test]
    fn a_halt_that_the_disk_did_not_take_is_written_later_and_ended_by_its_number() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        let first = halted(&mut core, "stop");
        core.journal.refuse_halts_that_say("unwritable");
        assert!(core.halt(None, "unwritable").is_err());
        // The number that status says is refused with what status says.
        assert_eq!(core.status().unwrap().halt.unwrap().number, first);
        let Err(Failed::Precondition(refused)) = core.resume(first) else {
            panic!("not refused");
        };
        assert!(
            core.status()
                .unwrap()
                .halt
                .unwrap()
                .reason
                .contains(&refused)
        );

        core.journal.take_halts_again();
        core.retried_ns = -super::super::RETRY_EVERY_NS;
        core.tick();
        let state = core.status().unwrap().halt.unwrap();
        assert_eq!((state.halted, state.reason.as_str()), (true, "unwritable"));
        assert!(state.number > first);
        assert!(core.halted.is_some());
        assert!(!core.resume(state.number).unwrap().halted);
    }

    #[test]
    fn room_that_was_given_up_is_taken_again_with_no_other_write() {
        let folder = tempfile::tempdir().unwrap();
        let mut core = configured(&folder, &spec(&["brain"], None));
        std::fs::remove_file(folder.path().join("reserve-stops")).unwrap();
        assert!(core.status().unwrap().disk_full);
        core.retried_ns = -super::super::RETRY_EVERY_NS;
        core.tick();
        assert!(!core.status().unwrap().disk_full);
    }
}
