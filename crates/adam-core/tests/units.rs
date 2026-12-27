// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! Units of a connection and the start of a brain, through the program `adam-core`.

#[path = "fake_body/body.rs"]
mod body;

use std::time::Duration;

use adam_contract::body::v1alpha1::{Route, Spec, event::Data, plugin};
use adam_contract::command::v1alpha1::Values;
use adam_contract::core::v1alpha1::{Device, DeviceLimits, KindVersion};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{UnitChecked, core_to_launcher, launcher_to_core};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, Hello, Reach, RegisterUnit, RequestHalt, Role, StatePart, StateRefusal,
    StateWrite, UnitReach, UnitRefusal, WithdrawUnit, core_to_plugin, halt_to_core, input,
    plugin_to_core, state_refused, state_stored, state_write,
};
use adam_core::host::{Events, Found};
use adam_core::journal::events::KeptEvents;
use body::{Body, Launcher, Plug, WITHIN, hello, spec};
use bytes::Bytes;
use prost::Message;
use tokio::time::timeout;

fn command_kind() -> KindVersion {
    Package::common()
        .unwrap()
        .into_iter()
        .map(|package| package.version)
        .find(|version| version.name.contains("/command/"))
        .unwrap()
}

/// [`spec`] with the voice routed to the brain.
fn routed(away_limit_ms: u64, reach: Reach) -> Spec {
    let mut spec = spec();
    spec.routes = vec![Route {
        connection: "voice".to_owned(),
        brain: "brain".to_owned(),
        ..Route::default()
    }];
    let Some(plugin::Role::Connection(voice)) = &mut spec.plugins[1].role else {
        panic!("not a connection");
    };
    voice.away_limit_ms = away_limit_ms;
    voice.reach = reach.into();
    spec
}

fn register(reach: Reach) -> plugin_to_core::Message {
    let offer = DeviceOffer {
        name: "voice.command".to_owned(),
        kind: Some(command_kind()),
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
    plugin_to_core::Message::RegisterUnit(RegisterUnit {
        unit: "voice".to_owned(),
        identity: None,
        devices: vec![offer],
        reach: reach.into(),
    })
}

/// The brain says hello, and all that it is told up to `CaughtUp` comes back.
async fn caught_up(brain: &mut Plug) -> Vec<core_to_plugin::Message> {
    let mut said: Hello = hello(Role::Brain);
    said.kinds = vec![command_kind()];
    brain.say(plugin_to_core::Message::Hello(said)).await;
    let Some(core_to_plugin::Message::Welcome(_)) = brain.hear().await else {
        panic!("expected a welcome");
    };
    let mut told = Vec::new();
    loop {
        match brain.told().await {
            core_to_plugin::Message::CaughtUp(_) => return told,
            message => told.push(message),
        }
    }
}

impl Plug {
    /// The next message that is not a ping. Pings are answered.
    async fn told(&mut self) -> core_to_plugin::Message {
        timeout(WITHIN, self.told_at_any_time()).await.unwrap()
    }

    async fn told_at_any_time(&mut self) -> core_to_plugin::Message {
        loop {
            match self.hear().await.expect("the socket closed") {
                core_to_plugin::Message::Ping(ping) => {
                    let pong = adam_contract::plugin::v1alpha1::Pong {
                        number: ping.number,
                    };
                    self.say(plugin_to_core::Message::Pong(pong)).await;
                }
                message => return message,
            }
        }
    }

    async fn devices(&mut self) -> Vec<Device> {
        let core_to_plugin::Message::DeviceList(list) = self.told().await else {
            panic!("expected the devices");
        };
        list.devices
    }

    async fn write(&mut self, what: state_write::What, data: &[u8], last: bool) {
        let write = StateWrite {
            what: Some(what),
            part: Some(StatePart {
                data: Bytes::copy_from_slice(data),
                last,
            }),
            ..StateWrite::default()
        };
        self.say(plugin_to_core::Message::StateWrite(write)).await;
    }
}

/// Takes the question about the unit and answers it. Returns the reach that was asked about.
async fn check(launcher: &mut Launcher, allowed: bool) -> Reach {
    let (core_to_launcher::Request::CheckUnit(asked), _) = launcher.next().await else {
        panic!("expected a question about a unit");
    };
    assert_eq!(asked.unit, "voice");
    let checked = UnitChecked {
        allowed,
        reason: if allowed {
            String::new()
        } else {
            "no".to_owned()
        },
    };
    launcher
        .answer_last(launcher_to_core::Message::UnitChecked(checked))
        .await;
    asked.reach()
}

async fn gone(launcher: &mut Launcher) {
    let (core_to_launcher::Request::UnitGone(gone), _) = launcher.next().await else {
        panic!("expected the unit gone");
    };
    assert_eq!(gone.unit, "voice");
}

/// The core running with both plugins welcomed; the brain has caught up.
async fn running(spec: &Spec) -> (Body, Launcher, Plug, Plug) {
    let mut body = Body::new(spec);
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    caught_up(&mut brain).await;
    voice.hello().await;
    (body, launcher, brain, voice)
}

/// Registers the unit and returns the number of its device.
async fn registered(launcher: &mut Launcher, voice: &mut Plug) -> u64 {
    voice.say(register(Reach::InBox)).await;
    check(launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
        panic!("expected a registration");
    };
    let core_to_plugin::Message::AskOpen(ask) = voice.told().await else {
        panic!("expected the question about open actions");
    };
    assert!(ask.sendings.is_empty());
    registered.device_numbers[0]
}

#[tokio::test]
async fn a_unit_is_registered_once_the_launcher_allows_it_and_the_brain_is_told() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::ThisMachine)).await;
    voice.say(register(Reach::InBox)).await;
    // The wider of what the unit and the spec say.
    assert_eq!(check(&mut launcher, true).await, Reach::ThisMachine);
    let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
        panic!("expected a registration");
    };
    let devices = brain.devices().await;
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].number, registered.device_numbers[0]);
    assert!(devices[0].reachable);

    let away = UnitReach {
        unit: "voice".to_owned(),
        reachable: false,
    };
    voice.say(plugin_to_core::Message::UnitReach(away)).await;
    assert!(!brain.devices().await[0].reachable);

    // The connection's process is gone, and its unit with it.
    drop(voice);
    assert_eq!(launcher.end().await.plugin, "voice");
    gone(&mut launcher).await;
    assert!(brain.devices().await.is_empty());
}

