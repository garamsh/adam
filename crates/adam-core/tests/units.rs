// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! Units of a connection and the start of a brain, through the program `adam-core`.

#[path = "fake_body/body.rs"]
mod body;
#[path = "fake_body/voice.rs"]
mod voice_unit;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adam_contract::body::v1alpha1::{event::Data, plugin};
use adam_contract::core::v1alpha1::{KindVersion, StreamEvent, Trust};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{UnitChecked, core_to_launcher, launcher_to_core};
use adam_contract::plugin::v1alpha1::{
    DeviceOffer, HaltDone, Reach, RequestHalt, Role, StatePart, StateRefusal, StateWrite,
    StreamPiece, UnitReach, UnitRefusal, WithdrawUnit, core_to_plugin, halt_to_core, input,
    plugin_to_core, state_refused, state_stored, state_write,
};
use adam_core::host::{Events, Found};
use adam_core::journal::events::KeptEvents;
use body::{Body, Launcher, Plug, hello};
use rustix::fs::{CWD, RenameFlags, renameat_with};
use tokio::time::timeout;
use voice_unit::{
    allow, asked, caught_up, check, command_kind, register, registered, registered_as, routed,
    running,
};

#[tokio::test]
async fn a_unit_is_registered_once_the_launcher_allows_it_and_the_brain_is_told() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::ThisMachine)).await;
    voice.say(register(Reach::InBox)).await;
    // The wider of what the unit and the spec say.
    assert_eq!(check(&mut launcher, true).await, Reach::ThisMachine);
    let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
        panic!("expected a registration");
    };
    assert!(!launcher.is_free());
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
    launcher.freed().await;
    assert!(brain.devices().await.is_empty());
}

#[tokio::test]
async fn what_plugins_and_units_do_is_kept_as_events() {
    let (body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    brain.devices().await;
    drop(voice);
    assert_eq!(launcher.end().await.plugin, "voice");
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

#[tokio::test]
async fn a_unit_outside_a_box_is_refused_when_no_lock_comes_with_the_answer() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    let allowed = launcher_to_core::Message::UnitChecked(UnitChecked {
        allowed: true,
        reason: String::new(),
    });
    voice.say(register(Reach::ThisMachine)).await;
    asked(&mut launcher).await;
    launcher.answer_last(allowed.clone()).await;
    let core_to_plugin::Message::UnitRefused(refused) = voice.told().await else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.refusal(), UnitRefusal::Reach);

    // The control: one in a box needs none.
    voice.say(register(Reach::InBox)).await;
    asked(&mut launcher).await;
    launcher.answer_last(allowed).await;
    let core_to_plugin::Message::UnitRegistered(_) = voice.told().await else {
        panic!("expected a registration");
    };
}

#[tokio::test]
async fn a_unit_outside_a_box_is_refused_when_two_locks_come_with_the_answer() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    let allowed = launcher_to_core::Message::UnitChecked(UnitChecked {
        allowed: true,
        reason: String::new(),
    });
    asked_about(&mut launcher, &mut voice).await;
    let locks = [launcher.lock(), launcher.lock()];
    launcher.answer_with(launcher.last, allowed, &locks).await;
    drop(locks);
    let core_to_plugin::Message::UnitRefused(refused) = voice.told().await else {
        panic!("expected a refusal");
    };
    assert_eq!(refused.refusal(), UnitRefusal::Reach);
    launcher.freed().await;

    // The control: with one it is registered.
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    assert!(!launcher.is_free());
}

/// Sends a registration and takes the question about it, without the launcher's answer.
async fn asked_about(launcher: &mut Launcher, voice: &mut Plug) {
    voice.say(register(Reach::ThisMachine)).await;
    asked(launcher).await;
}

/// Says that the core has read what came before: what does not say where it acts is refused at once.
async fn read_so_far(voice: &mut Plug) {
    voice.say(register(Reach::Unspecified)).await;
    let core_to_plugin::Message::UnitRefused(_) = voice.told().await else {
        panic!("expected a refusal");
    };
}

fn withdraw(unit: &str) -> plugin_to_core::Message {
    plugin_to_core::Message::WithdrawUnit(WithdrawUnit {
        unit: unit.to_owned(),
        reason: String::new(),
    })
}

