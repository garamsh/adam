// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Who is there: the first words, signs of life, and devices that register.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{Lane, Lost, Now, Out, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{ARM, Bench, MIND, OTHER, device, hello, limb, limits, part, register};

fn bye_of(hello: Hello) -> Option<ByeWhy> {
    let mut bench = Bench::empty(Vec::new());
    bench.core.opened(ARM, part("arm"));
    bench.say(ARM, W::Hello(hello));
    bench
        .heard(ARM)
        .into_iter()
        .find_map(|(_, word)| match word {
            W::Bye(bye) => Some(bye.why()),
            _ => None,
        })
}

#[test]
fn a_part_that_the_core_cannot_serve_hears_why() {
    assert_eq!(bye_of(hello()), None);
    let not_known = Hello {
        can: vec![99],
        ..hello()
    };
    assert_eq!(bye_of(not_known), None);
    let refused = [
        (
            Hello {
                versions: vec![2],
                ..hello()
            },
            ByeWhy::Version,
        ),
        (
            Hello {
                needs: vec![99],
                ..hello()
            },
            ByeWhy::Needs,
        ),
        (
            Hello {
                needs: vec![0],
                ..hello()
            },
            ByeWhy::Needs,
        ),
        (
            Hello {
                max_word: 255,
                ..hello()
            },
            ByeWhy::Broken,
        ),
        (
            Hello {
                lost_after_ms: 49,
                ..hello()
            },
            ByeWhy::Broken,
        ),
        (
            Hello {
                uses: vec![Use::default(); 33],
                ..hello()
            },
            ByeWhy::Broken,
        ),
    ];
    for (hello, why) in refused {
        assert_eq!(bye_of(hello), Some(why));
    }
}

#[test]
fn each_session_has_a_number_of_its_own_and_ends_the_one_before() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    assert_eq!(bench.core.session(ARM), 1);
    bench.say(ARM, W::Hello(hello()));
    assert_eq!(bench.core.session(ARM), 2);
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::Left
    }));
    for _ in 0..253 {
        bench.say(ARM, W::Hello(hello()));
    }
    assert_eq!(bench.core.session(ARM), 255);
    bench.say(ARM, W::Hello(hello()));
    assert_eq!(bench.core.session(ARM), 1);
}

#[test]
fn a_part_that_is_silent_is_lost_and_every_word_is_a_sign_of_life() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    for _ in 0..3 {
        bench.wait(40_000);
        // A word that is not known.
        bench.say_word(ARM, Word::default());
    }
    assert_eq!(bench.core.session(ARM), 1);
    bench.wait(61_000);
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::Silent
    }));
    bench.heard(ARM);
    bench.say(ARM, W::Alive(Alive::default()));
    let [(_, W::Bye(bye))] = &bench.heard(ARM)[..] else {
        panic!("no Bye")
    };
    assert_eq!(bye.why(), ByeWhy::NoSession);
    bench.say(ARM, W::Bye(Bye::default()));
    assert_eq!(bench.heard(ARM), []);
}

#[test]
fn a_time_in_which_the_core_did_not_run_is_no_silence() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    bench.wait(40_000);
    // The core is stopped, and is told the time only after that.
    bench.now_us += 100_000_000;
    let now = Now {
        us: bench.now_us,
        unix_ns: 0,
    };
    bench.core.did_not_run(100_000_000, now);
    bench.wait(15_000);
    assert_eq!(bench.core.session(ARM), 1);
    // What it was silent before and after still counts.
    bench.wait(10_000);
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::Silent
    }));
}

#[test]
fn the_core_says_something_three_times_in_the_time_after_which_it_is_lost() {
    let mut bench = Bench::empty(Vec::new());
    bench.core.opened(ARM, part("arm"));
    bench.say(
        ARM,
        W::Hello(Hello {
            lost_after_ms: 600,
            ..hello()
        }),
    );
    bench.out.clear();
    bench.wait(600);
    let alive = |out: &&Out| {
        matches!(
            out,
            Out::Send {
                lane: Lane::Newest,
                ..
            }
        )
    };
    assert!(bench.out.iter().filter(alive).count() >= 3);
}

