//! Registration, numbers, routes and the core's check of an action.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::command::v1alpha1::Values;
use adam_contract::core::v1alpha1::{ActionContent, DeviceLimits, Identity, KindVersion};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{DeviceOffer, Reach, Refusal, RegisterUnit, UnitRefusal};
use adam_core::devices::{Connection, Registry};
use bytes::Bytes;
use prost::Message;

const BRAIN: &str = "llm";

fn command() -> KindVersion {
    Package::common()
        .unwrap()
        .into_iter()
        .map(|package| package.version)
        .find(|version| version.name.contains("/command/"))
        .unwrap()
}

fn registry() -> Registry {
    let desk = Connection {
        brain: BRAIN.to_owned(),
        away_limit_ms: 1000,
        reach: None,
    };
    let other = Connection {
        brain: "other".to_owned(),
        ..desk.clone()
    };
    let connections = BTreeMap::from([("desk".to_owned(), desk), ("pad".to_owned(), other)]);
    Registry::new(connections, Package::common().unwrap())
}

fn offer(unit: &str) -> DeviceOffer {
    DeviceOffer {
        name: format!("{unit}.command"),
        kind: Some(command()),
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
    }
}

fn unit(name: &str, devices: Vec<DeviceOffer>) -> RegisterUnit {
    RegisterUnit {
        unit: name.to_owned(),
        identity: None,
        devices,
        reach: Reach::InBox.into(),
    }
}

/// Registers `name`, answers what the core asked, and returns the device's number.
fn ready(registry: &mut Registry, connection: &str, name: &str) -> u64 {
    let registered = registry
        .register(connection, unit(name, vec![offer(name)]))
        .unwrap();
    assert!(registry.answered(connection, name, registered.registration));
    registered.numbers[0]
}

fn content(device: &str, action_type: &str) -> Vec<u8> {
    ActionContent {
        device: device.to_owned(),
        r#type: action_type.to_owned(),
        ..ActionContent::default()
    }
    .encode_to_vec()
}

fn refusal(registry: &Registry, device: &str, number: u64, epoch: u64, open: u32) -> Refusal {
    registry
        .admit(BRAIN, &content(device, "start"), number, epoch, |_| open)
        .unwrap_err()
        .refusal
}

#[test]
fn an_action_to_the_number_of_a_device_that_was_taken_out_and_put_back_is_gone() {
    let mut registry = registry();
    let old = ready(&mut registry, "desk", "desk");
    assert!(
        registry
            .admit(BRAIN, &content("desk.command", "start"), old, 1, |_| 0)
            .is_ok()
    );
    assert!(registry.withdraw("desk", "desk"));
    let new = ready(&mut registry, "desk", "desk");
    assert_ne!(old, new);
    assert_eq!(refusal(&registry, "desk.command", old, 1, 0), Refusal::Gone);
}

#[test]
fn the_check_refuses_each_thing_that_is_wrong() {
    let mut registry = registry();
    let desk = ready(&mut registry, "desk", "desk");
    let pad = ready(&mut registry, "pad", "pad");
    let ok = content("desk.command", "start");
    assert!(registry.admit(BRAIN, &ok, desk, 1, |_| 0).is_ok());

    assert_eq!(refusal(&registry, "pad.command", desk, 1, 0), Refusal::Gone);
    assert_eq!(
        refusal(&registry, "pad.command", pad, 1, 0),
        Refusal::NotHeld
    );
    assert_eq!(
        refusal(&registry, "desk.command", desk, 0, 0),
        Refusal::OldEpoch
    );
    assert_eq!(
        refusal(&registry, "desk.command", desk, 1, 1),
        Refusal::TooManyOpen
    );
    let unknown = registry.admit(BRAIN, &content("desk.command", "fly"), desk, 1, |_| 0);
    assert_eq!(unknown.unwrap_err().refusal, Refusal::NoSuchType);
}

#[test]
fn a_halt_voids_what_was_decided_before_it() {
    let mut registry = registry();
    let desk = ready(&mut registry, "desk", "desk");
    registry.raise_epochs();
    assert_eq!(
        refusal(&registry, "desk.command", desk, 1, 0),
        Refusal::OldEpoch
    );
    let epoch = registry.devices_of(BRAIN, &[command()])[0].epoch;
    assert_eq!(epoch, 2);
}

