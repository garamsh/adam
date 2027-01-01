// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! The way of an action, through the program `adam-core`.

#[path = "fake_body/body.rs"]
mod body;
#[path = "fake_body/voice.rs"]
mod voice_unit;

use adam_contract::body::v1alpha1::{
    ForgetRequest, GetStatusRequest, KindPackage, Route, SayRequest, Spec, Status,
    body_service_client::BodyServiceClient, event::Data,
};
use adam_contract::core::v1alpha1::{
    ActionContent, BrainActivity, DeviceLimits, End, EndReason, Outcome, Piece, UnconfirmedStop,
};
use adam_contract::files::v1alpha1::Values as FilesValues;
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, AskAction, AskOpen, BrainReport, CancelAction,
    DeviceOffer, HaltDone, NotStarted, OpenAnswer, OutputPiece, Reach, Reached, Refusal,
    RequestHalt, Role, Running, SendAction, SendPiece, StatePart, StateWrite, UnitReach, Unknown,
    WithdrawUnit, action_report, action_state, core_to_plugin, halt_to_core, input, late_answer,
    open_answer, plugin_to_core, state_write,
};
use adam_contract::text::v1alpha1::{Heard, Say};
use body::{Body, Launcher, Plug, hello};
use bytes::Bytes;
use hyper_util::rt::TokioIo;
use prost::Message;
use std::time::{Duration, Instant};
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tonic::transport::{Channel, Endpoint, Uri};
use voice_unit::{check, command_kind, register, routed};

/// A running core, its brain caught up and the unit registered.
struct Run {
    body: Body,
    launcher: Launcher,
    brain: Plug,
    voice: Plug,
    run_id: String,
    prefix: String,
    number: u64,
    epoch: u64,
}

/// The brain says hello, and all that it is told up to `CaughtUp` comes back, with the run's id.
async fn hello_of_brain(brain: &mut Plug) -> (String, Vec<core_to_plugin::Message>) {
    let mut said = hello(Role::Brain);
    said.kinds = vec![command_kind(), files_kind().version, kind("/text/").version];
    brain.say(plugin_to_core::Message::Hello(said)).await;
    let Some(core_to_plugin::Message::Welcome(welcome)) = brain.hear().await else {
        panic!("expected a welcome");
    };
    let mut told = Vec::new();
    loop {
        match brain.told().await {
            core_to_plugin::Message::CaughtUp(_) => return (welcome.run_id, told),
            message => told.push(message),
        }
    }
}

fn files_kind() -> Package {
    kind("/files/")
}

fn kind(named: &str) -> Package {
    Package::common()
        .unwrap()
        .into_iter()
        .find(|package| package.version.name.contains(named))
        .unwrap()
}

/// The number of `host.text`, the first that a core gives.
const HOST_TEXT: u64 = 1;

/// [`routed`], with what the host says and hears routed to the brain too.
fn with_host() -> Spec {
    let mut spec = routed(0, Reach::InBox);
    spec.routes.push(Route {
        connection: "host".to_owned(),
        brain: "brain".to_owned(),
        ..Route::default()
    });
    spec
}

/// The unit with a second device, of which some actions need no intent.
fn with_files() -> plugin_to_core::Message {
    let plugin_to_core::Message::RegisterUnit(mut register) = register(Reach::InBox) else {
        panic!("not a registration");
    };
    register.identity = Some(adam_contract::core::v1alpha1::Identity {
        mark: Bytes::from_static(b"the very same thing"),
        ..Default::default()
    });
    register.devices.push(DeviceOffer {
        name: "voice.files".to_owned(),
        kind: Some(files_kind().version),
        values: FilesValues {
            folder: "/work".to_owned(),
            ..FilesValues::default()
        }
        .encode_to_vec()
        .into(),
        ..DeviceOffer::default()
    });
    plugin_to_core::Message::RegisterUnit(register)
}

async fn register_both(launcher: &mut Launcher, voice: &mut Plug) -> (Vec<u64>, u64, AskOpen) {
    voice.say(with_files()).await;
    check(launcher, true).await;
    let registered = match voice.told().await {
        core_to_plugin::Message::UnitRegistered(registered) => registered,
        other => panic!("expected a registration: {other:?}"),
    };
    let core_to_plugin::Message::AskOpen(ask) = voice.told().await else {
        panic!("expected the question about open actions");
    };
    (registered.device_numbers, registered.epoch, ask)
}

async fn start(spec: &Spec) -> Run {
    let mut body = Body::new(spec);
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    let (run_id, told) = hello_of_brain(&mut brain).await;
    let Some(core_to_plugin::Message::BrainStart(begin)) = told.first() else {
        panic!("expected the start: {told:?}");
    };
    voice.hello().await;
    let (numbers, epoch, _) = register_both(&mut launcher, &mut voice).await;
    brain.devices().await;
    Run {
        body,
        launcher,
        brain,
        voice,
        run_id,
        prefix: begin.key_prefix.clone(),
        number: numbers[0],
        epoch,
    }
}

impl Run {
    fn key(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }

    fn command(&self, name: &str) -> SendAction {
        SendAction {
            content: ActionContent {
                device: "voice.command".to_owned(),
                r#type: "start".to_owned(),
                arguments: Bytes::from_static(b"arguments"),
                observation: 0,
            }
            .encode_to_vec()
            .into(),
            run_id: self.run_id.clone(),
            device_number: self.number,
            epoch: self.epoch,
            valid_for_ms: 60_000,
            repeat_key: self.key(name),
        }
    }

    fn say(&self, name: &str, text: &str) -> SendAction {
        let say = Say {
            text: text.to_owned(),
            ..Say::default()
        };
        SendAction {
            content: ActionContent {
                device: "host.text".to_owned(),
                r#type: "say".to_owned(),
                arguments: say.encode_to_vec().into(),
                observation: 0,
            }
            .encode_to_vec()
            .into(),
            device_number: HOST_TEXT,
            ..self.command(name)
        }
    }

    /// Each text that was kept, with its key.
    fn said(&self) -> Vec<(String, String)> {
        let said = self.events().into_iter().filter_map(|data| match data {
            Data::Said(said) => Some((said.repeat_key, said.say.unwrap().text)),
            _ => None,
        });
        said.collect()
    }

    async fn brain_says(&mut self, message: plugin_to_core::Message) {
        self.brain.say(message).await;
    }