#[test]
fn a_new_way_to_a_part_takes_the_place_of_the_old() {
    let mut bench = Bench::new();
    bench.join(OTHER, "arm");
    let [(_, W::Bye(bye))] = &bench.heard(ARM)[..] else {
        panic!("no Bye")
    };
    assert_eq!(bye.why(), ByeWhy::Replaced);
    assert_eq!(bench.core.session(ARM), 0);
}

fn registered(bench: &mut Bench) -> Registered {
    let heard = bench.heard(ARM).into_iter().rev();
    let mut answers = heard.filter_map(|(_, word)| match word {
        W::Registered(registered) => Some(registered),
        _ => None,
    });
    answers.next().unwrap()
}

#[test]
fn of_a_batch_that_is_refused_nothing_holds() {
    let good = || device(7, "left");
    let refused = [
        (
            Device {
                name: "Right".into(),
                ..device(8, "")
            },
            RegisterWhy::Name,
        ),
        (
            Device {
                name: String::new(),
                ..device(8, "")
            },
            RegisterWhy::Name,
        ),
        (device(7, "right"), RegisterWhy::Name),
        (device(0, "right"), RegisterWhy::Name),
        (device(8, "left"), RegisterWhy::Name),
        (
            Device {
                kind: None,
                ..device(8, "right")
            },
            RegisterWhy::Kind,
        ),
        (
            Device {
                kind: Some(Kind {
                    digest: 1,
                    ..limb().version()
                }),
                ..device(8, "right")
            },
            RegisterWhy::Kind,
        ),
        (
            Device {
                values: Some(vec![8, 91]),
                ..device(8, "right")
            },
            RegisterWhy::Values,
        ),
        (
            Device {
                limits: None,
                ..device(8, "right")
            },
            RegisterWhy::Values,
        ),
        (
            Device {
                limits: Some(Limits {
                    safe_within_ms: 0,
                    ..limits()
                }),
                ..device(8, "right")
            },
            RegisterWhy::Values,
        ),
    ];
    for (bad, why) in refused {
        let mut bench = Bench::empty(vec![limb()]);
        bench.join(ARM, "arm");
        bench.say(ARM, register(0, vec![good(), bad.clone()]));
        let answer = registered(&mut bench);
        assert!(!answer.taken && answer.mark == 0, "{bad:?}");
        assert_eq!(answer.why(), why, "{bad:?}: {}", answer.text);
        assert_eq!(bench.core.devices().count(), 0);
        bench.say(ARM, register(0, vec![good()]));
        assert!(registered(&mut bench).taken);
    }
}

#[test]
fn a_batch_holds_from_its_last_word_on() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    let W::Register(first) = register(0, vec![device(1, "left")]) else {
        unreachable!()
    };
    bench.say(
        ARM,
        W::Register(Register {
            more: true,
            ..first
        }),
    );
    assert_eq!(bench.core.devices().count(), 0);
    let last = Register {
        devices: vec![device(2, "right")],
        ..Register::default()
    };
    bench.say(ARM, W::Register(last.clone()));
    assert_eq!(bench.core.devices().count(), 2);
    // Without its first word it is no batch.
    bench.say(ARM, W::Register(last));
    assert!(matches!(
        &bench.out.last(),
        Some(Out::Lost {
            why: Lost::Broken(_),
            ..
        })
    ));
}

/// The device as the mind hears of it.
fn told(bench: &mut Bench) -> Device {
    let told = bench
        .heard(MIND)
        .into_iter()
        .rev()
        .find_map(|(_, word)| match word {
            W::Register(register) => register.devices.last().cloned(),
            _ => None,
        });
    told.unwrap()
}