#[test]
fn a_unit_takes_no_action_while_it_is_asked_or_away_and_is_taken_out_when_it_stays_away() {
    let mut registry = registry();
    let registered = registry
        .register("desk", unit("desk", vec![offer("desk")]))
        .unwrap();
    let number = registered.numbers[0];
    assert_eq!(
        refusal(&registry, "desk.command", number, 1, 0),
        Refusal::Away
    );
    assert!(!registry.devices_of(BRAIN, &[command()])[0].reachable);
    assert!(registry.answered("desk", "desk", registered.registration));
    assert!(registry.devices_of(BRAIN, &[command()])[0].reachable);

    assert!(registry.reach("desk", "desk", false, 0));
    assert_eq!(
        refusal(&registry, "desk.command", number, 1, 0),
        Refusal::Away
    );
    // A second word that it is away does not start the time again.
    registry.reach("desk", "desk", false, 900_000_000);
    assert_eq!(
        registry.take_out_overdue(1_000_000_000),
        Vec::<String>::new()
    );
    assert_eq!(registry.take_out_overdue(1_000_000_001), ["desk"]);
    assert_eq!(registry.devices_of(BRAIN, &[command()]), Vec::new());
}

#[test]
fn a_connection_that_ends_takes_its_numbers_with_it_and_no_others() {
    let mut registry = registry();
    ready(&mut registry, "desk", "desk.one");
    let pad = ready(&mut registry, "pad", "pad");
    assert!(!registry.withdraw("pad", "desk.one"));
    assert!(!registry.reach("pad", "desk.one", false, 0));
    assert_eq!(registry.lost("desk"), ["desk.one"]);
    assert_eq!(registry.devices_of("other", &[command()])[0].number, pad);
}

#[test]
fn a_brain_is_given_the_devices_of_its_routes_whose_kind_it_can_use() {
    let mut registry = registry();
    ready(&mut registry, "desk", "desk");
    ready(&mut registry, "pad", "pad");
    let names: Vec<String> = registry
        .devices_of(BRAIN, &[command()])
        .into_iter()
        .map(|device| device.name)
        .collect();
    assert_eq!(names, ["desk.command"]);
    assert_eq!(registry.devices_of(BRAIN, &[]), Vec::new());
}

#[test]
fn a_brain_made_for_another_minor_of_a_kind_is_given_the_device_with_its_own_version() {
    let mut registry = registry();
    ready(&mut registry, "desk", "desk");
    let of_the_brain = |name: &str| KindVersion {
        name: name.to_owned(),
        minor: command().minor + 1,
        digest: vec![0; 32].into(),
    };
    let devices = registry.devices_of(BRAIN, &[of_the_brain(&command().name)]);
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].kind, Some(command()));
    let another_major = of_the_brain("adam.garam.sh/command/v1alpha2");
    assert_eq!(registry.devices_of(BRAIN, &[another_major]), Vec::new());
}

#[test]
fn a_registration_is_refused_for_what_is_wrong_with_it() {
    let good = || offer("desk");
    let cases = [
        ("pad", vec![offer("pad")], UnitRefusal::Name),
        ("desk", vec![offer("pad")], UnitRefusal::Name),
        ("desk", vec![good(), good()], UnitRefusal::Name),
        (
            "desk",
            vec![DeviceOffer {
                seen_on: "desk.monitor".to_owned(),
                ..good()
            }],
            UnitRefusal::Name,
        ),
        (
            "desk",
            vec![DeviceOffer {
                kind: Some(KindVersion {
                    digest: vec![0; 32].into(),
                    ..command()
                }),
                ..good()
            }],
            UnitRefusal::Kind,
        ),
        (
            "desk",
            vec![DeviceOffer {
                kind: Some(KindVersion {
                    minor: command().minor + 1,
                    ..command()
                }),
                ..good()
            }],
            UnitRefusal::Kind,
        ),
        (
            "desk",
            vec![DeviceOffer {
                // A field that the values of the kind do not have.
                values: vec![0x98, 0x06, 0x01].into(),
                ..good()
            }],
            UnitRefusal::Values,
        ),
    ];
    for (name, devices, expected) in cases {
        let mut registry = registry();
        assert!(
            registry
                .register("desk", unit("desk", vec![good()]))
                .is_ok()
        );
        let refused = registry.register("desk", unit(name, devices)).unwrap_err();
        assert_eq!(refused.refusal, expected, "{}", refused.reason);
    }
}