    async fn refused(&mut self, send: SendAction) -> Refusal {
        let key = send.repeat_key.clone();
        self.brain_says(plugin_to_core::Message::SendAction(send))
            .await;
        let core_to_plugin::Message::ActionRefused(refused) = self.brain.told().await else {
            panic!("expected a refusal");
        };
        assert_eq!(refused.repeat_key, key);
        refused.refusal()
    }

    /// Sends a command and takes the `Act` and the answer to the brain.
    async fn sent(&mut self, name: &str) -> String {
        let send = self.command(name);
        self.brain_says(plugin_to_core::Message::SendAction(send.clone()))
            .await;
        let core_to_plugin::Message::Act(act) = self.voice.told().await else {
            panic!("expected the action");
        };
        assert_eq!(act.content, send.content);
        let envelope = act.envelope.unwrap();
        assert_eq!(envelope.repeat_key, send.repeat_key);
        assert_eq!((envelope.sending, envelope.epoch), (1, self.epoch));
        let core_to_plugin::Message::ActionAccepted(accepted) = self.brain.told().await else {
            panic!("expected it accepted");
        };
        assert_eq!(accepted.repeat_key, send.repeat_key);
        send.repeat_key
    }

    async fn report(&mut self, key: &str, report: action_report::Report) {
        let report = ActionReport {
            repeat_key: key.to_owned(),
            sending: 1,
            report: Some(report),
        };
        self.voice
            .say(plugin_to_core::Message::ActionReport(report))
            .await;
    }

    async fn state(&mut self) -> action_state::State {
        let core_to_plugin::Message::ActionState(state) = self.brain.told().await else {
            panic!("expected the state of an action");
        };
        state.state.unwrap()
    }

    async fn end_of(&mut self, key: &str) -> End {
        let core_to_plugin::Message::ActionEnd(end) = self.brain.told().await else {
            panic!("expected an end");
        };
        assert_eq!(end.repeat_key, key);
        end.end.unwrap()
    }

    async fn stop(&mut self, key: &str) -> bool {
        let core_to_plugin::Message::CancelSending(stop) = self.voice.told().await else {
            panic!("expected a stop");
        };
        assert_eq!((stop.repeat_key.as_str(), stop.sending), (key, 1));
        stop.halt
    }

    /// Ends the core and starts it again, with the same launcher, a new brain and connection.
    async fn restart(&mut self) -> (Vec<core_to_plugin::Message>, AskOpen) {
        self.body.kill();
        self.body.start();
        let mut launcher = self.body.launcher().await;
        launcher.running = self.launcher.running.clone();
        for _ in 0..2 {
            launcher.end().await;
        }
        let [brain, voice] = launcher.start_both().await;
        self.launcher = launcher;
        self.brain = Plug::new(brain);
        self.voice = Plug::new(voice);
        let (run_id, told) = hello_of_brain(&mut self.brain).await;
        self.run_id = run_id;
        self.voice.hello().await;
        let (numbers, epoch, ask) = register_both(&mut self.launcher, &mut self.voice).await;
        self.number = numbers[0];
        self.epoch = epoch;
        self.brain.devices().await;
        (told, ask)
    }

    async fn host(&self) -> BodyServiceClient<Channel> {
        let path = self.body.folder.path().join("body.sock");
        let channel =
            Endpoint::try_from("http://body")
                .unwrap()
                .connect_with_connector(tower::service_fn(move |_: Uri| {
                    let path = path.clone();
                    async move {
                        Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(path).await?))
                    }
                }))
                .await
                .unwrap();
        BodyServiceClient::new(channel)
    }

    async fn status(&self) -> Status {
        let status = self.host().await.get_status(GetStatusRequest {}).await;
        status.unwrap().into_inner().status.unwrap()
    }

    /// Whether the host is told that the body is idle, and the open actions it is told of.
    async fn idle_and_open(&self) -> (bool, Vec<String>) {
        let status = self.status().await;
        (status.idle, status.open_actions)
    }

    /// The host has the conversation forgotten. The answer is the units that are left.
    async fn forget(&self, key: &str) -> JoinHandle<Vec<String>> {
        let mut host = self.host().await;
        let request = ForgetRequest {
            key: key.to_owned(),
            brain: String::new(),
        };
        tokio::spawn(async move { host.forget(request).await.unwrap().into_inner().units_left })
    }

    /// The brain is ended and started again. Returns what the new one is told.
    async fn new_brain(&mut self) -> Vec<core_to_plugin::Message> {
        let end = self.launcher.end().await;
        assert_eq!(end.plugin, "brain");
        self.launcher.ended("brain", &end.instance).await;
        self.brain = Plug::new(self.launcher.start().await);
        let (_, told) = hello_of_brain(&mut self.brain).await;
        told
    }

    /// The next word to the connection that is about a conversation that is over.
    async fn next_erase(&mut self) -> String {
        loop {
            if let core_to_plugin::Message::EraseActions(erase) = self.voice.told().await {
                assert_eq!(erase.unit, "voice");
                return erase.key_prefix;
            }
        }
    }

    async fn erased(&mut self, key_prefix: &str) {
        let erased = ActionsErased {
            unit: "voice".to_owned(),
            key_prefix: key_prefix.to_owned(),
        };
        self.voice
            .say(plugin_to_core::Message::ActionsErased(erased))
            .await;
    }

    /// Writes a record that holds these keys and inputs.
    async fn settle(&mut self, number: u64, settled_keys: Vec<String>, held_inputs: Vec<u64>) {
        let write = StateWrite {
            what: Some(state_write::What::Record(number)),
            part: Some(StatePart {
                data: Bytes::from_static(b"record"),
                last: true,
            }),
            held_inputs,
            settled_keys,
        };
        self.brain_says(plugin_to_core::Message::StateWrite(write))
            .await;
    }

    fn events(&self) -> Vec<Data> {
        let (events, _) = self.body.events();
        events.into_iter().filter_map(|event| event.data).collect()
    }
}

fn done() -> End {
    End {
        outcome: Outcome::Done.into(),
        ..End::default()
    }
}

#[tokio::test]
async fn a_body_with_an_open_action_is_idle_only_after_the_action_ends() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    run.brain_says(plugin_to_core::Message::BrainReport(BrainReport {
        activity: BrainActivity::Idle.into(),
        ..BrainReport::default()
    }))
    .await;
    let key = run.sent("one").await;

    assert_eq!(run.idle_and_open().await, (false, vec![key.clone()]));

    run.report(&key, action_report::Report::Ended(done())).await;
    assert_eq!(run.end_of(&key).await, done());
    assert_eq!(run.idle_and_open().await, (true, Vec::new()));
}