#[test]
fn what_is_not_set_stays_and_values_that_are_all_zero_hold() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    bench.user(MIND, "mind");
    let with = |values| Device {
        values,
        ..device(7, "left")
    };
    bench.say(ARM, register(0, vec![with(Some(vec![8, 50]))]));
    assert_eq!(told(&mut bench).values, Some(vec![8, 50]));
    let only = |values, state: DeviceState| Device {
        number: 7,
        state: state.into(),
        values,
        ..Device::default()
    };
    bench.say(ARM, register(0, vec![only(None, DeviceState::Taken)]));
    let device = told(&mut bench);
    assert_eq!(
        (device.values, device.state),
        (Some(vec![8, 50]), DeviceState::Taken.into())
    );
    bench.say(
        ARM,
        register(0, vec![only(Some(vec![]), DeviceState::Ready)]),
    );
    assert_eq!(told(&mut bench).values, Some(vec![]));
}

#[test]
fn a_mark_is_kept_only_when_this_core_gave_it() {
    let mut bench = Bench::empty(vec![limb()]);
    let mark = |bench: &mut Bench, says| {
        bench.join(ARM, "arm");
        bench.say(ARM, register(says, vec![device(7, "left")]));
        registered(bench).mark
    };
    let first = mark(&mut bench, 0);
    assert_ne!(first, 0);
    assert_eq!(mark(&mut bench, first), first);
    let second = mark(&mut bench, 12_345);
    assert!(second != first && second != 12_345);
    let third = mark(&mut bench, 0);
    assert!(third != second && third != 0);
    bench.restart();
    assert_eq!(mark(&mut bench, third), third);
}

#[test]
fn after_a_restart_of_the_core_a_device_is_away_and_not_unknown() {
    let mut bench = Bench::new();
    bench.restart();
    bench.user(MIND, "mind");
    let device = told(&mut bench);
    assert_eq!(
        (device.name.as_str(), device.state()),
        ("left", DeviceState::Away)
    );
    bench.join(ARM, "arm");
    bench.say(ARM, register(0, vec![bench::device(3, "left")]));
    let back = told(&mut bench);
    assert_eq!(
        (back.number, back.state()),
        (device.number, DeviceState::Ready)
    );
}

#[test]
fn a_unit_whose_record_the_disk_does_not_take_is_not_used() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    bench.join(ARM, "arm");
    bench.say(ARM, register(0, vec![device(7, "left")]));
    let (ticket, record) = bench.waiting.remove(0);
    assert!(matches!(record, Record::Unit { .. }));
    bench.core.not_written(ticket, record);
    bench.gather();
    assert_eq!(bench.core.session(ARM), 0);
}

#[test]
fn events_go_to_who_uses_the_device_and_are_cut_to_what_that_takes() {
    let mut bench = Bench::new();
    bench.core.opened(OTHER, part("small"));
    let uses = vec![Use {
        kind: limb().name,
        ..Use::default()
    }];
    bench.say(
        OTHER,
        W::Hello(Hello {
            uses,
            max_word: 256,
            ..hello()
        }),
    );
    bench.heard(OTHER);
    let data: Vec<u8> = (0..1_000).map(|at| at as u8).collect();
    let event = Event {
        device: 7,
        stream: 2,
        sequence: 5,
        trusted: true,
        ..Event::default()
    };
    for (data, more) in [(&data[..600], true), (&data[600..], false)] {
        let data = data.to_vec();
        bench.say(
            ARM,
            W::Event(Event {
                data,
                more,
                ..event.clone()
            }),
        );
    }
    let [(lane, W::Event(whole))] = &bench.heard(MIND)[..] else {
        panic!("not one event")
    };
    assert_eq!((*lane, &whole.data, whole.sequence), (Lane::Sure, &data, 5));
    assert!(!whole.trusted, "only the spec says that");
    assert_eq!(whole.device, 1);
    let cut: Vec<Event> = bench
        .heard(OTHER)
        .into_iter()
        .map(|(_, word)| {
            let word = Word { word: Some(word) };
            assert!(word.encoded_len() <= 256);
            let Some(W::Event(event)) = word.word else {
                panic!("no event")
            };
            event
        })
        .collect();
    assert!(cut.len() > 4);
    assert_eq!(
        cut.iter()
            .flat_map(|event| event.data.clone())
            .collect::<Vec<_>>(),
        data
    );
    let (last, rest) = cut.split_last().unwrap();
    assert!(!last.more && rest.iter().all(|event| event.more));
}