/// The kind whose `follow` takes pieces.
const ARM: &[u8] = include_bytes!("../../../pkg/sdk/receive/testdata/arm.binpb");

#[test]
fn how_far_ahead_a_device_takes_pieces_is_said_where_its_kind_has_some_and_only_there() {
    let arm = Package::parse(ARM).unwrap();
    let ahead = |kind: &KindVersion, max_ahead| DeviceOffer {
        kind: Some(kind.clone()),
        values: Bytes::new(),
        limits: Some(DeviceLimits {
            max_ahead,
            ..DeviceLimits::default()
        }),
        ..offer("desk")
    };
    for (kind, max_ahead, fits) in [
        (&arm.version, 10, true),
        (&arm.version, 0, false),
        (&command(), 0, true),
        (&command(), 10, false),
    ] {
        let desk = Connection {
            brain: BRAIN.to_owned(),
            away_limit_ms: 1000,
            reach: None,
        };
        let mut kinds = Package::common().unwrap();
        kinds.push(Package::parse(ARM).unwrap());
        let mut registry = Registry::new(BTreeMap::from([("desk".to_owned(), desk)]), kinds);
        let answer = registry.register("desk", unit("desk", vec![ahead(kind, max_ahead)]));
        let refused = answer.err().map(|refused| refused.refusal);
        let expected = (!fits).then_some(UnitRefusal::Values);
        assert_eq!(refused, expected, "{} {max_ahead}", kind.name);
    }
}

#[test]
fn the_wider_reach_holds() {
    let spec = Connection {
        brain: BRAIN.to_owned(),
        away_limit_ms: 0,
        reach: Some(Reach::Elsewhere),
    };
    let mut registry = Registry::new(
        BTreeMap::from([("desk".to_owned(), spec)]),
        Package::common().unwrap(),
    );
    for (said, holds) in [
        (Reach::InBox, Reach::Elsewhere),
        (Reach::ThisMachine, Reach::ThisMachine),
    ] {
        let register = RegisterUnit {
            reach: said.into(),
            ..unit("desk", vec![offer("desk")])
        };
        assert_eq!(registry.register("desk", register).unwrap().reach, holds);
    }
}

fn marked(name: &str, mark: &[u8]) -> RegisterUnit {
    RegisterUnit {
        identity: Some(Identity {
            mark: mark.to_vec().into(),
            ..Identity::default()
        }),
        ..unit(name, vec![offer(name)])
    }
}

fn start(
    registry: &Registry,
    number: u64,
    epoch: u64,
) -> Result<adam_core::devices::Admitted<'_>, adam_core::devices::Denied> {
    registry.admit(
        BRAIN,
        &content("desk.command", "start"),
        number,
        epoch,
        |_| 0,
    )
}

#[test]
fn only_the_answer_to_the_present_registration_opens_a_unit() {
    let mut registry = registry();
    let first = registry.register("desk", marked("desk", &[1; 16])).unwrap();
    let second = registry.register("desk", marked("desk", &[2; 16])).unwrap();
    assert!(!registry.answered("desk", "desk", first.registration));
    assert!(!registry.answered("pad", "desk", second.registration));
    let denied = start(&registry, second.numbers[0], 1).unwrap_err();
    assert_eq!(denied.refusal, Refusal::Away);
    assert!(registry.answered("desk", "desk", second.registration));
    let admitted = start(&registry, second.numbers[0], 1).unwrap();
    assert_eq!(admitted.identity.mark.as_ref(), [2; 16]);
}

#[test]
fn a_mark_is_at_least_16_bytes_or_there_is_none() {
    for (length, taken) in [(0, true), (1, false), (15, false), (16, true)] {
        let mut registry = registry();
        let registered = registry.register("desk", marked("desk", &vec![7; length]));
        assert_eq!(registered.is_ok(), taken, "{length}");
    }
}