#[tokio::test]
async fn a_stuck_brain_keeps_the_body_from_idle_only_while_it_has_work() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    for (number, no_work) in [("one", false), ("two", true)] {
        run.brain_says(plugin_to_core::Message::BrainReport(BrainReport {
            activity: BrainActivity::Stuck.into(),
            no_work,
            ..BrainReport::default()
        }))
        .await;
        // The action's answer comes after the core has taken the report in.
        let key = run.sent(number).await;
        run.report(&key, action_report::Report::Ended(done())).await;
        assert_eq!(run.end_of(&key).await, done());

        assert_eq!(run.idle_and_open().await, (no_work, Vec::new()));
    }
}

#[tokio::test]
async fn an_action_goes_to_its_connection_and_what_comes_of_it_to_its_brain() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let running = Running {
        detail: Bytes::from_static(b"where"),
    };
    run.report(&key, action_report::Report::Running(running.clone()))
        .await;
    assert_eq!(run.state().await, action_state::State::Running(running));
    let piece = OutputPiece {
        stream: "stdout".to_owned(),
        offset: 0,
        data: Bytes::from_static(b"out"),
        next_offset: 3,
    };
    run.report(&key, action_report::Report::Output(piece.clone()))
        .await;
    run.report(&key, action_report::Report::Ended(done())).await;
    let core_to_plugin::Message::ActionOutput(output) = run.brain.told().await else {
        panic!("expected the output before the end");
    };
    assert_eq!(output.piece, Some(piece));
    assert_eq!(run.end_of(&key).await, done());

    // Asked for again, it is not sent again.
    let again = run.command("one");
    run.brain_says(plugin_to_core::Message::SendAction(again))
        .await;
    assert_eq!(run.state().await, action_state::State::Ended(done()));
    let mut other = run.command("one");
    other.content = ActionContent {
        device: "voice.command".to_owned(),
        r#type: "start".to_owned(),
        ..ActionContent::default()
    }
    .encode_to_vec()
    .into();
    assert_eq!(run.refused(other).await, Refusal::KeyUsed);

    // Once the brain's state holds the end, the connection is told to forget the key.
    let settle = StateWrite {
        what: Some(state_write::What::Record(1)),
        part: Some(StatePart {
            data: Bytes::from_static(b"record"),
            last: true,
        }),
        settled_keys: vec![key.clone()],
        ..StateWrite::default()
    };
    run.brain_says(plugin_to_core::Message::StateWrite(settle))
        .await;
    let core_to_plugin::Message::ForgetActions(forget) = run.voice.told().await else {
        panic!("expected to forget");
    };
    assert_eq!(forget.repeat_keys, std::slice::from_ref(&key));
    let forgotten = ActionsForgotten {
        unit: "voice".to_owned(),
        repeat_keys: forget.repeat_keys,
    };
    run.voice
        .say(plugin_to_core::Message::ActionsForgotten(forgotten))
        .await;

    let kinds: Vec<&str> = run
        .events()
        .iter()
        .filter_map(|data| match data {
            Data::ActionSent(sent) if sent.repeat_key == key => Some("sent"),
            Data::ActionOutput(_) => Some("output"),
            Data::ActionEnded(_) => Some("ended"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["sent", "output", "ended"]);
}

#[tokio::test]
async fn an_action_the_core_does_not_take_is_refused_with_why() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let mut send = run.command("run");
    send.run_id = "another".to_owned();
    assert_eq!(run.refused(send).await, Refusal::Invalid);
    let mut send = run.command("long");
    send.valid_for_ms = 600_001;
    assert_eq!(run.refused(send).await, Refusal::Invalid);
    let mut send = run.command("number");
    send.device_number += 100;
    assert_eq!(run.refused(send).await, Refusal::Gone);
    let mut send = run.command("epoch");
    send.epoch += 1;
    assert_eq!(run.refused(send).await, Refusal::OldEpoch);
    let mut send = run.command("own");
    send.repeat_key = "another-brain-1".to_owned();
    assert_eq!(run.refused(send).await, Refusal::Invalid);
    // One at a time on this device.
    run.sent("first").await;
    let send = run.command("second");
    assert_eq!(run.refused(send).await, Refusal::TooManyOpen);
}

#[tokio::test]
async fn an_action_that_needs_no_intent_goes_the_same_way() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let mut send = run.command("read");
    send.content = ActionContent {
        device: "voice.files".to_owned(),
        r#type: "read".to_owned(),
        ..ActionContent::default()
    }
    .encode_to_vec()
    .into();
    send.device_number = run.number + 1;
    let key = send.repeat_key.clone();
    run.brain_says(plugin_to_core::Message::SendAction(send))
        .await;
    let core_to_plugin::Message::Act(_) = run.voice.told().await else {
        panic!("expected the action");
    };
    let core_to_plugin::Message::ActionAccepted(_) = run.brain.told().await else {
        panic!("expected it accepted");
    };
    run.brain_says(plugin_to_core::Message::CancelAction(CancelAction {
        repeat_key: key.clone(),
    }))
    .await;
    assert!(!run.stop(&key).await);
    run.report(&key, action_report::Report::Ended(done())).await;
    assert_eq!(run.end_of(&key).await, done());
    // The core keeps none of it on the disk: a core that starts again does not know it.
    let (told, ask) = run.restart().await;
    assert!(ask.sendings.is_empty());
    let ended = |message: &core_to_plugin::Message| {
        matches!(message, core_to_plugin::Message::ActionEnd(_))
    };
    assert!(!told.iter().any(ended), "{told:?}");
}

#[tokio::test]
async fn a_core_that_died_asks_the_connection_before_it_gives_up() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let (_, ask) = run.restart().await;
    let [open] = ask.sendings.as_slice() else {
        panic!("expected the one open sending: {ask:?}");
    };
    assert_eq!((open.repeat_key.as_str(), open.sending), (key.as_str(), 1));
    assert_eq!(open.r#type, "start");
    // Nothing new goes to the unit while it is asked.
    let send = run.command("two");
    assert_eq!(run.refused(send).await, Refusal::Away);
    let answer = OpenAnswer {
        repeat_key: key.clone(),
        sending: 1,
        answer: Some(open_answer::Answer::Ended(done())),
    };
    run.voice
        .say(plugin_to_core::Message::OpenAnswer(answer))
        .await;
    assert_eq!(run.end_of(&key).await, done());
    let devices = run.brain.devices().await;
    assert!(devices.iter().all(|device| device.reachable));
}