#[test]
fn who_comes_later_gets_the_last_state_and_no_other_event() {
    let mut bench = Bench::new();
    for (stream, sequence) in [(1, 1), (1, 2), (2, 1)] {
        let event = Event {
            device: 7,
            stream,
            sequence,
            ..Event::default()
        };
        bench.say(ARM, W::Event(event));
    }
    bench.reader(OTHER, "other");
    let events: Vec<_> = bench
        .heard(OTHER)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Event(event) => Some((event.stream, event.sequence)),
            _ => None,
        })
        .collect();
    assert_eq!(events, [(1, 2)]);
}

#[test]
fn an_event_of_no_stream_or_too_large_a_one_breaks_the_contract() {
    for event in [
        Event {
            device: 7,
            stream: 9,
            ..Event::default()
        },
        Event {
            device: 7,
            stream: 2,
            data: vec![0; 4_097],
            ..Event::default()
        },
    ] {
        let mut bench = Bench::new();
        bench.say(ARM, W::Event(event));
        assert_eq!(bench.core.session(ARM), 0);
    }
    // Of a device that was refused it is only passed over.
    let mut bench = Bench::new();
    bench.say(
        ARM,
        W::Event(Event {
            device: 8,
            stream: 9,
            ..Event::default()
        }),
    );
    assert_eq!(bench.core.session(ARM), 1);
}

#[test]
fn a_device_that_was_taken_out_does_not_come_back_with_the_disk() {
    let mut bench = Bench::new();
    let gone = Device {
        number: 7,
        state: DeviceState::Gone.into(),
        ..Device::default()
    };
    bench.say(ARM, register(0, vec![device(8, "right"), gone]));
    assert_eq!(bench.core.devices().count(), 1);
    bench.restart();
    let names: Vec<_> = bench.core.devices().map(|(_, _, name)| name).collect();
    assert_eq!(names, ["right"]);
}

/// The arm comes with these units, each with so many devices.
fn units(bench: &mut Bench, names: std::ops::Range<u32>, devices: u32) -> Vec<Registered> {
    bench.join(ARM, "arm");
    bench.heard(ARM);
    for name in names {
        let all = (0..devices).map(|at| device(1 + name * devices + at, &format!("d{at}")));
        let unit = Unit {
            number: name,
            name: format!("u{name}"),
            ..Unit::default()
        };
        let register = Register {
            unit: Some(unit),
            devices: all.collect(),
            more: false,
        };
        bench.say(ARM, W::Register(register));
    }
    let answers = bench
        .heard(ARM)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Registered(registered) => Some(registered),
            _ => None,
        });
    answers.collect()
}

#[test]
fn a_part_has_64_units_and_256_devices_with_those_that_are_away() {
    for (many, devices) in [(64, 1), (32, 8)] {
        let mut bench = Bench::empty(vec![limb()]);
        assert!(
            units(&mut bench, 0..many, devices)
                .iter()
                .all(|answer| answer.taken)
        );
        let [.., last] = &units(&mut bench, 0..many + 1, devices)[..] else {
            panic!("no answer")
        };
        assert_eq!(last.why(), RegisterWhy::TooMany);

        // Those that are away make room, the one first that is away the longest.
        bench.wait(100);
        assert!(
            units(&mut bench, 1..many, devices)
                .iter()
                .all(|answer| answer.taken)
        );
        bench.wait(100);
        assert!(
            units(&mut bench, many..many + 2, devices)
                .iter()
                .all(|answer| answer.taken)
        );
        let names = |bench: &Bench| {
            let units = bench.core.devices().map(|(_, unit, _)| unit.to_owned());
            units.collect::<std::collections::BTreeSet<_>>()
        };
        let here = names(&bench);
        assert_eq!(here.len(), many as usize);
        assert!(!here.contains("arm/u0") && here.contains(&format!("arm/u{}", many + 1)));
        bench.restart();
        assert_eq!(names(&bench), here);
    }
}