#[test]
fn a_unit_registered_after_a_halt_has_the_new_epoch() {
    let mut registry = registry();
    registry.raise_epochs();
    let number = ready(&mut registry, "desk", "desk");
    assert!(start(&registry, number, 2).is_ok());
    for other in [1, 3] {
        let denied = start(&registry, number, other).unwrap_err();
        assert_eq!(denied.refusal, Refusal::OldEpoch, "{other}");
    }
}

#[test]
fn a_unit_that_is_reached_again_takes_actions_and_is_no_longer_away() {
    let mut registry = registry();
    let number = ready(&mut registry, "desk", "desk");
    registry.reach("desk", "desk", false, 0);
    assert!(!registry.devices_of(BRAIN, &[command()])[0].reachable);
    registry.reach("desk", "desk", true, 1);
    assert!(start(&registry, number, 1).is_ok());
    assert_eq!(registry.take_out_overdue(i64::MAX), Vec::<String>::new());
}

#[test]
fn a_type_that_needs_no_hold_is_taken_from_a_brain_that_does_not_hold_the_device() {
    let mut kinds = Package::common().unwrap();
    for package in &mut kinds {
        if let Some(action) = package.actions.get_mut("start") {
            action.rule.needs_no_hold = true;
        }
    }
    let spec = Connection {
        brain: "other".to_owned(),
        away_limit_ms: 0,
        reach: None,
    };
    let mut registry = Registry::new(BTreeMap::from([("desk".to_owned(), spec)]), kinds);
    let number = ready(&mut registry, "desk", "desk");
    assert!(start(&registry, number, 1).is_ok());
}

#[test]
fn what_is_left_unsaid_is_15_minutes_away_and_64_open_actions() {
    let spec = Connection {
        brain: BRAIN.to_owned(),
        away_limit_ms: 0,
        reach: None,
    };
    let mut registry = Registry::new(
        BTreeMap::from([("desk".to_owned(), spec)]),
        Package::common().unwrap(),
    );
    let device = DeviceOffer {
        limits: None,
        ..offer("desk")
    };
    let registered = registry
        .register("desk", unit("desk", vec![device]))
        .unwrap();
    let number = registered.numbers[0];
    registry.answered("desk", "desk", registered.registration);
    let open = |count| {
        registry
            .admit(BRAIN, &content("desk.command", "start"), number, 1, |_| {
                count
            })
            .map(|_| ())
            .map_err(|denied| denied.refusal)
    };
    assert_eq!(open(63), Ok(()));
    assert_eq!(open(64), Err(Refusal::TooManyOpen));
    registry.reach("desk", "desk", false, 0);
    let limit_ns = 15 * 60 * 1_000_000_000;
    assert_eq!(registry.take_out_overdue(limit_ns), Vec::<String>::new());
    assert_eq!(registry.take_out_overdue(limit_ns + 1), ["desk"]);
}

#[test]
fn a_registration_that_says_no_reach_or_is_of_no_connection_is_refused() {
    let mut registry = registry();
    let silent = RegisterUnit {
        reach: Reach::Unspecified.into(),
        ..unit("desk", vec![offer("desk")])
    };
    let refused = registry.register("desk", silent).unwrap_err();
    assert_eq!(refused.refusal, UnitRefusal::Reach);
    let refused = registry
        .register("lamp", unit("lamp", vec![offer("lamp")]))
        .unwrap_err();
    assert_eq!(refused.refusal, UnitRefusal::Name);
}

#[test]
fn what_a_connection_declares_lasting_is_told_with_the_action() {
    let mut registry = registry();
    let mut offered = offer("desk");
    offered.more_lasting = vec!["start".to_owned()];
    let registered = registry
        .register("desk", unit("desk", vec![offered]))
        .unwrap();
    assert!(registry.answered("desk", "desk", registered.registration));
    let admitted = registry
        .admit(
            BRAIN,
            &content("desk.command", "start"),
            registered.numbers[0],
            1,
            |_| 0,
        )
        .unwrap();
    assert!(admitted.more_lasting);
    let plain = ready(&mut registry, "pad", "pad");
    let admitted = registry.admit("other", &content("pad.command", "start"), plain, 1, |_| 0);
    assert!(!admitted.unwrap().more_lasting);
}

/// The number, the epoch and whether it is reachable, of each device that the brain has.
fn held(registry: &Registry, brain: &str) -> Vec<(u64, u64, bool)> {
    let devices = registry.devices_of(brain, &[command()]).into_iter();
    devices
        .map(|device| (device.number, device.epoch, device.reachable))
        .collect()
}