#[tokio::test]
async fn what_a_connection_cannot_tell_is_uncertain() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    run.restart().await;
    let answer = OpenAnswer {
        repeat_key: key.clone(),
        sending: 1,
        answer: Some(open_answer::Answer::Unknown(Unknown {})),
    };
    run.voice
        .say(plugin_to_core::Message::OpenAnswer(answer))
        .await;
    let end = run.end_of(&key).await;
    assert_eq!(
        (end.outcome(), end.reason()),
        (Outcome::Uncertain, EndReason::Unknown)
    );
}

#[tokio::test]
async fn an_action_of_a_unit_that_stays_away_is_uncertain_and_asked_about_when_it_is_back() {
    let mut run = start(&routed(200, Reach::InBox)).await;
    let key = run.sent("one").await;
    let withdrawn = WithdrawUnit {
        unit: "voice".to_owned(),
        reason: String::new(),
    };
    run.voice
        .say(plugin_to_core::Message::WithdrawUnit(withdrawn))
        .await;
    assert!(run.brain.devices().await.is_empty());
    let end = run.end_of(&key).await;
    assert_eq!(end.reason(), EndReason::AwayTooLong);

    let (_, _, ask) = register_both(&mut run.launcher, &mut run.voice).await;
    assert_eq!(ask.sendings[0].repeat_key, key);
    run.brain.devices().await;
    let answer = OpenAnswer {
        repeat_key: key.clone(),
        sending: 1,
        answer: Some(open_answer::Answer::Ended(done())),
    };
    run.voice
        .say(plugin_to_core::Message::OpenAnswer(answer))
        .await;
    let core_to_plugin::Message::Input(late) = run.brain.told().await else {
        panic!("expected what was learned");
    };
    let Some(input::What::LateAnswer(late)) = late.what else {
        panic!("not a late answer");
    };
    assert_eq!(late.answer, Some(late_answer::Answer::Ended(done())));
    let learned = |data: &Data| matches!(data, Data::ActionLearned(_));
    assert!(run.events().iter().any(learned));
}

#[tokio::test]
async fn a_cancel_is_sent_again_until_the_end_is_there() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let cancel = CancelAction {
        repeat_key: key.clone(),
    };
    run.brain_says(plugin_to_core::Message::CancelAction(cancel))
        .await;
    assert!(!run.stop(&key).await);
    let running = action_report::Report::Running(Running::default());
    run.report(&key, running).await;
    assert!(!run.stop(&key).await);
    // Also after the core's own death.
    run.restart().await;
    assert!(!run.stop(&key).await);
    let ask = AskAction {
        repeat_key: key.clone(),
        output_from: 7,
    };
    run.brain_says(plugin_to_core::Message::AskAction(ask))
        .await;
    assert!(matches!(run.state().await, action_state::State::Running(_)));
    let core_to_plugin::Message::FollowOutput(follow) = run.voice.told().await else {
        panic!("expected the output asked for");
    };
    assert_eq!(follow.from_offset, 7);
}

#[tokio::test]
async fn a_stop_is_sent_once_the_unit_is_reached_again() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let reach = |reachable| {
        plugin_to_core::Message::UnitReach(UnitReach {
            unit: "voice".to_owned(),
            reachable,
        })
    };
    run.voice.say(reach(false)).await;
    run.brain.devices().await;
    let cancel = CancelAction {
        repeat_key: key.clone(),
    };
    run.brain_says(plugin_to_core::Message::CancelAction(cancel))
        .await;
    // Answered after the cancel, so the core has taken that while the unit was away.
    let ask = AskAction {
        repeat_key: key.clone(),
        output_from: 0,
    };
    run.brain_says(plugin_to_core::Message::AskAction(ask))
        .await;
    run.state().await;
    run.voice.say(reach(true)).await;
    assert!(!run.stop(&key).await);
}

/// The kind whose `follow` takes pieces.
const ARM: &[u8] = include_bytes!("../../../pkg/sdk/receive/testdata/arm.binpb");

/// The arm of the unit takes this many positions ahead. No piece of a test ends further.
const MAX_AHEAD: u64 = 40;
const MEBIBYTE: usize = 1 << 20;

