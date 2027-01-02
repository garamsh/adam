// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Before a unit is registered, who runs the core is asked.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{Out, Part};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{ARM, Bench, GROW, MIND, act, device, hello, limb, part};

fn arm_comes(bench: &mut Bench) {
    let asks = Part {
        asks_to_register: true,
        ..part("arm")
    };
    bench.core.opened(ARM, asks);
    bench.say(ARM, W::Hello(hello()));
}

fn registers(bench: &mut Bench, unit: &str, reach: Reach, state: DeviceState) {
    let unit = Unit {
        name: unit.into(),
        reach: reach.into(),
        number: unit.len() as u32,
        ..Unit::default()
    };
    let device = Device {
        state: state.into(),
        ..device(7 + unit.number, "left")
    };
    let register = Register {
        unit: Some(unit),
        devices: vec![device],
        more: false,
    };
    bench.say(ARM, W::Register(register));
}

/// An arm that has said what it has, and a mind that waits for it.
fn begin() -> Bench {
    let mut bench = Bench::empty(vec![limb()]);
    bench.user(MIND, "mind");
    arm_comes(&mut bench);
    bench.out.clear();
    registers(&mut bench, "", Reach::ThisMachine, DeviceState::Ready);
    bench
}

fn questions(bench: &mut Bench) -> Vec<(u64, String, Reach)> {
    let asked = bench.out.iter().filter_map(|out| match out {
        Out::MayRegister {
            question,
            unit,
            reach,
            ..
        } => Some((*question, unit.clone(), *reach)),
        _ => None,
    });
    let asked = asked.collect();
    bench
        .out
        .retain(|out| !matches!(out, Out::MayRegister { .. }));
    asked
}

fn registered(bench: &mut Bench) -> Vec<Registered> {
    let heard = bench.heard(ARM).into_iter();
    let registered = heard.filter_map(|(_, word)| match word {
        W::Registered(registered) => Some(registered),
        _ => None,
    });
    registered.collect()
}

/// The states of the device that the mind was told since this was asked last.
fn seen(bench: &mut Bench) -> Vec<DeviceState> {
    let heard = bench.heard(MIND).into_iter();
    let seen = heard.filter_map(|(_, word)| match word {
        W::Register(register) => Some(register.devices[0].state()),
        _ => None,
    });
    seen.collect()
}

fn answers(bench: &mut Bench, question: u64, answer: Result<(), &str>) -> bool {
    let is_registered = bench
        .core
        .may_register(question, answer.map_err(String::from));
    bench.gather();
    is_registered
}

fn waits(bench: &mut Bench, seconds: u32) {
    for _ in 0..seconds {
        for link in [ARM, MIND] {
            bench.say(link, W::Alive(Alive::default()));
        }
        bench.wait(1_000);
    }
}

#[test]
fn a_unit_is_there_for_nobody_before_it_is_allowed() {
    let mut bench = begin();
    let asked = questions(&mut bench);
    assert_eq!(asked, [(1, "arm".to_string(), Reach::ThisMachine)]);
    // What it says meanwhile waits with it.
    registers(&mut bench, "", Reach::Unspecified, DeviceState::Taken);
    waits(&mut bench, 5);
    let origin = bench.core.devices().count();
    assert_eq!(origin, 0);
    bench.say(MIND, W::Act(act(Default::default(), GROW, &[])));
    assert_eq!(registered(&mut bench), []);
    assert_eq!(seen(&mut bench), []);
    assert_eq!(bench.disk, []);
    assert_eq!(questions(&mut bench), []);
    assert!(answers(&mut bench, 1, Ok(())));
    assert!(registered(&mut bench).iter().all(|one| one.taken));
    // The mind was lost with a key that is not its own, so it comes anew.
    bench.user(MIND, "mind");
    assert_eq!(seen(&mut bench).last(), Some(&DeviceState::Taken));
    assert!(!answers(&mut bench, 1, Err("no")), "it is answered");
    assert_eq!(bench.core.devices().count(), 1);
}

