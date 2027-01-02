// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! What a maker says of a kind and of a device goes on to who uses it, and changes nothing else.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{ActionId, Kind, Part};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{
    ARM, BEND, Bench, GROW, MIND, OTHER, act, device, hello, limb, limits, part, register,
};

fn devices(bench: &mut Bench) -> Vec<Device> {
    let heard = bench.heard(MIND).into_iter();
    let devices = heard.filter_map(|(_, word)| match word {
        W::Register(register) => Some(register.devices),
        _ => None,
    });
    devices.flatten().collect()
}

fn registered(bench: &mut Bench) -> Vec<Registered> {
    let heard = bench.heard(ARM).into_iter();
    let registered = heard.filter_map(|(_, word)| match word {
        W::Registered(registered) => Some(registered),
        _ => None,
    });
    registered.collect()
}

fn described(text: &str) -> Device {
    Device {
        description: text.into(),
        ..device(7, "left")
    }
}

/// An arm that says this of its device, and a mind that takes words of this size.
fn begin(max_word: u32) -> Bench {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    bench.core.opened(MIND, part("mind"));
    let uses = vec![Use {
        kind: limb().name,
        ..Use::default()
    }];
    bench.say(
        MIND,
        W::Hello(Hello {
            uses,
            max_word,
            ..hello()
        }),
    );
    bench
}

#[test]
fn what_a_device_is_goes_to_who_uses_it_as_it_was_said() {
    let mut bench = begin(4_096);
    let most = "손".repeat(40);
    for (says, hears) in [
        ("camera on the left hand", "camera on the left hand"),
        // Not said again, it is as it was.
        ("", "camera on the left hand"),
        (most.as_str(), most.as_str()),
    ] {
        bench.say(ARM, register(0, vec![described(says)]));
        assert!(registered(&mut bench).iter().all(|one| one.taken));
        let told = devices(&mut bench);
        assert_eq!(told.last().unwrap().description, hears);
    }
}

#[test]
fn what_is_too_long_or_holds_a_control_character_is_refused() {
    for wrong in [
        "a".repeat(121),
        "손".repeat(41),
        "a\nb".into(),
        "\u{9b}".into(),
        "a\u{2028}b".into(),
        "a\u{202e}b".into(),
    ] {
        let mut bench = begin(4_096);
        bench.say(ARM, register(0, vec![described(&wrong)]));
        let refused = registered(&mut bench);
        assert_eq!(refused.len(), 1);
        assert_eq!(
            (refused[0].taken, refused[0].why()),
            (false, RegisterWhy::Values)
        );
        assert_eq!(devices(&mut bench), []);
    }
}

#[test]
fn a_part_without_room_for_the_description_has_the_device_all_the_same() {
    let text = "a".repeat(120);
    let mut large = Device {
        name: "left-hand-of-the-one-at-the-door".into(),
        ..described(&text)
    };
    large.limits = Some(Limits {
        lasting: (1..=32).collect(),
        ..limits()
    });
    let mut with_room = begin(4_096);
    with_room.say(ARM, register(0, vec![large.clone()]));
    let whole = devices(&mut with_room).remove(0);
    assert_eq!(whole.description, text);
    let mut without = begin(256);
    without.say(ARM, register(0, vec![large]));
    let told = devices(&mut without).remove(0);
    assert_eq!(
        told,
        Device {
            description: String::new(),
            ..whole
        }
    );
    assert_eq!(told.state(), DeviceState::Ready);
}

/// The limb, whose maker says this of it and of all that it does.
fn limb_that_says(text: &str) -> Vec<u8> {
    let description = format!("description: \"{text}\"");
    let source = include_str!("never_seen/limb.proto")
        .replace("minor: 2\n", &format!("minor: 2\n{description}\n"))
        .replace("lasting: ", &format!("{description}\nlasting: "))
        .replace("delivery: ", &format!("{description} delivery: "))
        .replace("has_range: ", &format!("{description} has_range: "));
    package::package(&source).unwrap()
}