#[test]
fn a_connection_that_goes_to_another_brain_keeps_its_numbers_and_waits_until_it_stopped() {
    let mut registry = registry();
    let desk = ready(&mut registry, "desk", "desk");
    let pad = ready(&mut registry, "pad", "pad");
    let to_other = Connection {
        brain: "other".to_owned(),
        away_limit_ms: 1000,
        reach: None,
    };
    let routes = ["desk", "pad"].map(|name| (name.to_owned(), to_other.clone()));

    let names = BTreeSet::from(["desk".to_owned()]);
    let (epoch, released) = registry.hand_over(&names).unwrap();
    assert_eq!(epoch, 2);
    assert_eq!(released, BTreeMap::from([("desk".to_owned(), vec![desk])]));
    registry.reconfigure(BTreeMap::from(routes), Package::common().unwrap());
    assert_eq!(held(&registry, BRAIN), []);
    // What stayed where it was keeps its epoch.
    let both = [(desk, 2, false), (pad, 1, true)];
    assert_eq!(held(&registry, "other"), both);
    let start = content("desk.command", "start");
    let refused = registry.admit("other", &start, desk, 2, |_| 0).unwrap_err();
    assert_eq!(refused.refusal, Refusal::Away);

    // The answer to what came before, and one of a connection that was not handed over.
    assert!(!registry.stopped("desk", 1));
    assert!(!registry.stopped("pad", 2));
    assert!(registry.stopped("desk", 2));
    assert!(!registry.stopped("desk", 2));
    assert_eq!(held(&registry, "other")[0], (desk, 2, true));
    assert!(registry.admit("other", &start, desk, 2, |_| 0).is_ok());
}

#[test]
fn a_connection_that_is_lost_while_it_is_handed_over_waits_for_nothing_when_it_is_back() {
    let mut registry = registry();
    ready(&mut registry, "desk", "desk");
    let names = BTreeSet::from(["desk".to_owned()]);
    assert!(registry.hand_over(&names).is_some());
    registry.lost("desk");
    ready(&mut registry, "desk", "desk");
    assert!(held(&registry, BRAIN)[0].2);
}

#[test]
fn a_connection_without_devices_is_handed_over_with_nothing_to_stop() {
    let mut registry = registry();
    let names = BTreeSet::from(["desk".to_owned()]);
    assert_eq!(registry.hand_over(&names), None);
    ready(&mut registry, "desk", "desk");
    assert!(held(&registry, BRAIN)[0].2);
}

#[test]
fn what_the_host_says_goes_to_another_brain_under_the_same_number() {
    let text = Package::common().unwrap().into_iter();
    let text = text
        .map(|package| package.version)
        .find(|version| version.name.contains("/text/"))
        .unwrap();
    let mut registry = registry();
    registry.set_host(Some(BRAIN));
    let before = registry.devices_of(BRAIN, std::slice::from_ref(&text));
    registry.set_host(Some("other"));
    assert_eq!(
        registry.devices_of(BRAIN, std::slice::from_ref(&text)),
        Vec::new()
    );
    let after = registry.devices_of("other", &[text]);
    assert_eq!(after[0].number, before[0].number);
    assert_eq!(after[0].epoch, before[0].epoch + 1);
}

#[test]
fn a_device_that_waits_long_for_an_output_is_named_once() {
    const SECOND: i64 = 1_000_000_000;
    let mut registry = registry();
    ready(&mut registry, "desk", "desk");
    registry.keep("desk.command", "llm/1", SECOND);
    // Heard of again, it waits no longer.
    registry.keep("desk.command", "llm/1", 9 * SECOND);
    // Another number is no other device.
    ready(&mut registry, "desk", "desk");
    assert!(!held(&registry, BRAIN)[0].2);

    assert_eq!(registry.long_kept(10 * SECOND), []);
    let waits = ("desk.command".to_owned(), "llm/1".to_owned());
    assert_eq!(registry.long_kept(11 * SECOND), [waits]);
    assert_eq!(registry.long_kept(12 * SECOND), []);

    assert!(registry.let_go("desk.command", "llm/1"));
    assert!(held(&registry, BRAIN)[0].2);
}