/// As `start`, but the unit has one device whose kind takes pieces.
async fn start_with_an_arm() -> Run {
    let arm = Package::parse(ARM).unwrap().version;
    let mut spec = routed(0, Reach::InBox);
    spec.kinds.push(KindPackage {
        package: Bytes::from_static(ARM),
    });
    let mut run = start(&spec).await;
    let plugin_to_core::Message::RegisterUnit(mut register) = with_files() else {
        panic!("not a registration");
    };
    register.devices = vec![DeviceOffer {
        name: "voice.arm".to_owned(),
        kind: Some(arm),
        limits: Some(DeviceLimits {
            max_ahead: MAX_AHEAD,
            ..DeviceLimits::default()
        }),
        ..DeviceOffer::default()
    }];
    run.voice
        .say(plugin_to_core::Message::RegisterUnit(register))
        .await;
    check(&mut run.launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(registered) = run.voice.told().await else {
        panic!("expected a registration");
    };
    (run.number, run.epoch) = (registered.device_numbers[0], registered.epoch);
    let ask = run.voice.told().await;
    assert!(matches!(ask, core_to_plugin::Message::AskOpen(_)));
    run
}

impl Run {
    /// Opens an output on the arm, and the connection hears of it.
    async fn follow(&mut self, name: &str) -> String {
        let follow = SendAction {
            content: ActionContent {
                device: "voice.arm".to_owned(),
                r#type: "follow".to_owned(),
                ..ActionContent::default()
            }
            .encode_to_vec()
            .into(),
            ..self.command(name)
        };
        let key = follow.repeat_key.clone();
        self.brain_says(plugin_to_core::Message::SendAction(follow))
            .await;
        // A report before the core has the action would be of nothing that it knows.
        let act = self.voice.told().await;
        assert!(matches!(act, core_to_plugin::Message::Act(_)));
        key
    }

    async fn piece(&mut self, key: &str, position: u64) {
        let piece = Piece {
            position,
            next_position: position + 1,
            data: vec![0; MEBIBYTE].into(),
            last: false,
        };
        self.brain_says(plugin_to_core::Message::SendPiece(SendPiece {
            repeat_key: key.to_owned(),
            piece: Some(piece),
        }))
        .await;
    }

    async fn reached(&mut self, key: &str, position: u64) {
        self.report(key, action_report::Report::Reached(Reached { position }))
            .await;
    }

    /// The next word to the brain about an output. What is told of devices and of what was accepted
    /// is left out.
    async fn told_of_an_output(&mut self) -> core_to_plugin::Message {
        loop {
            let told = self.brain.told().await;
            if matches!(
                told,
                core_to_plugin::Message::PieceRefused(_)
                    | core_to_plugin::Message::OutputReached(_)
                    | core_to_plugin::Message::ActionEnd(_)
            ) {
                return told;
            }
        }
    }

    async fn room(&mut self) -> (String, u64) {
        let core_to_plugin::Message::OutputReached(reached) = self.told_of_an_output().await else {
            panic!("expected how far an output got");
        };
        (reached.repeat_key, reached.position)
    }

    async fn no_room(&mut self) -> (String, u64) {
        let core_to_plugin::Message::PieceRefused(refused) = self.told_of_an_output().await else {
            panic!("expected a refused piece");
        };
        assert!(refused.reason.contains("to apply"), "{}", refused.reason);
        (refused.repeat_key, refused.position)
    }

    /// The connection reads so many pieces.
    async fn takes_pieces(&mut self, count: u64) {
        for _ in 0..count {
            let told = self.voice.told().await;
            assert!(matches!(told, core_to_plugin::Message::TakePiece(_)));
        }
    }

    /// How many pieces the connection reads before the message that `is_last` names.
    async fn pieces_before(&mut self, is_last: fn(&core_to_plugin::Message) -> bool) -> u64 {
        let mut read = 0;
        loop {
            match self.voice.told().await {
                message if is_last(&message) => return read,
                core_to_plugin::Message::TakePiece(_) => read += 1,
                _ => {}
            }
        }
    }
}

/// Pieces that all wait for the connection, whose socket takes far less than one.
const WAITING: u64 = 7;

#[tokio::test]
async fn a_cut_overtakes_the_pieces_that_a_slow_connection_has_not_read() {
    let mut run = start_with_an_arm().await;
    let key = run.follow("one").await;
    for position in 0..WAITING {
        run.piece(&key, position).await;
    }
    let cancel = CancelAction {
        repeat_key: key.clone(),
    };
    run.brain_says(plugin_to_core::Message::CancelAction(cancel))
        .await;
    // The connection has read none of the pieces when it hears of the cut.
    let cut = run.voice.cut_off().await;
    assert_eq!((cut.repeat_key.as_str(), cut.sending), (key.as_str(), 1));
    let read = run
        .pieces_before(|told| matches!(told, core_to_plugin::Message::CancelSending(_)))
        .await;
    // The one that was being written, and the one after it.
    assert!(read <= 2, "{read} pieces came after the cut");
}

#[tokio::test]
async fn a_halt_overtakes_the_pieces_that_a_slow_connection_has_not_read() {
    let mut run = start_with_an_arm().await;
    let key = run.follow("one").await;
    for position in 0..WAITING {
        run.piece(&key, position).await;
    }
    // Refused, so the core has had all before it.
    run.piece(&key, 0).await;
    let refused = run.told_of_an_output().await;
    assert!(matches!(refused, core_to_plugin::Message::PieceRefused(_)));
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    run.voice.say_on_halt(request).await;
    run.voice.halted().await;
    let read = run
        .pieces_before(|told| matches!(told, core_to_plugin::Message::CancelSending(_)))
        .await;
    assert!(read <= 2, "{read} pieces came after the halt");
}

#[tokio::test]
async fn the_pieces_of_a_brain_that_died_do_not_hold_up_what_comes_after() {
    let mut run = start_with_an_arm().await;
    let key = run.follow("one").await;
    for position in 0..WAITING {
        run.piece(&key, position).await;
    }
    // The core has a brain ended that says hello twice.
    run.brain_says(plugin_to_core::Message::Hello(hello(Role::Brain)))
        .await;
    assert_eq!(run.launcher.end().await.plugin, "brain");
    run.voice.released().await;
    let end = End {
        outcome: Outcome::Cancelled.into(),
        reason: EndReason::SenderGone.into(),
        ..End::default()
    };
    run.report(&key, action_report::Report::Ended(end)).await;
    // The answer to a unit that it registers now is behind all that waited.
    run.voice.say(register(Reach::InBox)).await;
    check(&mut run.launcher, true).await;
    let read = run
        .pieces_before(|told| matches!(told, core_to_plugin::Message::UnitRegistered(_)))
        .await;
    assert!(read <= 2, "{read} pieces came after the release");
}

#[tokio::test]
async fn a_connection_never_has_more_than_8_mib_to_apply() {
    let mut run = start_with_an_arm().await;
    let (one, two) = (run.follow("one").await, run.follow("two").await);
    for position in 0..6 {
        run.piece(&one, position).await;
    }
    run.piece(&two, 0).await;
    // An eighth of 1 MiB would fit, were it not for what a piece counts beside its data.
    run.piece(&two, 1).await;
    assert_eq!(run.no_room().await, (two.clone(), 1));
    run.piece(&one, 6).await;
    assert_eq!(run.no_room().await, (one.clone(), 6));
    run.takes_pieces(7).await;

    // What one output has applied makes room for both, and each hears of it.
    run.reached(&one, 2).await;
    let mut told = [run.room().await, run.room().await];
    told.sort();
    assert_eq!(told, [(one.clone(), 2), (two.clone(), 0)]);
    run.piece(&two, 1).await;
    run.piece(&one, 6).await;
    run.piece(&one, 7).await;
    assert_eq!(run.no_room().await, (one.clone(), 7));
    run.takes_pieces(2).await;

    // The end of an output makes room too.
    let end = End {
        position: Some(1),
        ..done()
    };
    run.report(&two, action_report::Report::Ended(end)).await;
    let told = [run.told_of_an_output().await, run.told_of_an_output().await];
    let room = told.iter().any(|told| {
        matches!(
            told,
            core_to_plugin::Message::OutputReached(reached)
                if (reached.repeat_key.as_str(), reached.position) == (one.as_str(), 2)
        )
    });
    assert!(room, "{told:?}");
    run.piece(&one, 7).await;
    run.piece(&one, 7).await;
    let core_to_plugin::Message::PieceRefused(refused) = run.told_of_an_output().await else {
        panic!("expected that the second has the wrong place");
    };
    assert_eq!(refused.position, 8);
}

#[tokio::test]
async fn what_waits_for_a_connection_is_not_applied_whatever_it_says() {
    let mut run = start_with_an_arm().await;
    let key = run.follow("one").await;
    for position in 0..WAITING {
        run.piece(&key, position).await;
    }
    run.takes_pieces(1).await;
    run.reached(&key, 1).await;
    assert_eq!(run.room().await, (key.clone(), 1));
    // It has read one, and would have the core send more than it may have.
    run.reached(&key, WAITING).await;
    assert_eq!(run.launcher.end().await.plugin, "voice");
}

#[tokio::test]
async fn what_waits_of_an_output_that_ended_is_not_sent() {
    let mut run = start_with_an_arm().await;
    let key = run.follow("one").await;
    for position in 0..WAITING {
        run.piece(&key, position).await;
    }
    run.takes_pieces(1).await;
    let end = End {
        outcome: Outcome::Failed.into(),
        position: Some(1),
        ..End::default()
    };
    run.report(&key, action_report::Report::Ended(end)).await;
    let ended = run.told_of_an_output().await;
    assert!(matches!(ended, core_to_plugin::Message::ActionEnd(_)));
    run.voice.say(register(Reach::InBox)).await;
    check(&mut run.launcher, true).await;
    let read = run
        .pieces_before(|told| matches!(told, core_to_plugin::Message::UnitRegistered(_)))
        .await;
    assert!(read <= 2, "{read} pieces came after the end");
}

#[tokio::test]
async fn an_end_that_an_output_cannot_have_ends_the_connection() {
    for (outcome, reason) in [
        (Outcome::Done, EndReason::SenderGone),
        (Outcome::Failed, EndReason::SenderGone),
        (Outcome::Cancelled, EndReason::Watchdog),
        (Outcome::Uncertain, EndReason::Watchdog),
    ] {
        let mut run = start_with_an_arm().await;
        let key = run.follow("one").await;
        let end = End {
            outcome: outcome.into(),
            reason: reason.into(),
            ..End::default()
        };
        run.report(&key, action_report::Report::Ended(end)).await;
        assert_eq!(run.launcher.end().await.plugin, "voice");
    }
}

#[tokio::test]
async fn the_end_of_an_output_for_another_action_ends_the_connection() {
    let with = |outcome: Outcome, reason: EndReason, position| End {
        outcome: outcome.into(),
        reason: reason.into(),
        position,
        ..End::default()
    };
    for end in [
        with(Outcome::Cancelled, EndReason::SenderGone, None),
        with(Outcome::Failed, EndReason::Watchdog, None),
        with(Outcome::Done, EndReason::Unspecified, Some(0)),
    ] {
        let mut run = start(&routed(0, Reach::InBox)).await;
        let key = run.sent("one").await;
        run.report(&key, action_report::Report::Ended(end)).await;
        assert_eq!(run.launcher.end().await.plugin, "voice");
    }
}

#[tokio::test]
async fn a_halt_stops_what_runs_and_names_what_no_plugin_confirmed() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    run.voice.say_on_halt(request).await;
    let epoch = run.voice.halted().await;
    assert!(run.stop(&key).await);
    let unconfirmed = UnconfirmedStop {
        repeat_key: key.clone(),
        reason: "out of reach".to_owned(),
    };
    let answer = halt_to_core::Message::HaltDone(HaltDone {
        epoch,
        unconfirmed: vec![unconfirmed.clone()],
        more_unconfirmed: false,
    });
    run.voice.say_on_halt(answer).await;

    // The input of the halt, the devices with their new epochs, and the word of it.
    for _ in 0..3 {
        run.brain.told().await;
    }
    let mut send = run.command("two");
    send.epoch = epoch;
    assert_eq!(run.refused(send).await, Refusal::Halted);
    run.report(&key, action_report::Report::Ended(done())).await;
    run.end_of(&key).await;

    let listed: Vec<Vec<UnconfirmedStop>> = run
        .events()
        .into_iter()
        .filter_map(|data| match data {
            Data::Halt(halt) => Some(halt.unconfirmed),
            _ => None,
        })
        .collect();
    // As the core starts, at the halt, with what was not confirmed, and once that has ended.
    assert_eq!(listed, [vec![], vec![], vec![unconfirmed], vec![]]);
}