#[test]
fn a_unit_that_is_refused_hears_why_and_nobody_sees_it() {
    let mut bench = begin();
    assert!(!answers(&mut bench, 1, Err("not beside this one")));
    let refused = registered(&mut bench);
    assert_eq!(refused.len(), 1);
    assert_eq!(
        (refused[0].taken, refused[0].why()),
        (false, RegisterWhy::Reach)
    );
    assert_eq!(refused[0].text, "not beside this one");
    assert_eq!(
        (seen(&mut bench), bench.core.devices().count()),
        (vec![], 0)
    );
    // It may ask once more.
    questions(&mut bench);
    registers(&mut bench, "", Reach::InBox, DeviceState::Ready);
    assert_eq!(
        questions(&mut bench),
        [(2, "arm".to_string(), Reach::InBox)]
    );
    // A host reads why.
    let why: Vec<_> = bench.core.refused().collect();
    assert_eq!(why, [("arm", "not beside this one")]);
}

#[test]
fn without_an_answer_a_unit_is_refused() {
    let mut bench = begin();
    waits(&mut bench, 11);
    let refused = registered(&mut bench);
    assert_eq!(refused.len(), 1);
    assert_eq!(
        (refused[0].taken, refused[0].why()),
        (false, RegisterWhy::Reach)
    );
    assert!(!answers(&mut bench, 1, Ok(())), "it comes too late");
    assert_eq!(
        (seen(&mut bench), bench.core.devices().count()),
        (vec![], 0)
    );
}

#[test]
fn an_answer_holds_for_the_session_in_which_it_was_asked() {
    let mut bench = begin();
    bench.core.closed(ARM);
    bench.gather();
    arm_comes(&mut bench);
    assert!(!answers(&mut bench, 1, Ok(())));
    assert_eq!(bench.core.devices().count(), 0);
    questions(&mut bench);
    registers(&mut bench, "", Reach::ThisMachine, DeviceState::Ready);
    assert_eq!(questions(&mut bench).len(), 1);
    assert!(answers(&mut bench, 2, Ok(())));
    bench.out.clear();
    // In the next session, and after a start of the core, it is asked anew.
    for starts_anew in [false, true] {
        if starts_anew {
            bench.restart();
            bench.user(MIND, "mind");
        }
        arm_comes(&mut bench);
        seen(&mut bench);
        registers(&mut bench, "", Reach::ThisMachine, DeviceState::Ready);
        let question = questions(&mut bench)[0].0;
        assert_eq!(seen(&mut bench), []);
        assert!(answers(&mut bench, question, Ok(())));
        assert_eq!(seen(&mut bench).last(), Some(&DeviceState::Ready));
    }
}

#[test]
fn a_unit_does_not_change_where_it_acts_within_a_session() {
    for is_allowed in [false, true] {
        let mut bench = begin();
        if is_allowed {
            assert!(answers(&mut bench, 1, Ok(())));
            registers(&mut bench, "", Reach::Unspecified, DeviceState::Ready);
            registers(&mut bench, "", Reach::ThisMachine, DeviceState::Ready);
        }
        assert_ne!(bench.core.session(ARM), 0);
        registers(&mut bench, "", Reach::Elsewhere, DeviceState::Ready);
        assert_eq!(bench.core.session(ARM), 0);
        assert!(!answers(&mut bench, 1, Ok(())));
    }
}

#[test]
fn each_unit_is_asked_for_alone_and_one_that_says_nothing_acts_here() {
    let mut bench = begin();
    questions(&mut bench);
    registers(&mut bench, "other", Reach::Unspecified, DeviceState::Ready);
    let expected = [(2, "arm/other".to_string(), Reach::ThisMachine)];
    assert_eq!(questions(&mut bench), expected);
    assert!(answers(&mut bench, 2, Ok(())));
    let units: Vec<String> = bench
        .core
        .devices()
        .map(|(_, unit, _)| unit.to_string())
        .collect();
    assert_eq!(units, ["arm/other"]);
    registers(&mut bench, "Not A Name", Reach::InBox, DeviceState::Ready);
    assert_eq!(questions(&mut bench), []);
    assert_eq!(
        registered(&mut bench).last().unwrap().why(),
        RegisterWhy::Name
    );
    for _ in 0..17 {
        registers(&mut bench, "", Reach::ThisMachine, DeviceState::Ready);
    }
    assert_eq!(bench.core.session(ARM), 0, "what waits has a limit");
}