#[test]
fn a_unit_with_an_open_action_is_not_forgotten() {
    let mut bench = Bench::empty(vec![limb()]);
    units(&mut bench, 0..1, 1);
    bench.user(MIND, "mind");
    let id = adam_core_decide::ActionId {
        origin: bench.origin(MIND),
        number: 1,
    };
    bench.say(MIND, W::Act(bench::act(id, bench::GROW, &[])));
    bench.wait(100);
    let answers = units(&mut bench, 1..65, 1);
    assert_eq!(answers.iter().filter(|answer| answer.taken).count(), 63);
    assert!(bench.core.devices().any(|(_, unit, _)| unit == "arm/u0"));
}

#[test]
fn what_a_unit_says_of_itself_has_32_bytes() {
    for (length, taken) in [(32, true), (33, false)] {
        let mut bench = Bench::empty(vec![limb()]);
        bench.join(ARM, "arm");
        let unit = Unit {
            own: vec![1; length],
            ..Unit::default()
        };
        let register = Register {
            unit: Some(unit),
            devices: vec![device(7, "left")],
            more: false,
        };
        bench.say(ARM, W::Register(register));
        assert_eq!(registered(&mut bench).taken, taken);
    }
}

#[test]
fn the_last_states_that_a_part_keeps_have_a_limit_together() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    let devices = (1..=5).map(|at| device(at, &format!("d{at}"))).collect();
    bench.say(ARM, register(0, devices));
    for at in 1..=5 {
        let event = Event {
            device: at,
            stream: 1,
            data: vec![0; 4_000],
            ..Event::default()
        };
        bench.say(ARM, W::Event(event));
    }
    bench.reader(MIND, "mind");
    let heard = bench.heard(MIND);
    assert_eq!(
        heard
            .iter()
            .filter(|(_, word)| matches!(word, W::Event(_)))
            .count(),
        4
    );
}

#[test]
fn a_reader_with_small_words_keeps_its_session_and_finds_away_what_it_cannot_be_told() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    let whole = |number, name: &str, lasting| Device {
        limits: Some(Limits {
            lasting,
            ..limits()
        }),
        values: Some(vec![8, 50]),
        ..device(number, name)
    };
    let devices = vec![
        whole(1, "small", vec![]),
        // It fits without its values and not with them.
        whole(2, &"l".repeat(20), vec![1 << 30; 32]),
        whole(3, &"larger".repeat(5), vec![1 << 30; 32]),
    ];
    bench.say(ARM, register(0, devices));
    bench.core.opened(MIND, part("mind"));
    let uses = vec![Use {
        kind: limb().name,
        ..Use::default()
    }];
    bench.say(
        MIND,
        W::Hello(Hello {
            uses,
            max_word: 256,
            ..hello()
        }),
    );
    assert_ne!(bench.core.session(MIND), 0);
    let told = bench
        .heard(MIND)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Register(register) => Some(register.devices),
            _ => None,
        });
    let told: Vec<Device> = told.flatten().collect();
    let told: Vec<_> = told
        .iter()
        .map(|device| {
            (
                device.name.as_str(),
                device.state(),
                device.values.is_some(),
            )
        })
        .collect();
    let expected = [
        ("small", DeviceState::Ready, true),
        (&"l".repeat(20), DeviceState::Away, false),
    ];
    assert_eq!(told, expected);
}