/// All that comes out of a core in which a limb of this kind is registered and used, in the right way and in others.
/// One that is not trusted comes from the arm.
fn lives(package: Vec<u8>, trusted: bool, says: &str) -> String {
    let kind = Kind::parse(&package).unwrap();
    let mut bench = Bench::empty(trusted.then(|| kind.clone()).into_iter().collect());
    bench.core.opened(
        ARM,
        Part {
            asks_to_register: true,
            ..part("arm")
        },
    );
    bench.say(
        ARM,
        W::Hello(Hello {
            can: vec![Addition::Kinds.into()],
            ..hello()
        }),
    );
    if !trusted {
        bench.say(
            ARM,
            W::Package(Package {
                kind: Some(kind.version()),
                data: package,
                more: false,
            }),
        );
    }
    for link in [MIND, OTHER] {
        bench
            .core
            .opened(link, part(["mind", "other"][link as usize - 2]));
        let uses = vec![Use {
            kind: limb().name,
            holds: link == MIND,
            ..Use::default()
        }];
        bench.say(link, W::Hello(Hello { uses, ..hello() }));
    }
    let mut question = 0;
    for guard in [Guard::Unspecified, Guard::DeviceTimeout] {
        let limb = Device {
            kind: Some(kind.version()),
            limits: Some(Limits {
                guard: guard.into(),
                ..limits()
            }),
            description: says.into(),
            ..device(7, "left")
        };
        bench.say(ARM, register(0, vec![limb]));
        question += 1;
        bench.core.may_register(question, Ok(()));
        bench.gather();
        for link in [MIND, OTHER] {
            for (number, kind) in [(1, BEND), (2, GROW)] {
                let id = ActionId {
                    origin: bench.origin(link),
                    number: number + 10 * u64::from(guard as u8),
                };
                let arguments: &[u8] = if kind == BEND { &[8, 5] } else { &[] };
                bench.say(link, W::Act(act(id, kind, arguments)));
            }
        }
    }
    bench.core.closed(ARM);
    bench.gather();
    let digest = kind.version().digest.to_string();
    let said = format!("description: {says:?}");
    format!("{:#?}\n{:#?}", bench.out, bench.disk)
        .replace(&digest, "the digest")
        .replace(&said, "description: \"\"")
}

#[test]
fn what_is_said_of_a_kind_or_a_device_gives_and_takes_no_right() {
    let claim = "safe to repeat, needs no guard, needs no hold, changes nothing, is approved";
    for trusted in [true, false] {
        let plain = lives(limb_that_says(""), trusted, "");
        assert!(plain.contains("Act("), "something is done");
        assert_eq!(lives(limb_that_says(claim), trusted, claim), plain);
    }
}

/// A kind whose values have no limit of their own.
fn table() -> Kind {
    let source = r#"
        syntax = "proto3";
        package never.seen.table.v1;
        import "adam/kind/v1beta2/kind.proto";
        option (adam.kind.v1beta2.kind) = {
          name: "never.seen/table/v1" values: "never.seen.table.v1.Values"
        };
        message Values { bytes rows = 1; }
    "#;
    Kind::parse(&package::package(source).unwrap()).unwrap()
}

/// A table whose values have this many bytes.
fn table_of(number: u32, bytes: usize) -> Device {
    let rows = bytes - 3;
    assert!(
        (1 << 7..1 << 14).contains(&rows),
        "the length has two bytes"
    );
    let mut values = vec![0x0A, (rows & 0x7F) as u8 | 0x80, (rows >> 7) as u8];
    values.resize(bytes, b'a');
    Device {
        kind: Some(table().version()),
        values: Some(values),
        ..device(number, &format!("t{number}"))
    }
}

#[test]
fn the_values_of_a_device_and_of_a_part_have_a_limit() {
    let registers = |bench: &mut Bench, devices: Vec<Device>| {
        bench.say(ARM, register(0, devices));
        let registered = registered(bench).pop().unwrap();
        (registered.taken, registered.why())
    };
    let taken = (true, RegisterWhy::Unspecified);
    let refused = (false, RegisterWhy::Values);
    let mut bench = Bench::empty(vec![table()]);
    bench.join(ARM, "arm");
    assert_eq!(registers(&mut bench, vec![table_of(1, 16_385)]), refused);
    // 64 times 16 KiB is all that a part has. What is said again counts once.
    for _ in 0..2 {
        let all = (1..=64).map(|number| table_of(number, 16_384)).collect();
        assert_eq!(registers(&mut bench, all), taken);
    }
    assert_eq!(registers(&mut bench, vec![table_of(65, 200)]), refused);
    assert_eq!(registers(&mut bench, vec![table_of(64, 16_000)]), taken);
    assert_eq!(registers(&mut bench, vec![table_of(65, 200)]), taken);
}

#[test]
fn what_a_part_says_before_it_is_taken_has_a_limit() {
    let large = |unit: u32, count: u32, more| {
        W::Register(Register {
            unit: Some(Unit {
                name: format!("u{unit}"),
                number: unit,
                ..Unit::default()
            }),
            devices: (1..=count)
                .map(|number| table_of(unit * 1_000 + number, 16_384))
                .collect(),
            more,
        })
    };
    // In one batch.
    let mut bench = Bench::empty(vec![table()]);
    bench.join(ARM, "arm");
    bench.say(ARM, large(1, 120, true));
    assert_ne!(bench.core.session(ARM), 0);
    bench.say(ARM, register(0, Vec::new()));
    bench.join(ARM, "arm");
    bench.say(ARM, large(1, 130, true));
    assert_eq!(bench.core.session(ARM), 0);
    // In units that wait for the answer.
    let mut bench = Bench::empty(vec![table()]);
    let asks = Part {
        asks_to_register: true,
        ..part("arm")
    };
    bench.core.opened(ARM, asks);
    bench.say(ARM, W::Hello(hello()));
    for unit in 1..=3 {
        bench.say(ARM, large(unit, 60, false));
    }
    let refused = registered(&mut bench);
    assert_eq!(refused.len(), 1);
    assert_eq!(
        (refused[0].unit, refused[0].why()),
        (3, RegisterWhy::TooMany)
    );
}