#[test]
fn what_is_allowed_and_not_right_is_not_registered() {
    let mut bench = Bench::empty(vec![]);
    arm_comes(&mut bench);
    registers(&mut bench, "", Reach::InBox, DeviceState::Ready);
    assert!(!answers(&mut bench, 1, Ok(())));
    assert_eq!(registered(&mut bench)[0].why(), RegisterWhy::Kind);
}

#[test]
fn units_that_wait_for_an_answer_count_as_units_of_the_part() {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench);
    bench.out.clear();
    let one = |number: u32| {
        W::Register(Register {
            unit: Some(Unit {
                name: format!("u{number}"),
                number,
                ..Unit::default()
            }),
            devices: vec![device(number, "left")],
            more: false,
        })
    };
    for number in 1..=40 {
        bench.say(ARM, one(number));
    }
    for (question, ..) in questions(&mut bench) {
        assert!(bench.core.may_register(question, Ok(())));
    }
    bench.gather();
    registered(&mut bench);
    for number in 41..=100 {
        bench.say(ARM, one(number));
    }
    assert_eq!(questions(&mut bench).len(), 24);
    let refused = registered(&mut bench);
    assert_eq!(refused.len(), 36);
    let too_many = |one: &Registered| !one.taken && one.why() == RegisterWhy::TooMany;
    assert!(refused.iter().all(too_many), "{refused:?}");
}

/// Where the mind is told that the arm acts.
fn acts_at(bench: &mut Bench) -> Vec<Reach> {
    let heard = bench.heard(MIND).into_iter();
    let units = heard.filter_map(|(_, word)| match word {
        W::Register(register) => register.unit,
        _ => None,
    });
    units.map(|unit| unit.reach()).collect()
}

#[test]
fn a_unit_acts_as_wide_as_it_or_the_spec_says() {
    use Reach::{Elsewhere, InBox, ThisMachine, Unspecified};
    let cases = [
        (Unspecified, Unspecified, Unspecified),
        (Unspecified, InBox, InBox),
        (Unspecified, Elsewhere, Elsewhere),
        (InBox, Unspecified, ThisMachine),
        (InBox, InBox, InBox),
        (InBox, Elsewhere, Elsewhere),
        (Elsewhere, Unspecified, ThisMachine),
        (Elsewhere, InBox, Elsewhere),
        (Elsewhere, Elsewhere, Elsewhere),
        (Elsewhere, ThisMachine, ThisMachine),
        (ThisMachine, InBox, ThisMachine),
        (ThisMachine, Elsewhere, ThisMachine),
    ];
    for asks_to_register in [false, true] {
        for (spec, says, acts) in cases {
            let mut bench = Bench::empty(vec![limb()]);
            bench.user(MIND, "mind");
            let arm = Part {
                asks_to_register,
                reach: spec,
                ..part("arm")
            };
            bench.core.opened(ARM, arm);
            bench.say(ARM, W::Hello(hello()));
            bench.heard(MIND);
            registers(&mut bench, "", says, DeviceState::Ready);
            // What it says while it waits, and later in the session, does not change it.
            registers(&mut bench, "", Unspecified, DeviceState::Ready);
            if asks_to_register {
                let asked = if acts == Unspecified {
                    ThisMachine
                } else {
                    acts
                };
                assert_eq!(questions(&mut bench), [(1, "arm".to_string(), asked)]);
                assert!(answers(&mut bench, 1, Ok(())));
            }
            for again in [says, Unspecified] {
                registers(&mut bench, "", again, DeviceState::Ready);
            }
            assert_ne!(bench.core.session(ARM), 0);
            let told = acts_at(&mut bench);
            assert_eq!(told.len(), 4);
            assert!(
                told.iter().all(|at| *at == acts),
                "{spec:?} {says:?} {told:?}"
            );
        }
    }
}