#[tokio::test]
async fn a_core_that_starts_again_halted_names_what_nobody_has_answered_for() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    run.voice.say_on_halt(request).await;
    run.voice.halted().await;
    // The plugin hears of the halt before the readers of the events do.
    let halted = |data: &Data| matches!(data, Data::Halt(halt) if halt.halted);
    while !run.events().iter().any(halted) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let before = run.events().len();
    run.restart().await;
    let named = run
        .events()
        .into_iter()
        .skip(before)
        .find_map(|data| match data {
            Data::Halt(halt) => Some(halt.unconfirmed),
            _ => None,
        })
        .unwrap();
    let keys: Vec<_> = named.into_iter().map(|stop| stop.repeat_key).collect();
    assert_eq!(keys, [key]);
}

#[tokio::test]
async fn a_plugin_that_names_an_action_that_is_not_its_own_is_ended() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    run.voice.say_on_halt(request).await;
    let epoch = run.voice.halted().await;
    let answer = halt_to_core::Message::HaltDone(HaltDone {
        epoch,
        unconfirmed: vec![UnconfirmedStop {
            repeat_key: run.key("never"),
            reason: String::new(),
        }],
        more_unconfirmed: false,
    });
    run.voice.say_on_halt(answer).await;
    assert_eq!(run.launcher.end().await.plugin, "voice");
}

#[tokio::test]
async fn a_report_with_a_reason_that_only_the_core_gives_ends_the_connection() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    let end = End {
        outcome: Outcome::Uncertain.into(),
        reason: EndReason::MemoryLost.into(),
        ..End::default()
    };
    run.report(&key, action_report::Report::Ended(end)).await;
    assert_eq!(run.launcher.end().await.plugin, "voice");
}