#[test]
fn old_devices_of_a_unit_make_room_for_its_new_ones() {
    let mut bench = Bench::empty(vec![limb()]);
    for start in 0..30 {
        bench.join(ARM, "arm");
        let devices = (0..10).map(|at| device(at + 1, &format!("w{start}-{at}")));
        bench.say(ARM, register(0, devices.collect()));
        assert!(registered(&mut bench).taken, "start {start}");
        bench.core.closed(ARM);
        bench.gather();
    }
    let names = |bench: &Bench| {
        let names = bench.core.devices().map(|(_, _, name)| name.to_owned());
        names.collect::<std::collections::BTreeSet<_>>()
    };
    let here = names(&bench);
    assert_eq!(here.len(), 256);
    assert!(here.contains("w29-9") && !here.contains("w0-0"));
    bench.restart();
    assert_eq!(names(&bench), here);
}

#[test]
fn a_batch_that_is_refused_makes_nobody_forgotten() {
    let mut bench = Bench::empty(vec![limb()]);
    units(&mut bench, 0..32, 8);
    bench.wait(100);
    // This unit stays, and with it there is never room for so many.
    units(&mut bench, 0..1, 8);
    let devices = (0..250).map(|at| device(100 + at, &format!("d{}", 100 + at)));
    let unit = Unit {
        number: 1,
        name: "u1".into(),
        ..Unit::default()
    };
    let register = Register {
        unit: Some(unit),
        devices: devices.collect(),
        more: false,
    };
    bench.say(ARM, W::Register(register));
    assert_eq!(registered(&mut bench).why(), RegisterWhy::TooMany);
    assert_eq!(bench.core.devices().count(), 256);
}

#[test]
fn a_unit_that_is_back_is_not_forgotten_by_a_late_write() {
    let mut bench = Bench::empty(vec![limb()]);
    units(&mut bench, 0..64, 1);
    bench.join(ARM, "arm");
    bench.writes = false;
    units(&mut bench, 64..65, 1);
    let is_forgotten = |(_, record): &(_, Record)| matches!(record, Record::Forgotten(_));
    let at = bench.waiting.iter().position(is_forgotten).unwrap();
    let (ticket, record) = bench.waiting.remove(at);
    bench.core.not_written(ticket, record.clone());
    bench.write();
    units(&mut bench, 0..1, 1);
    bench.write();
    bench.wait(1_500);
    bench.write();
    bench.restart();
    let Record::Forgotten(name) = record else {
        unreachable!()
    };
    assert_eq!(name, "arm/u0");
    assert!(bench.core.devices().any(|(_, unit, _)| unit == name));
}

#[test]
fn other_kinds_reach_only_who_gives_or_lacks_one() {
    let mut bench = Bench::empty(Vec::new());
    bench.join(ARM, "arm");
    bench.reader(MIND, "mind");
    bench.say(ARM, register(0, vec![device(7, "left")]));
    assert_eq!(registered(&mut bench).why(), RegisterWhy::Kind);
    // Who was refused begins anew, and nobody else.
    bench.core.set_kinds(vec![limb()]);
    bench.gather();
    assert_eq!(bench.core.session(ARM), 0);
    assert_ne!(bench.core.session(MIND), 0);
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::NewKinds
    }));
    bench.join(ARM, "arm");
    bench.say(ARM, register(0, vec![device(7, "left")]));
    assert!(registered(&mut bench).taken);
    // The same kinds once more change nothing.
    bench.core.set_kinds(vec![limb()]);
    bench.gather();
    assert_ne!(bench.core.session(ARM), 0);
    bench.core.set_kinds(Vec::new());
    bench.gather();
    assert_eq!(bench.core.session(ARM), 0);
    bench.join(ARM, "arm");
    bench.say(ARM, register(0, vec![device(7, "left")]));
    assert_eq!(registered(&mut bench).why(), RegisterWhy::Kind);
}