#[tokio::test]
async fn a_unit_the_launcher_allowed_and_the_core_refuses_keeps_no_lock() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    let plugin_to_core::Message::RegisterUnit(mut register) = register(Reach::ThisMachine) else {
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
    launcher.freed().await;
}

#[tokio::test]
async fn a_unit_whose_new_registration_is_not_on_the_disk_keeps_no_lock() {
    let (mut body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    assert!(!launcher.is_free());
    // In the place of the room set aside for stops, without which the journal writes no registration.
    let folder = body.folder.path().join("no-room");
    std::fs::create_dir(&folder).unwrap();
    let room = body.folder.path().join("core/reserve-stops");
    renameat_with(CWD, &folder, CWD, &room, RenameFlags::EXCHANGE).unwrap();

    asked_about(&mut launcher, &mut voice).await;
    let id = launcher.last;
    allow(&mut launcher, id, Reach::ThisMachine).await;
    assert_eq!(launcher.end().await.plugin, "voice");
    launcher.freed().await;
    let ended = body.core.as_mut().unwrap().try_wait().unwrap();
    assert!(ended.is_none(), "the core runs");
}

#[tokio::test]
async fn a_unit_withdrawn_while_it_is_asked_about_is_not_registered_and_keeps_no_lock() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    voice.say(withdraw("voice")).await;
    read_so_far(&mut voice).await;
    let id = launcher.last;
    allow(&mut launcher, id, Reach::ThisMachine).await;
    launcher.freed().await;
    // Not a registration.
    read_so_far(&mut voice).await;
}

#[tokio::test]
async fn a_unit_whose_connection_ends_while_it_is_asked_about_keeps_no_lock() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    let id = launcher.last;
    drop(voice);
    assert_eq!(launcher.end().await.plugin, "voice");
    allow(&mut launcher, id, Reach::ThisMachine).await;
    launcher.freed().await;
}

#[tokio::test]
async fn a_unit_outside_a_box_has_its_lock_with_no_launcher_and_until_the_core_is_gone() {
    let (mut body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    let still = launcher.running.clone();
    drop(launcher);
    let mut launcher = body.launcher().await;
    launcher.running = still;
    assert_eq!(asked(&mut launcher).await, Reach::ThisMachine);
    assert!(!launcher.is_free());

    // The lock of the new answer takes the place of the one before.
    let id = launcher.last;
    allow(&mut launcher, id, Reach::ThisMachine).await;
    read_so_far(&mut voice).await;
    assert!(!launcher.is_free());

    body.kill();
    launcher.freed().await;
}

#[tokio::test]
async fn a_unit_outside_a_box_is_taken_out_when_no_lock_comes_with_a_later_answer() {
    let (body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    let still = launcher.running.clone();
    drop(launcher);
    let mut launcher = body.launcher().await;
    launcher.running = still;
    asked(&mut launcher).await;
    let allowed = UnitChecked {
        allowed: true,
        reason: String::new(),
    };
    launcher
        .answer_last(launcher_to_core::Message::UnitChecked(allowed))
        .await;
    let core_to_plugin::Message::UnitTakenOut(_) = voice.told().await else {
        panic!("expected the unit taken out");
    };
    launcher.freed().await;
}

#[tokio::test]
async fn a_unit_registered_again_has_a_lock_when_it_was_taken_out_before_the_answer() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(200, Reach::InBox)).await;
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    let away = UnitReach {
        unit: "voice".to_owned(),
        reachable: false,
    };
    voice.say(plugin_to_core::Message::UnitReach(away)).await;
    asked_about(&mut launcher, &mut voice).await;
    let id = launcher.last;
    let core_to_plugin::Message::UnitTakenOut(_) = voice.told().await else {
        panic!("expected the unit taken out");
    };
    launcher.freed().await;

    allow(&mut launcher, id, Reach::ThisMachine).await;
    let core_to_plugin::Message::UnitRegistered(_) = voice.told().await else {
        panic!("expected a registration");
    };
    assert!(!launcher.is_free());
}