#[tokio::test]
async fn a_say_is_done_when_the_text_is_kept_and_the_same_key_is_one_text() {
    let mut run = start(&with_host()).await;
    let say = run.say("hello", "hello");
    let key = say.repeat_key.clone();
    run.brain_says(plugin_to_core::Message::SendAction(say.clone()))
        .await;
    let core_to_plugin::Message::ActionAccepted(accepted) = run.brain.told().await else {
        panic!("expected it accepted");
    };
    assert_eq!(accepted.repeat_key, key);
    let end = run.end_of(&key).await;
    assert_eq!(end.outcome(), Outcome::Done);
    run.brain_says(plugin_to_core::Message::SendAction(say))
        .await;
    assert_eq!(run.state().await, action_state::State::Ended(end));
    assert_eq!(run.said(), [(key, "hello".to_owned())]);
}

#[tokio::test]
async fn a_core_that_dies_in_a_say_does_not_keep_the_text_twice() {
    // Before the text is kept, and after it is and before its end is written.
    for (at, kept) in [("intent.after 1", false), ("end.before 1", true)] {
        let mut run = start(&with_host()).await;
        let file = run.body.folder.path().join("stop/core/stop-at");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, at).unwrap();
        let say = run.say("hello", "hello");
        let key = say.repeat_key.clone();
        run.brain_says(plugin_to_core::Message::SendAction(say.clone()))
            .await;
        // The core has stopped itself by then.
        tokio::time::sleep(Duration::from_millis(500)).await;
        std::fs::remove_file(&file).unwrap();
        run.restart().await;
        assert_eq!(run.said().len(), usize::from(kept), "{at}");

        let again = SendAction {
            run_id: run.run_id.clone(),
            epoch: run.epoch,
            ..say
        };
        run.brain_says(plugin_to_core::Message::SendAction(again))
            .await;
        if kept {
            let core_to_plugin::Message::ActionState(state) = run.brain.told().await else {
                panic!("{at}: expected the state");
            };
            let Some(action_state::State::Ended(end)) = state.state else {
                panic!("{at}: expected an end");
            };
            assert_eq!(end.outcome(), Outcome::Done, "{at}");
        } else {
            let core_to_plugin::Message::ActionAccepted(accepted) = run.brain.told().await else {
                panic!("{at}: expected it accepted");
            };
            assert_eq!(accepted.sending, 2, "{at}");
            run.end_of(&key).await;
        }
        assert_eq!(run.said(), [(key, "hello".to_owned())], "{at}");
    }
}

#[tokio::test]
async fn what_a_brain_that_died_had_sent_and_has_not_started_is_released() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    // The core has a brain ended that says hello twice.
    run.brain_says(plugin_to_core::Message::Hello(hello(Role::Brain)))
        .await;
    assert_eq!(run.launcher.end().await.plugin, "brain");
    let release = run.voice.released().await;
    assert!(release.device_numbers.contains(&run.number));
    assert!(release.epoch > run.epoch);
    let done = HaltDone {
        epoch: release.epoch,
        unconfirmed: Vec::new(),
        more_unconfirmed: false,
    };
    run.voice
        .say_on_halt(halt_to_core::Message::HaltDone(done))
        .await;
    run.report(&key, action_report::Report::NotStarted(NotStarted {}))
        .await;
}

/// How soon a plugin is answered while the other one hangs, which takes at least 8 s to be seen.
const AT_ONCE: Duration = Duration::from_secs(1);

/// How soon a plugin that hangs is ended.
const HANGS: Duration = Duration::from_secs(10);

#[tokio::test]
async fn a_brain_that_hangs_holds_up_no_connection_whose_devices_go_neutral() {
    let mut run = start_with_an_arm().await;
    run.follow("one").await;
    // The brain reads nothing and answers no ping from here on.
    let hung = Instant::now();
    for number in 0..3 {
        let plugin_to_core::Message::RegisterUnit(mut other) = register(Reach::InBox) else {
            panic!("not a registration");
        };
        other.unit = "voice.other".to_owned();
        other.devices[0].name = "voice.other.command".to_owned();
        let asked = Instant::now();
        run.voice
            .say(plugin_to_core::Message::RegisterUnit(other))
            .await;
        check(&mut run.launcher, true).await;
        while !matches!(
            run.voice.told().await,
            core_to_plugin::Message::UnitRegistered(_)
        ) {}
        let took = asked.elapsed();
        assert!(took < AT_ONCE, "registration {number} took {took:?}");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let end = loop {
        tokio::select! {
            end = run.launcher.end() => break end,
            // It answers the pings.
            _ = run.voice.told_at_any_time() => {}
        }
    };
    assert_eq!(end.plugin, "brain");
    assert!(hung.elapsed() <= HANGS);
    let release = run.voice.released().await;
    assert!(release.device_numbers.contains(&run.number));
    assert!(release.epoch > run.epoch);
}

#[tokio::test]
async fn a_connection_that_hangs_holds_up_no_brain_and_its_devices_are_gone() {
    let mut run = start(&with_host()).await;
    // The connection reads nothing and answers no ping from here on.
    let hung = Instant::now();
    for number in 0..3 {
        let say = run.say(&format!("hello-{number}"), "hello");
        let key = say.repeat_key.clone();
        let asked = Instant::now();
        run.brain_says(plugin_to_core::Message::SendAction(say))
            .await;
        let accepted = run.brain.told().await;
        assert!(matches!(
            accepted,
            core_to_plugin::Message::ActionAccepted(_)
        ));
        run.end_of(&key).await;
        let took = asked.elapsed();
        assert!(took < AT_ONCE, "text {number} took {took:?}");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
    let mut left = None;
    let end = loop {
        tokio::select! {
            end = run.launcher.end() => break end,
            told = run.brain.told_at_any_time() => left = Some(told),
        }
    };
    assert_eq!(end.plugin, "voice");
    assert!(hung.elapsed() <= HANGS);
    let left = match left {
        Some(left) => left,
        None => run.brain.told().await,
    };
    let core_to_plugin::Message::DeviceList(list) = left else {
        panic!("expected the devices: {left:?}");
    };
    assert!(list.devices.iter().all(|device| device.unit == "host"));
    let command = run.command("late");
    assert_eq!(run.refused(command).await, Refusal::Gone);
}

/// What a brain starts with: the prefix of its keys, the number of its next record, and the inputs.
fn beginning(told: &[core_to_plugin::Message]) -> (String, u64, Vec<u64>) {
    let Some(core_to_plugin::Message::BrainStart(start)) = told.first() else {
        panic!("expected the start: {told:?}");
    };
    let inputs = told.iter().filter_map(|message| match message {
        core_to_plugin::Message::Input(input) => Some(input.number),
        _ => None,
    });
    (
        start.key_prefix.clone(),
        start.next_record,
        inputs.collect(),
    )
}

fn hello_from_the_host(key: &str) -> SayRequest {
    SayRequest {
        key: key.to_owned(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: "hello".to_owned(),
            ..Heard::default()
        }),
        ..SayRequest::default()
    }
}

#[tokio::test]
async fn a_forgotten_conversation_ends_its_command_and_a_new_brain_knows_nothing() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let said = hello_from_the_host("say-1");
    let first = run.host().await.say(said.clone()).await.unwrap();
    assert_eq!(first.into_inner().input, 1);
    let core_to_plugin::Message::Input(_) = run.brain.told().await else {
        panic!("expected the input");
    };
    run.settle(1, Vec::new(), Vec::new()).await;
    let core_to_plugin::Message::StateStored(_) = run.brain.told().await else {
        panic!("expected it stored");
    };
    let key = run.sent("one").await;
    run.report(&key, action_report::Report::Running(Running::default()))
        .await;
    run.state().await;

    let forgetting = run.forget("forget-1").await;
    let told = run.new_brain().await;
    let (prefix, next_record, inputs) = beginning(&told);
    assert_ne!(prefix, run.prefix);
    assert_eq!((next_record, inputs), (1, Vec::new()));
    assert!(told.iter().all(|message| !matches!(
        message,
        core_to_plugin::Message::StateRecord(_) | core_to_plugin::Message::StateSnapshot(_)
    )));
    // The new conversation goes on beside the deletion, and hears nothing of what ran before.
    let before = run.next_erase().await;
    assert_eq!(before, run.prefix);
    assert_eq!(run.idle_and_open().await.1, Vec::<String>::new());
    run.report(&key, action_report::Report::Ended(done())).await;
    assert!(!forgetting.is_finished());
    run.erased(&before).await;
    assert_eq!(forgetting.await.unwrap(), Vec::<String>::new());

    // The key of an input stands for it still, and the numbers go on.
    let again = run.host().await.say(said).await.unwrap();
    assert_eq!(again.into_inner().input, 1);
    let next = run.host().await.say(hello_from_the_host("say-2")).await;
    assert_eq!(next.unwrap().into_inner().input, 2);
    let core_to_plugin::Message::Input(input) = run.brain.told().await else {
        panic!("expected the input of the new conversation, and no end before it");
    };
    assert_eq!(input.number, 2);
    // The same call deletes nothing that came after it.
    assert_eq!(
        run.forget("forget-1").await.await.unwrap(),
        Vec::<String>::new()
    );
    let status = run.status().await;
    assert!(status.brains[0].brain == "brain" && status.plugins[0].running);
    let kinds: Vec<Data> = run
        .events()
        .into_iter()
        .filter(|data| {
            matches!(
                data,
                Data::Input(_) | Data::ActionSent(_) | Data::ActionEnded(_) | Data::Forgotten(_)
            )
        })
        .collect();
    assert!(
        matches!(kinds.as_slice(), [Data::Forgotten(of), Data::Input(input)]
            if of.brain == "brain" && input.input.as_ref().is_some_and(|input| input.number == 2)),
        "{kinds:?}"
    );
}