#[tokio::test]
async fn what_plugins_and_units_do_is_kept_as_events() {
    let (body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    brain.devices().await;
    drop(voice);
    assert_eq!(launcher.end().await.plugin, "voice");
    gone(&mut launcher).await;
    brain.devices().await;

    let events = KeptEvents::of(&body.folder.path().join("core"));
    let Found::Kept(events) = events.after(0, 100).unwrap() else {
        panic!("expired");
    };
    let of_voice: Vec<(&str, bool)> = events
        .iter()
        .filter(|event| event.source == "voice")
        .map(|event| match &event.data {
            Some(Data::Plugin(plugin)) => ("plugin", plugin.running),
            Some(Data::Unit(unit)) => ("unit", unit.registered),
            other => panic!("not of the connection: {other:?}"),
        })
        .collect();
    let expected = [
        ("plugin", true),
        ("unit", true),
        ("unit", false),
        ("plugin", false),
    ];
    assert_eq!(of_voice, expected);
}

#[tokio::test]
async fn a_unit_the_launcher_refuses_is_refused() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    voice.say(register(Reach::InBox)).await;
    check(&mut launcher, false).await;
    let core_to_plugin::Message::UnitRefused(refused) = voice.told().await else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.refusal(), UnitRefusal::Reach);
    assert_eq!(refused.reason, "no");
}

/// Sends a registration and takes the question about it, without the launcher's answer.
async fn asked_about(launcher: &mut Launcher, voice: &mut Plug) {
    voice.say(register(Reach::InBox)).await;
    let (core_to_launcher::Request::CheckUnit(_), _) = launcher.next().await else {
        panic!("expected the question about the unit");
    };
}

#[tokio::test]
async fn a_unit_the_launcher_allowed_and_the_core_refuses_is_gone() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    let plugin_to_core::Message::RegisterUnit(mut register) = register(Reach::InBox) else {
        panic!("not a registration");
    };
    register.devices[0].kind = Some(KindVersion {
        digest: vec![0; 32].into(),
        ..command_kind()
    });
    voice
        .say(plugin_to_core::Message::RegisterUnit(register))
        .await;
    check(&mut launcher, true).await;
    let core_to_plugin::Message::UnitRefused(refused) = voice.told().await else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.refusal(), UnitRefusal::Kind);
    gone(&mut launcher).await;
}

#[tokio::test]
async fn a_unit_withdrawn_while_it_is_asked_about_is_gone() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    let withdrawn = WithdrawUnit {
        unit: "voice".to_owned(),
        reason: String::new(),
    };
    voice
        .say(plugin_to_core::Message::WithdrawUnit(withdrawn))
        .await;
    gone(&mut launcher).await;
}

#[tokio::test]
async fn a_unit_whose_connection_ends_while_it_is_asked_about_is_gone() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    drop(voice);
    assert_eq!(launcher.end().await.plugin, "voice");
    gone(&mut launcher).await;
}

