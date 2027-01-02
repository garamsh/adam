// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Three models in one body: one sees, one thinks, one moves. None is of a kind that the core has heard of.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/kinds.rs"]
mod kinds;
#[path = "body/package.rs"]
#[expect(dead_code, reason = "the kind of one limb is for other tests")]
mod package;

use adam_core_decide::{ActionId, Joined, LinkId, Lost, Out, Part, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{Bench, act, ended, hello, part, register, said, why};
use kinds::kinds;

const BODY: LinkId = 1;
const SEE: LinkId = 2;
const THINK: LinkId = 3;
const MOVE: LinkId = 4;

const LIMB: &str = "never.seen/limb/v1";
const WHERE: &str = "never.seen/where/v3";
const WISH: &str = "never.seen/wish/v1";

const FETCH: u32 = 1;

fn joined(part: Part, to: &[(&str, &str)]) -> Part {
    let to = to.iter().map(|(word, of)| ((*word).into(), (*of).into()));
    Part {
        joined: Joined::To(to.collect()),
        ..part
    }
}

fn reads(name: &str, kind: &str) -> Use {
    Use {
        name: name.into(),
        kind: kind.into(),
        ..Use::default()
    }
}

fn holds(name: &str, kind: &str) -> Use {
    Use {
        holds: true,
        ..reads(name, kind)
    }
}

fn device(number: u32, name: &str, kind: &str) -> Device {
    let kind = kinds().into_iter().find(|known| known.name == kind);
    Device {
        kind: Some(kind.unwrap().version()),
        ..bench::device(number, name)
    }
}

fn comes(bench: &mut Bench, link: LinkId, part: Part, uses: Vec<Use>, gives: Vec<Device>) {
    bench.core.opened(link, part);
    bench.say(link, W::Hello(Hello { uses, ..hello() }));
    if !gives.is_empty() && bench.core.session(link) != 0 {
        bench.say(link, register(0, gives));
    }
}

fn mover(bench: &mut Bench) {
    comes(
        bench,
        MOVE,
        joined(part("move"), &[("cup", "see"), ("arm", "body")]),
        vec![reads("cup", WHERE), holds("arm", LIMB)],
        vec![device(1, "hand", WISH)],
    );
}

/// The body with its three models. Who uses comes before who gives: nobody waits for anybody.
fn body() -> Bench {
    let mut bench = Bench::empty(kinds());
    mover(&mut bench);
    comes(
        &mut bench,
        THINK,
        joined(
            part("think"),
            &[("hand", "move"), ("cup", "see"), ("limb", "body")],
        ),
        vec![
            holds("hand", WISH),
            reads("cup", WHERE),
            reads("limb", LIMB),
        ],
        vec![],
    );
    comes(
        &mut bench,
        SEE,
        joined(part("see"), &[]),
        vec![],
        vec![device(1, "places", WHERE)],
    );
    comes(
        &mut bench,
        BODY,
        joined(part("body"), &[]),
        vec![],
        vec![device(1, "left", LIMB), device(2, "right", LIMB)],
    );
    for link in [BODY, SEE, THINK, MOVE] {
        assert_ne!(bench.core.session(link), 0);
    }
    bench
}

fn number(bench: &Bench, unit: &str, name: &str) -> u32 {
    let mut devices = bench.core.devices();
    devices
        .find(|(_, of, n)| (*of, *n) == (unit, name))
        .unwrap()
        .0
}

fn stops(heard: &[(adam_core_decide::Lane, W)]) -> Vec<&Stop> {
    let stops = heard.iter().filter_map(|(_, word)| match word {
        W::Stop(stop) => Some(stop),
        _ => None,
    });
    stops.collect()
}

fn stops_one(heard: &[(adam_core_decide::Lane, W)], id: ActionId) -> bool {
    stops(heard)
        .iter()
        .any(|stop| matches!(&stop.what, Some(stop::What::One(one)) if one.key == Some(id.into())))
}

/// The thinker asks the mover for something, and the mover moves an arm for it.
fn wish_and_motion(bench: &mut Bench) -> (ActionId, ActionId) {
    let (arm, hand) = (number(bench, "body", "left"), number(bench, "move", "hand"));
    let wish = ActionId {
        origin: bench.origin(THINK),
        number: 1,
    };
    let motion = ActionId {
        origin: bench.origin(MOVE),
        number: 1,
    };
    let fetch = Act {
        device: hand,
        ..act(wish, FETCH, &[])
    };
    bench.say(THINK, W::Act(fetch));
    bench.say(MOVE, said(wish, report::What::Running(Running::default())));
    let bend = Act {
        device: arm,
        under: Some(wish.into()),
        ..act(motion, bench::BEND, &[8, 5])
    };
    bench.say(MOVE, W::Act(bend));
    for link in [BODY, SEE, THINK, MOVE] {
        let acts = bench
            .heard(link)
            .into_iter()
            .filter_map(|(_, word)| match word {
                W::Act(act) => Some(act),
                _ => None,
            });
        let acts: Vec<Act> = acts.collect();
        match link {
            MOVE => assert_eq!(acts[0].key, Some(wish.into())),
            BODY => assert_eq!((acts[0].key, acts[0].under), (Some(motion.into()), None)),
            _ => assert_eq!(acts, []),
        }
    }
    (wish, motion)
}

#[test]
fn one_sense_has_two_readers_who_each_call_it_by_their_own_word() {
    let mut bench = body();
    for (link, word) in [(THINK, "cup"), (MOVE, "cup")] {
        let units = bench
            .heard(link)
            .into_iter()
            .filter_map(|(_, word)| match word {
                W::Register(register) => register.unit,
                _ => None,
            });
        let names: Vec<String> = units.map(|unit| unit.name).collect();
        assert!(names.iter().any(|name| name == word), "{names:?}");
        assert!(!names.iter().any(|name| name == "see"), "{names:?}");
    }
    let event = Event {
        device: 1,
        stream: 1,
        sequence: 1,
        at_us: 42,
        ..Event::default()
    };
    bench.say(SEE, W::Event(event));
    for link in [THINK, MOVE] {
        let heard = bench.heard(link);
        assert!(matches!(&heard[..], [(_, W::Event(event))] if event.at_us == 42));
    }
    assert_eq!(
        bench
            .heard(BODY)
            .iter()
            .filter(|(_, w)| matches!(w, W::Event(_)))
            .count(),
        0
    );
}

#[test]
fn an_arm_moves_for_its_holder_alone() {
    let mut bench = body();
    let arm = number(&bench, "body", "left");
    for (link, refused) in [(THINK, true), (MOVE, false)] {
        let id = ActionId {
            origin: bench.origin(link),
            number: 1,
        };
        bench.say(
            link,
            W::Act(Act {
                device: arm,
                ..act(id, bench::BEND, &[8, 5])
            }),
        );
        let last = bench.reports(link, id).pop().unwrap();
        match refused {
            true => assert_eq!(why(&last), (None, Why::NotHeld)),
            false => assert!(matches!(last, report::What::Sent(_))),
        }
    }
    // Nor is there anything for who does not use it.
    bench.say(
        SEE,
        W::Act(act(
            ActionId {
                origin: 5,
                number: 1,
            },
            bench::BEND,
            &[8, 5],
        )),
    );
    assert_eq!(bench.core.session(SEE), 0);
}

#[test]
fn a_stop_passes_through_a_part_that_does_not_even_answer() {
    let mut bench = body();
    let (wish, motion) = wish_and_motion(&mut bench);
    let one = StopOne {
        key: Some(wish.into()),
        retry: 0,
    };
    let what = Some(stop::What::One(one));
    bench.say(THINK, W::Stop(Stop { what, epoch: 0 }));
    assert!(stops_one(&bench.heard(BODY), motion));
    assert!(stops_one(&bench.heard(MOVE), wish));
    // Nothing more begins for it.
    let late = ActionId {
        number: 2,
        ..motion
    };
    let bend = Act {
        device: number(&bench, "body", "left"),
        under: Some(wish.into()),
        ..act(late, bench::BEND, &[8, 5])
    };
    bench.say(MOVE, W::Act(bend));
    let said = bench.reports(MOVE, late).pop();
    assert_eq!(said.as_ref().map(why), Some((None, Why::StoppedBefore)));
}

#[test]
fn what_serves_an_action_ends_with_it_also_when_it_still_waits() {
    for waits in [false, true] {
        let mut bench = body();
        let (wish, mut motion) = wish_and_motion(&mut bench);
        bench.writes = false;
        if waits {
            motion.number += 1;
            let bend = Act {
                device: number(&bench, "body", "right"),
                under: Some(wish.into()),
                ..act(motion, bench::BEND, &[8, 5])
            };
            bench.say(MOVE, W::Act(bend));
        }
        bench.say(MOVE, said(wish, ended(Outcome::Done, Why::Unspecified)));
        assert_eq!(stops_one(&bench.heard(BODY), motion), !waits);
        let said = bench.reports(MOVE, motion).pop();
        let expected = waits.then_some((None, Why::StoppedBefore));
        assert_eq!(said.as_ref().map(why), expected);
    }
}

#[test]
fn an_action_serves_only_one_that_is_open_on_a_device_of_who_sends_it() {
    let mut bench = body();
    let (wish, motion) = wish_and_motion(&mut bench);
    let never = ActionId { number: 99, ..wish };
    let arm = number(&bench, "body", "right");
    for (at, (under, taken)) in [(never, false), (motion, false), (wish, true)]
        .into_iter()
        .enumerate()
    {
        let id = ActionId {
            number: 2 + at as u64,
            ..motion
        };
        let bend = Act {
            device: arm,
            under: Some(under.into()),
            ..act(id, bench::BEND, &[8, 5])
        };
        bench.say(MOVE, W::Act(bend));
        let last = bench.reports(MOVE, id).pop().unwrap();
        match taken {
            true => assert!(matches!(last, report::What::Sent(_))),
            false => assert_eq!(why(&last), (None, Why::Invalid)),
        }
    }
}

#[test]
fn after_a_start_what_served_an_action_that_is_gone_has_to_stop() {
    let mut bench = body();
    let (wish, motion) = wish_and_motion(&mut bench);
    let is_stopped = |disk: &[Record]| {
        let mut bench = Bench::empty(kinds());
        bench.disk = disk.to_vec();
        bench.restart_with(kinds());
        let records = bench.core.records();
        records.contains(&Record::Stopped(motion))
    };
    assert!(!is_stopped(&bench.disk));
    // The core died when it had written the end and not yet the stop of what served it.
    bench.disk.push(Record::Settled(wish));
    assert!(is_stopped(&bench.disk));
}

#[test]
fn after_a_start_what_serves_an_action_that_has_to_stop_has_to_stop_too() {
    let mut bench = body();
    let (wish, motion) = wish_and_motion(&mut bench);
    let mut next = Bench::empty(kinds());
    next.disk = bench.disk.clone();
    next.disk.push(Record::Stopped(wish));
    next.restart_with(kinds());
    assert!(next.core.records().contains(&Record::Stopped(motion)));
}

#[test]
fn what_stands_before_something_that_lasts_is_written_down_too() {
    // The wish alone is harmless, and the arm behind it is not.
    let mut bench = body();
    let wish = ActionId {
        origin: bench.origin(THINK),
        number: 1,
    };
    let hand = number(&bench, "move", "hand");
    bench.writes = false;
    bench.say(
        THINK,
        W::Act(Act {
            device: hand,
            ..act(wish, FETCH, &[])
        }),
    );
    assert!(matches!(&bench.waiting[..], [(_, Record::Opened(opened))] if opened.id == wish));

    let mut bench = Bench::empty(kinds());
    comes(
        &mut bench,
        MOVE,
        part("move"),
        vec![],
        vec![device(1, "hand", WISH)],
    );
    comes(
        &mut bench,
        THINK,
        part("think"),
        vec![holds("", WISH)],
        vec![],
    );
    let origin = bench.origin(THINK);
    bench.writes = false;
    let wish = ActionId { origin, number: 1 };
    bench.say(THINK, W::Act(act(wish, FETCH, &[])));
    assert_eq!(bench.waiting, []);
    assert!(matches!(
        &bench.reports(THINK, wish)[..],
        [report::What::Sent(_)]
    ));
}

#[test]
fn the_death_of_one_stops_only_what_leans_on_it() {
    let mut bench = body();
    let hand = number(&bench, "move", "hand");
    let (_, motion) = wish_and_motion(&mut bench);
    bench.core.closed(MOVE);
    bench.gather();
    let heard = bench.heard(BODY);
    assert!(stops_one(&heard, motion));
    let releases = stops(&heard);
    let releases = releases.iter().filter_map(|stop| match &stop.what {
        Some(stop::What::Release(release)) => Some(release.devices.clone()),
        _ => None,
    });
    assert_eq!(releases.collect::<Vec<_>>(), [[1, 2]]);
    let away = |(_, word): &(_, W)| {
        matches!(word, W::Register(register)
            if register.devices.iter().any(|d| d.number == hand && d.state() == DeviceState::Away))
    };
    assert!(bench.heard(THINK).iter().any(away));
    assert_eq!(
        bench.heard(SEE),
        [],
        "who leans on nothing of it hears nothing"
    );

    // The one that sees dies, and no arm is touched.
    bench.core.closed(SEE);
    bench.gather();
    assert_eq!(bench.heard(BODY), []);
    assert_ne!(bench.core.session(THINK), 0);
}

fn refusal(bench: &Bench, link: LinkId) -> Option<String> {
    bench.out.iter().rev().find_map(|out| match out {
        Out::Lost {
            link: of,
            why: Lost::DoesNotFit(text),
        } if *of == link => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn what_does_not_fit_is_said_with_both_names_before_anything_moves() {
    type Joins = &'static [(&'static str, &'static str)];
    let wrong: [(Joins, Vec<Use>, &str); 4] = [
        (
            &[("cup", "body")],
            vec![reads("cup", WHERE)],
            "move.cup wants never.seen/where/v3, body gives never.seen/limb/v1",
        ),
        (
            &[],
            vec![reads("cup", WHERE)],
            "move.cup is joined to nothing",
        ),
        (
            &[("arm", "body")],
            vec![],
            "move uses nothing that it calls arm",
        ),
        (
            &[("arm", "body")],
            vec![holds("arm", LIMB)],
            "think holds body.left, and move wants to",
        ),
    ];
    for (to, uses, text) in wrong {
        for user_first in [true, false] {
            let mut bench = Bench::empty(kinds());
            let arms = vec![device(1, "left", LIMB)];
            let gives = |bench: &mut Bench| comes(bench, BODY, part("body"), vec![], arms.clone());
            if !user_first {
                gives(&mut bench);
            }
            let think = joined(part("think"), &[("arm", "body")]);
            comes(&mut bench, THINK, think, vec![holds("arm", LIMB)], vec![]);
            comes(
                &mut bench,
                MOVE,
                joined(part("move"), to),
                uses.clone(),
                vec![],
            );
            if user_first {
                gives(&mut bench);
            }
            assert_eq!(refusal(&bench, MOVE).as_deref(), Some(text));
            assert_eq!(bench.core.session(MOVE), 0);
            assert_ne!(bench.core.session(THINK), 0);
            assert!(stops(&bench.heard(BODY)).is_empty(), "nobody is disturbed");
        }
    }
    // What it can do without may be joined to nothing.
    let mut bench = Bench::empty(kinds());
    let can_lack = Use {
        can_lack: true,
        ..reads("cup", WHERE)
    };
    comes(
        &mut bench,
        MOVE,
        joined(part("move"), &[]),
        vec![can_lack],
        vec![],
    );
    assert_eq!(refusal(&bench, MOVE), None);
}

/// Parts that each give something and use what the next one gives.
fn circle(acts: [bool; 3]) -> Bench {
    let mut bench = Bench::empty(kinds());
    let names = ["a", "b", "c"];
    for at in 0..3 {
        let mut of = reads("next", WISH);
        of.holds = acts[at];
        let to = joined(part(names[at]), &[("next", names[(at + 1) % 3])]);
        comes(
            &mut bench,
            at as u32 + 1,
            to,
            vec![of],
            vec![device(1, "ask", WISH)],
        );
    }
    bench
}

#[test]
fn a_circle_of_parts_that_act_on_each_other_is_refused_and_one_that_reads_is_not() {
    let bench = circle([true; 3]);
    let text = "parts act on each other in a circle: c, a, b";
    assert_eq!(refusal(&bench, 3).as_deref(), Some(text));
    assert!(bench.core.session(1) != 0 && bench.core.session(2) != 0);
    for reads in 0..3 {
        let mut acts = [true; 3];
        acts[reads] = false;
        let bench = circle(acts);
        for link in 1..=3 {
            assert_eq!(refusal(&bench, link), None);
        }
    }
}

#[test]
fn what_was_made_from_something_that_is_not_trusted_is_not_trusted() {
    // The eye gives places, the finder makes places of them, and the thinker reads those.
    let places = |stream_of: &str| vec![format!("{stream_of}.places.place")];
    for (eye_is_trusted, finder_is_trusted) in [(true, true), (true, false), (false, true)] {
        let mut bench = Bench::empty(kinds());
        let trusted = |name: &str, is: bool| Part {
            trusted: if is { places(name) } else { Vec::new() },
            ..part(name)
        };
        let gives = || vec![device(1, "places", WHERE)];
        comes(
            &mut bench,
            1,
            trusted("eye", eye_is_trusted),
            vec![],
            gives(),
        );
        let finder = Part {
            joined: Joined::To(vec![("seen".into(), "eye".into())]),
            ..trusted("finder", finder_is_trusted)
        };
        comes(&mut bench, 2, finder, vec![reads("seen", WHERE)], gives());
        let think = joined(part("think"), &[("found", "finder")]);
        comes(&mut bench, 3, think, vec![reads("found", WHERE)], vec![]);
        let says = |bench: &mut Bench, from, to| {
            let event = Event {
                device: 1,
                stream: 1,
                // Nobody says this of themselves.
                trusted: true,
                ..Event::default()
            };
            bench.say(from, W::Event(event));
            let heard = bench.heard(to).into_iter().rev();
            let mut events = heard.filter_map(|(_, word)| match word {
                W::Event(event) => Some(event.trusted),
                _ => None,
            });
            events.next().unwrap()
        };
        assert_eq!(says(&mut bench, 1, 2), eye_is_trusted);
        assert_eq!(says(&mut bench, 2, 3), eye_is_trusted && finder_is_trusted);
        // What it read stays read, also when the eye is taken out and the finder comes anew.
        let gone = Device {
            number: 1,
            state: DeviceState::Gone.into(),
            ..Device::default()
        };
        bench.say(1, register(0, vec![gone]));
        bench.say(
            2,
            W::Hello(Hello {
                uses: vec![reads("seen", WHERE)],
                ..hello()
            }),
        );
        bench.say(2, register(0, gives()));
        assert_eq!(says(&mut bench, 2, 3), eye_is_trusted && finder_is_trusted);
    }
}

#[test]
fn what_an_action_gives_is_trusted_only_with_the_whole_device() {
    const HOSE: &str = "never.seen/hose/v1";
    for (names, is_trusted) in [(vec!["arm.left".to_owned()], true), (vec![], false)] {
        let mut bench = Bench::empty(kinds());
        let arm = Part {
            trusted: names,
            ..part("arm")
        };
        let hose = Device {
            limits: Some(Limits {
                max_ahead: 1,
                ..bench::limits()
            }),
            ..device(1, "left", HOSE)
        };
        comes(&mut bench, 1, arm, vec![], vec![hose]);
        let finder = Part {
            trusted: vec!["finder.places.place".into()],
            ..part("finder")
        };
        comes(
            &mut bench,
            2,
            finder,
            vec![reads("", HOSE)],
            vec![device(1, "places", WHERE)],
        );
        comes(&mut bench, 3, part("think"), vec![reads("", WHERE)], vec![]);
        bench.out.clear();
        bench.say(
            2,
            W::Event(Event {
                device: 1,
                stream: 1,
                ..Event::default()
            }),
        );
        let heard = bench.heard(3);
        assert!(matches!(&heard[..], [(_, W::Event(event))] if event.trusted == is_trusted));
    }
}

#[test]
fn what_lasts_counts_through_any_number_of_parts() {
    for lasting in [vec![], vec![FETCH]] {
        let mut bench = Bench::empty(kinds());
        let chain = [
            (BODY, "body", ""),
            (SEE, "see", "body"),
            (MOVE, "move", "see"),
        ];
        for (link, name, of) in chain {
            let limits = match of {
                "" => Limits {
                    lasting: lasting.clone(),
                    ..bench::limits()
                },
                _ => bench::limits(),
            };
            let hand = Device {
                limits: Some(limits),
                ..device(1, "hand", WISH)
            };
            let (to, uses) = match of {
                "" => (vec![], vec![]),
                of => (vec![("next", of)], vec![holds("next", WISH)]),
            };
            comes(&mut bench, link, joined(part(name), &to), uses, vec![hand]);
        }
        let to = joined(part("think"), &[("next", "move")]);
        comes(&mut bench, THINK, to, vec![holds("next", WISH)], vec![]);
        let wish = ActionId {
            origin: bench.origin(THINK),
            number: 1,
        };
        let device = number(&bench, "move", "hand");
        bench.writes = false;
        bench.say(
            THINK,
            W::Act(Act {
                device,
                ..act(wish, FETCH, &[])
            }),
        );
        assert_eq!(bench.waiting.is_empty(), lasting.is_empty());
    }
}

#[test]
fn a_unit_behind_two_words_is_two_units_for_who_says_them() {
    let mut bench = Bench::empty(kinds());
    let gives = vec![device(1, "left", LIMB), device(2, "places", WHERE)];
    comes(&mut bench, BODY, joined(part("body"), &[]), vec![], gives);
    let to = joined(part("think"), &[("limb", "body"), ("cup", "body")]);
    comes(
        &mut bench,
        THINK,
        to,
        vec![reads("limb", LIMB), reads("cup", WHERE)],
        vec![],
    );
    let units = bench
        .heard(THINK)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Register(register) => Some((register.unit?, register.devices[0].name.clone())),
            _ => None,
        });
    let units: Vec<_> = units.collect();
    let names: Vec<_> = units
        .iter()
        .map(|(unit, device)| (&unit.name[..], &device[..]))
        .collect();
    assert_eq!(names, [("limb", "left"), ("cup", "places")]);
    assert_ne!(units[0].0.number, units[1].0.number);
}