#[tokio::test]
async fn a_unit_that_is_away_is_named_and_deletes_its_part_when_it_is_back() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    run.report(&key, action_report::Report::Ended(done())).await;
    run.end_of(&key).await;
    // The core lets go of the key before the unit goes away: what it kept stays for days.
    run.settle(1, vec![key.clone()], Vec::new()).await;
    let core_to_plugin::Message::ForgetActions(forget) = run.voice.told().await else {
        panic!("expected to forget");
    };
    let forgotten = ActionsForgotten {
        unit: "voice".to_owned(),
        repeat_keys: forget.repeat_keys,
    };
    run.voice
        .say(plugin_to_core::Message::ActionsForgotten(forgotten))
        .await;
    let reach = |reachable| {
        plugin_to_core::Message::UnitReach(UnitReach {
            unit: "voice".to_owned(),
            reachable,
        })
    };
    run.voice.say(reach(false)).await;

    let started = Instant::now();
    let forgetting = run.forget("forget-1").await;
    run.new_brain().await;
    assert_eq!(forgetting.await.unwrap(), ["voice"]);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "nobody reaches it, so there is nothing to wait for"
    );

    // A core that starts again has not forgotten what is left.
    let prefix = run.prefix.clone();
    run.restart().await;
    assert_eq!(run.next_erase().await, prefix);
    run.voice.say(reach(false)).await;
    run.voice.say(reach(true)).await;
    assert_eq!(run.next_erase().await, prefix);
    let forgetting = run.forget("forget-1").await;
    assert_eq!(run.next_erase().await, prefix);
    run.erased(&prefix).await;
    assert_eq!(forgetting.await.unwrap(), Vec::<String>::new());
}

#[tokio::test]
async fn a_halt_names_a_command_of_a_forgotten_conversation_until_it_is_gone() {
    let mut run = start(&routed(0, Reach::InBox)).await;
    let key = run.sent("one").await;
    run.report(&key, action_report::Report::Running(Running::default()))
        .await;
    run.state().await;
    let forgetting = run.forget("forget-1").await;
    run.new_brain().await;
    let prefix = run.next_erase().await;
    run.voice
        .say_on_halt(halt_to_core::Message::RequestHalt(RequestHalt::default()))
        .await;
    let released = run.voice.released().await;
    let epoch = run.voice.halted().await;
    for (epoch, unconfirmed) in [
        (released.epoch, Vec::new()),
        (
            epoch,
            vec![UnconfirmedStop {
                repeat_key: key.clone(),
                reason: "it runs".to_owned(),
            }],
        ),
    ] {
        let done = HaltDone {
            epoch,
            unconfirmed,
            more_unconfirmed: false,
        };
        run.voice
            .say_on_halt(halt_to_core::Message::HaltDone(done))
            .await;
    }
    let named = |status: Status| -> Vec<String> {
        let unconfirmed = status.halt.unwrap().unconfirmed;
        unconfirmed
            .into_iter()
            .map(|stop| stop.repeat_key)
            .collect()
    };
    let started = Instant::now();
    while named(run.status().await) != [key.as_str()] {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "it is not named"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    run.erased(&prefix).await;
    assert_eq!(forgetting.await.unwrap(), Vec::<String>::new());
    assert_eq!(named(run.status().await), Vec::<String>::new());
}