#[tokio::test]
async fn a_unit_that_another_connection_takes_over_has_a_lock_of_its_own() {
    let mut spec = routed(0, Reach::InBox);
    let mut left = spec.plugins[1].clone();
    left.name = "voice.left".to_owned();
    let mut route = spec.routes[0].clone();
    route.connection.clone_from(&left.name);
    spec.plugins.push(left);
    spec.routes.push(route);
    let mut body = Body::new(&spec);
    body.start();
    let mut launcher = body.launcher().await;
    let mut plugs = Vec::new();
    for _ in 0..3 {
        plugs.push(Plug::new(launcher.start().await));
    }
    plugs.sort_by(|a, b| a.name.cmp(&b.name));
    let [_brain, mut voice, mut left] = <[Plug; 3]>::try_from(plugs).ok().unwrap();
    voice.hello().await;
    left.hello().await;
    let plugin_to_core::Message::RegisterUnit(mut unit) = register(Reach::ThisMachine) else {
        panic!("not a registration");
    };
    unit.unit = "voice.left".to_owned();
    unit.devices[0].name = "voice.left.command".to_owned();
    let unit = plugin_to_core::Message::RegisterUnit(unit);

    voice.say(unit.clone()).await;
    check(&mut launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(_) = voice.told().await else {
        panic!("expected a registration");
    };
    left.say(unit).await;
    asked(&mut launcher).await;
    let id = launcher.last;
    voice.say(withdraw("voice.left")).await;
    launcher.freed().await;

    allow(&mut launcher, id, Reach::ThisMachine).await;
    let core_to_plugin::Message::UnitRegistered(_) = left.told().await else {
        panic!("expected a registration");
    };
    assert!(!launcher.is_free());
}

#[tokio::test]
async fn a_lock_is_given_up_while_a_process_that_is_being_started_has_a_copy() {
    let (_body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    let allowed = UnitChecked {
        allowed: true,
        reason: String::new(),
    };
    let copy = [launcher.lock()];
    launcher
        .answer_with(
            launcher.last,
            launcher_to_core::Message::UnitChecked(allowed),
            &copy,
        )
        .await;
    let core_to_plugin::Message::UnitRegistered(_) = voice.told().await else {
        panic!("expected a registration");
    };
    assert!(!launcher.is_free());
    voice.say(withdraw("voice")).await;
    launcher.freed().await;
    drop(copy);
}

#[tokio::test]
async fn no_program_that_the_core_would_start_gets_the_lock() {
    let (body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered_as(Reach::ThisMachine, &mut launcher, &mut voice).await;
    let process = format!("/proc/{}", body.core.as_ref().unwrap().id());
    let mut found = 0;
    for entry in std::fs::read_dir(format!("{process}/fd")).unwrap() {
        let entry = entry.unwrap();
        if !std::fs::read_link(entry.path()).is_ok_and(|to| to.ends_with("outside")) {
            continue;
        }
        let number = entry.file_name().into_string().unwrap();
        let about = std::fs::read_to_string(format!("{process}/fdinfo/{number}")).unwrap();
        let flags = about.lines().find_map(|line| line.strip_prefix("flags:"));
        let flags = i32::from_str_radix(flags.unwrap().trim(), 8).unwrap();
        assert_ne!(flags & 0o2_000_000, 0, "an exec does not close it: {about}");
        found += 1;
    }
    assert_eq!(found, 1);
}

#[tokio::test]
async fn a_unit_out_of_reach_while_it_is_asked_about_is_registered_out_of_reach() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    voice.say(register(Reach::InBox)).await;
    asked(&mut launcher).await;
    let away = UnitReach {
        unit: "voice".to_owned(),
        reachable: false,
    };
    voice.say(plugin_to_core::Message::UnitReach(away)).await;
    read_so_far(&mut voice).await;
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
    let core_to_plugin::Message::UnitTakenOut(_) = voice.told().await else {
        panic!("expected the unit taken out");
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

#[tokio::test]
async fn a_brain_that_starts_gets_the_last_of_a_state_stream_with_the_trust_of_the_spec() {
    let mut spec = routed(0, Reach::InBox);
    let Some(plugin::Role::Connection(connection)) = &mut spec.plugins[1].role else {
        panic!("not a connection");
    };
    connection.trusted_streams = vec!["voice.tools/tools".to_owned()];
    let mut body = Body::new(&spec);
    body.start();
    let mut launcher = body.launcher().await;
    let [brain, voice] = launcher.start_both().await;
    let (mut brain, mut voice) = (Plug::new(brain), Plug::new(voice));
    voice.hello().await;
    let tools = Package::common()
        .unwrap()
        .into_iter()
        .map(|package| package.version)
        .find(|version| version.name.contains("/tools/"))
        .unwrap();
    let plugin_to_core::Message::RegisterUnit(mut unit) = register(Reach::InBox) else {
        panic!("not a registration");
    };
    unit.devices[0] = DeviceOffer {
        name: "voice.tools".to_owned(),
        kind: Some(tools.clone()),
        ..DeviceOffer::default()
    };
    voice
        .say(plugin_to_core::Message::RegisterUnit(unit.clone()))
        .await;
    check(&mut launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(registered) = voice.told().await else {
        panic!("expected a registration");
    };
    let number = registered.device_numbers[0];
    for sequence in [1, 2] {
        let event = StreamEvent {
            device_number: number,
            stream: "tools".to_owned(),
            sequence,
            ..StreamEvent::default()
        };
        let piece = StreamPiece { event: Some(event) };
        voice.say(plugin_to_core::Message::StreamPiece(piece)).await;
    }
    // Once the core asks about the unit again, it has read what came before.
    voice.told().await;
    voice.say(plugin_to_core::Message::RegisterUnit(unit)).await;
    let (core_to_launcher::Request::CheckUnit(_), _) = launcher.next().await else {
        panic!("expected the question about the unit");
    };
    let mut said = hello(Role::Brain);
    said.kinds = vec![tools];
    brain.say(plugin_to_core::Message::Hello(said)).await;
    let mut events = Vec::new();
    loop {
        match brain.told().await {
            core_to_plugin::Message::CaughtUp(_) => break,
            core_to_plugin::Message::StreamEvent(event) => events.push(event),
            _ => {}
        }
    }
    let [event] = events.as_slice() else {
        panic!("expected one event: {events:?}");
    };
    assert_eq!((event.sequence, event.trust()), (2, Trust::Trusted));
}

/// The core has a brain ended that says hello twice. Returns the brain that was started in its
/// place and what that one was told up to `CaughtUp`.
async fn started_anew(
    launcher: &mut Launcher,
    mut brain: Plug,
) -> (Plug, Vec<core_to_plugin::Message>) {
    brain
        .say(plugin_to_core::Message::Hello(hello(Role::Brain)))
        .await;
    let end = launcher.end().await;
    assert_eq!(end.plugin, "brain");
    launcher.ended(&end.plugin, &end.instance).await;
    let mut new = Plug::new(launcher.start().await);
    let told = caught_up(&mut new).await;
    (new, told)
}

#[tokio::test]
async fn a_brain_that_starts_is_told_of_the_halt_and_gets_the_inputs_that_no_write_held() {
    let (_body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    let request = halt_to_core::Message::RequestHalt(RequestHalt {
        reason: "stop".to_owned(),
    });
    voice.say_on_halt(request).await;
    // A halt that is not answered ends the plugin.
    let done = HaltDone {
        epoch: voice.halted().await,
        unconfirmed: Vec::new(),
        more_unconfirmed: false,
    };
    voice
        .say_on_halt(halt_to_core::Message::HaltDone(done))
        .await;
    let core_to_plugin::Message::Input(input) = brain.told().await else {
        panic!("expected the input");
    };

    let (mut brain, told) = started_anew(&mut launcher, brain).await;
    let [
        core_to_plugin::Message::BrainStart(_),
        core_to_plugin::Message::BodyState(state),
        core_to_plugin::Message::DeviceList(_),
        core_to_plugin::Message::Input(again),
    ] = told.as_slice()
    else {
        panic!("not in the order of the contract: {told:?}");
    };
    assert!(state.halted);
    assert_eq!(again, &input);

    let write = StateWrite {
        what: Some(state_write::What::Record(1)),
        part: Some(StatePart {
            data: "record".into(),
            last: true,
        }),
        held_inputs: vec![input.number],
        ..StateWrite::default()
    };
    brain.say(plugin_to_core::Message::StateWrite(write)).await;
    let core_to_plugin::Message::StateStored(_) = brain.told().await else {
        panic!("expected it stored");
    };
    let (mut brain, told) = started_anew(&mut launcher, brain).await;
    let [
        core_to_plugin::Message::BrainStart(_),
        core_to_plugin::Message::StateRecord(_),
        core_to_plugin::Message::BodyState(_),
        core_to_plugin::Message::DeviceList(_),
    ] = told.as_slice()
    else {
        panic!("the input was held: {told:?}");
    };

    brain
        .write(state_write::What::SnapshotUpTo(1), b"snapshot", true)
        .await;
    let core_to_plugin::Message::StateStored(_) = brain.told().await else {
        panic!("expected it stored");
    };
    let (_brain, told) = started_anew(&mut launcher, brain).await;
    let [
        core_to_plugin::Message::BrainStart(start),
        core_to_plugin::Message::StateSnapshot(snapshot),
        core_to_plugin::Message::BodyState(_),
        core_to_plugin::Message::DeviceList(_),
    ] = told.as_slice()
    else {
        panic!("expected the snapshot in the place of the record: {told:?}");
    };
    assert_eq!((start.next_record, snapshot.last_record), (2, 1));
    assert_eq!(snapshot.part.as_ref().unwrap().data.as_ref(), b"snapshot");
}

#[tokio::test]
async fn a_unit_still_asked_about_is_asked_about_on_a_new_connection_to_the_launcher() {
    let (body, mut launcher, _brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    asked_about(&mut launcher, &mut voice).await;
    let still = launcher.running.clone();
    drop(launcher);
    let mut launcher = body.launcher().await;
    launcher.running = still;
    check(&mut launcher, true).await;
    let core_to_plugin::Message::UnitRegistered(_) = voice.told().await else {
        panic!("expected a registration");
    };
}

#[tokio::test]
async fn nothing_is_started_before_the_launcher_has_answered_for_every_unit_again() {
    let (body, mut launcher, mut brain, mut voice) = running(&routed(0, Reach::InBox)).await;
    registered(&mut launcher, &mut voice).await;
    brain.devices().await;
    let mut still = launcher.running.clone();
    drop(launcher);
    let mut launcher = body.launcher().await;
    // The brain is gone by now.
    still.retain(|running| running.plugin != "brain");
    launcher.running = still;
    let (core_to_launcher::Request::CheckUnit(_), _) = launcher.next().await else {
        panic!("expected the question about the unit");
    };
    let asked = launcher.last;
    let early = timeout(Duration::from_secs(2), launcher.next()).await;
    assert!(early.is_err(), "asked before the answer");
    let allowed = UnitChecked {
        allowed: true,
        reason: String::new(),
    };
    launcher
        .answer(asked, launcher_to_core::Message::UnitChecked(allowed))
        .await;
    assert_eq!(launcher.start().await.request.plugin, "brain");
}

#[tokio::test]
async fn a_running_brain_gets_the_output_of_a_command_as_untrusted_whatever_the_spec_names() {
    let mut spec = routed(0, Reach::InBox);
    let Some(plugin::Role::Connection(connection)) = &mut spec.plugins[1].role else {
        panic!("not a connection");
    };
    connection.trusted_streams = vec!["voice.command/output".to_owned()];
    let (_body, mut launcher, mut brain, mut voice) = running(&spec).await;
    let before = wall_ns();
    let number = registered(&mut launcher, &mut voice).await;
    let event = StreamEvent {
        device_number: number,
        stream: "output".to_owned(),
        sequence: 1,
        ..StreamEvent::default()
    };
    let piece = StreamPiece { event: Some(event) };
    voice.say(plugin_to_core::Message::StreamPiece(piece)).await;
    let event = loop {
        if let core_to_plugin::Message::StreamEvent(event) = brain.told().await {
            break event;
        }
    };
    assert_eq!((event.sequence, event.trust()), (1, Trust::Untrusted));
    // The body's clock began at the time of day, so a plugin can read it as one.
    let apart = event.arrived_ns.abs_diff(before);
    assert!(apart < 60_000_000_000, "{apart} ns from the time of day");
}

fn wall_ns() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    i64::try_from(since.as_nanos()).unwrap()
}