#[tokio::test]
async fn a_unit_out_of_reach_while_it_is_asked_about_is_registered_out_of_reach() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    voice.say(register(Reach::InBox)).await;
    let (core_to_launcher::Request::CheckUnit(_), _) = launcher.next().await else {
        panic!("expected the question about the unit");
    };
    let away = UnitReach {
        unit: "voice".to_owned(),
        reachable: false,
    };
    voice.say(plugin_to_core::Message::UnitReach(away)).await;
    // Refused at once, so its answer says that the core has read what came before.
    voice.say(register(Reach::Unspecified)).await;
    let core_to_plugin::Message::UnitRefused(_) = voice.told().await else {
        panic!("expected a refusal");
    };
    let allowed = UnitChecked {
        allowed: true,
        reason: String::new(),
    };
    launcher
        .answer_last(launcher_to_core::Message::UnitChecked(allowed))
        .await;
    assert!(!brain.devices().await[0].reachable);
}

#[tokio::test]
async fn every_unit_is_asked_about_again_on_a_new_connection_to_the_launcher() {
    let (body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    brain.devices().await;
    let still = launcher.running.clone();
    drop(launcher);
    let mut launcher = body.launcher().await;
    launcher.running = still;
    check(&mut launcher, false).await;
    let core_to_plugin::Message::UnitRefused(_) = voice.told().await else {
        panic!("expected a refusal");
    };
    assert!(brain.devices().await.is_empty());
}

#[tokio::test]
async fn a_unit_that_stays_away_too_long_is_taken_out() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(200, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    brain.devices().await;
    let away = UnitReach {
        unit: "voice".to_owned(),
        reachable: false,
    };
    voice.say(plugin_to_core::Message::UnitReach(away)).await;
    let core_to_plugin::Message::UnitTakenOut(taken) = voice.told().await else {
        panic!("expected the unit taken out");
    };
    assert_eq!(taken.unit, "voice");
    gone(&mut launcher).await;
    assert!(!brain.devices().await[0].reachable);
    assert!(brain.devices().await.is_empty());
}

#[tokio::test]
async fn a_brain_started_anew_gets_what_it_wrote() {
    let (mut body, mut launcher, mut brain, voice) = running(&routed(0, Reach::InBox)).await;
    let one = state_write::What::Record(1);
    brain.write(one, b"first ", false).await;
    brain.write(one, b"record", true).await;
    let core_to_plugin::Message::StateStored(stored) = brain.told().await else {
        panic!("expected it stored");
    };
    assert_eq!(stored.what, Some(state_stored::What::Record(1)));
    brain
        .write(state_write::What::Record(7), b"skipped", true)
        .await;
    let core_to_plugin::Message::StateRefused(refused) = brain.told().await else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.what, Some(state_refused::What::Record(7)));
    assert_eq!(refused.refusal(), StateRefusal::Number);

    body.kill();
    body.start();
    let mut new = body.launcher().await;
    new.running = launcher.running.clone();
    for _ in 0..2 {
        new.end().await;
    }
    drop(voice);
    let [again, _voice] = new.start_both().await;
    let told = caught_up(&mut Plug::new(again)).await;
    let [
        core_to_plugin::Message::BrainStart(start),
        core_to_plugin::Message::StateRecord(record),
        core_to_plugin::Message::BodyState(state),
        core_to_plugin::Message::DeviceList(_),
    ] = told.as_slice()
    else {
        panic!("not in the order of the contract: {told:?}");
    };
    assert_eq!(start.next_record, 2);
    assert_eq!(record.number, 1);
    assert_eq!(record.part.as_ref().unwrap().data.as_ref(), b"first record");
    assert!(!state.halted);
    launcher.running.clear();
}

#[tokio::test]
async fn a_brain_that_mixes_two_writes_is_ended() {
    let (_body, mut launcher, mut brain, _voice) = running(&routed(0, Reach::InBox)).await;
    brain.write(state_write::What::Record(1), b"a", false).await;
    brain
        .write(state_write::What::SnapshotUpTo(1), b"b", true)
        .await;
    let end = timeout(Duration::from_secs(5), launcher.end()).await;
    assert_eq!(end.unwrap().plugin, "brain");
}

#[tokio::test]
async fn a_running_brain_has_the_input_of_a_halt_before_the_word_of_it() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    let epoch = brain.devices().await[0].epoch;
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    voice.say_on_halt(request).await;
    let core_to_plugin::Message::Input(told) = brain.told().await else {
        panic!("expected the input");
    };
    assert!(matches!(told.what, Some(input::What::Halted(_))));
    assert!(brain.devices().await[0].epoch > epoch);
    let core_to_plugin::Message::BodyState(state) = brain.told().await else {
        panic!("expected the body's state");
    };
    assert!(state.halted);
}
