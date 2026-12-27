//! Registration, numbers, routes and the core's check of an action.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::collections::BTreeMap;

use adam_contract::command::v1alpha1::Values;
use adam_contract::core::v1alpha1::{ActionContent, DeviceLimits, KindVersion};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{DeviceOffer, Reach, Refusal, RegisterUnit, UnitRefusal};
use adam_core::devices::{Connection, Registry};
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
    registry.answered(name);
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
    let number = registry
        .register("desk", unit("desk", vec![offer("desk")]))
        .unwrap()
        .numbers[0];
    assert_eq!(
        refusal(&registry, "desk.command", number, 1, 0),
        Refusal::Away
    );
    registry.answered("desk");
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
