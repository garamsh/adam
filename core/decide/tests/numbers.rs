// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! A key stands for one action for good: nothing else starts under it, and who forgot its numbers is told where to go
//! on.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use std::collections::BTreeSet;

use adam_core_decide::{ActionId, Joined, Part, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{
    ARM, BEND, Bench, DIG, FEEL, GROW, MIND, OTHER, act, device, ended, hello, limb, part,
    register, said, why,
};

/// A mind comes that holds the arm. What it heard at the end, if it remembers.
fn mind_comes(bench: &mut Bench, remembers: bool) -> Option<Ready> {
    let mind = Part {
        remembers,
        ..part("mind")
    };
    bench.core.opened(MIND, mind);
    let uses = vec![Use {
        kind: limb().name,
        holds: true,
        ..Use::default()
    }];
    let memory = remembers.then(|| Addition::Memory.into());
    let hello = Hello {
        can: memory.into_iter().collect(),
        uses,
        max_word: 8_192,
        ..hello()
    };
    bench.say(MIND, W::Hello(hello));
    let_go(bench);
    bench.out.iter().rev().find_map(|out| match out {
        adam_core_decide::Out::Send {
            link: MIND, words, ..
        } => words.iter().find_map(|word| match &word.word {
            Some(W::Ready(ready)) => Some(ready.clone()),
            _ => None,
        }),
        _ => None,
    })
}

/// The arm answers each stop of a holder, so that its device is free.
fn let_go(bench: &mut Bench) {
    for (_, word) in bench.heard(ARM) {
        if let W::Stop(stop) = word
            && stop.epoch > 0
        {
            bench.say(ARM, bench::stopped(stop.epoch));
        }
    }
}

fn arm_comes(bench: &mut Bench) {
    let mut marks = bench.disk.iter().filter_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    let mark = marks.next_back().unwrap_or_default();
    bench.join(ARM, "arm");
    let mut devices = vec![device(7, "left")];
    devices.push(device(8, "right"));
    bench.say(ARM, register(mark, devices));
    let_go(bench);
}

fn begin(remembers: bool) -> (Bench, ActionId) {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench);
    mind_comes(&mut bench, remembers);
    let origin = bench.origin(MIND);
    bench.out.clear();
    (bench, ActionId { origin, number: 1 })
}

/// Keys of what the arm was asked to do since this was asked last.
fn acts(bench: &mut Bench) -> Vec<Key> {
    let heard = bench.heard(ARM).into_iter();
    let keys = heard.filter_map(|(_, word)| match word {
        W::Act(act) => act.key,
        _ => None,
    });
    keys.collect()
}

/// What is told when this is asked for.
fn told(bench: &mut Bench, asks: Act) -> (Option<Outcome>, Why) {
    let id = asks.key.unwrap().into();
    bench.say(MIND, W::Act(asks));
    let told = bench.reports(MIND, id).pop().unwrap();
    match told {
        report::What::Sent(_) | report::What::Running(_) => (None, Why::Unspecified),
        end => why(&end),
    }
}

/// The same key with each thing changed for which it stands.
fn others(id: ActionId) -> [Act; 3] {
    let same = act(id, GROW, &[10, 1, b'a']);
    [
        Act {
            device: 2,
            ..same.clone()
        },
        act(id, DIG, &[10, 1, b'a']),
        act(id, GROW, &[10, 1, b'b']),
    ]
}

const USED: (Option<Outcome>, Why) = (None, Why::KeyUsed);

#[test]
fn nothing_else_starts_under_a_key_and_nothing_is_said_of_what_has_it() {
    for (remembers, never_started) in [(true, false), (true, true), (false, false), (false, true)] {
        let case = format!("remembers {remembers}, never started {never_started}");
        let (mut bench, id) = begin(remembers);
        let same = act(id, GROW, &[10, 1, b'a']);
        bench.say(MIND, W::Act(same.clone()));
        assert_eq!(acts(&mut bench), [id.into()], "{case}");
        for other in others(id) {
            assert_eq!(told(&mut bench, other), USED, "{case}: it is open");
        }
        // What it was decided from is no part of it.
        let later = Act {
            seen_us: 1,
            ..same.clone()
        };
        assert_eq!(told(&mut bench, later), (None, Why::Unspecified), "{case}");
        let end = match never_started {
            true => report::What::NotStarted(NotStarted {
                why: Why::NotArmed.into(),
                ..NotStarted::default()
            }),
            false => ended(Outcome::Done, Why::Unspecified),
        };
        bench.say(ARM, said(id, end));
        assert_eq!(bench.core.open().count(), 0, "{case}");
        bench.out.clear();
        for starts_anew in [false, true] {
            if starts_anew {
                if !remembers {
                    // Its actions have another origin from now on.
                    continue;
                }
                bench.restart();
                arm_comes(&mut bench);
                mind_comes(&mut bench, true);
                bench.out.clear();
            }
            for other in others(id) {
                let expected = match remembers || never_started {
                    true => USED,
                    // Nothing is kept of it, so there is nothing to compare.
                    false => (Some(Outcome::Unspecified), Why::NoMemory),
                };
                assert_eq!(told(&mut bench, other), expected, "{case}: it is over");
            }
            assert_eq!(acts(&mut bench), [], "{case}");
        }
        let answer = told(&mut bench, same);
        match (never_started, remembers) {
            (true, _) => assert_eq!(acts(&mut bench), [id.into()], "{case}: it goes again"),
            (false, true) => assert_eq!(answer.0, Some(Outcome::Done), "{case}"),
            (false, false) => assert_eq!(answer.1, Why::NoMemory, "{case}"),
        }
    }
}

#[test]
fn a_key_is_known_after_a_start_of_the_core_while_it_is_open_and_when_its_end_is_settled() {
    for settles in [false, true] {
        let (mut bench, id) = begin(true);
        bench.say(MIND, W::Act(act(id, GROW, &[10, 1, b'a'])));
        if settles {
            bench.say(
                ARM,
                said(id, report::What::NotStarted(NotStarted::default())),
            );
        }
        bench.restart();
        arm_comes(&mut bench);
        mind_comes(&mut bench, true);
        if settles {
            bench.say(
                MIND,
                W::Keep(Keep {
                    number: 1,
                    settles: vec![id.into()],
                    ..Keep::default()
                }),
            );
        }
        bench.out.clear();
        for other in others(id) {
            assert_eq!(told(&mut bench, other), USED, "settles {settles}");
        }
        let same = told(&mut bench, act(id, GROW, &[10, 1, b'a']));
        assert_eq!(same, (None, Why::Unspecified), "settles {settles}");
    }
}

#[test]
fn what_was_refused_for_want_of_its_device_can_be_sent_to_one_that_is_there() {
    let (mut bench, id) = begin(true);
    let nowhere = Act {
        device: 9,
        ..act(id, BEND, &[8, 5])
    };
    assert_eq!(told(&mut bench, nowhere), (None, Why::NoDevice));
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    assert_eq!(acts(&mut bench), [id.into()]);
}

#[test]
fn a_key_refused_for_a_device_that_the_part_does_not_use_is_free() {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench);
    // The devices 1 and 2 are the arm's, and 3 is the leg's, which the mind is not joined to.
    bench.join(OTHER, "leg");
    bench.say(OTHER, register(0, vec![device(7, "left")]));
    let mind = Part {
        joined: Joined::To(vec![("hand".into(), "arm".into())]),
        ..part("mind")
    };
    bench.core.opened(MIND, mind);
    let uses = vec![Use {
        kind: limb().name,
        holds: true,
        ..Use::default()
    }];
    bench.say(MIND, W::Hello(Hello { uses, ..hello() }));
    let_go(&mut bench);
    let id = ActionId {
        origin: bench.origin(MIND),
        number: 1,
    };
    bench.out.clear();
    let unused = Act {
        device: 3,
        ..act(id, BEND, &[8, 5])
    };
    assert_eq!(told(&mut bench, unused), (None, Why::NoDevice));
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    assert_eq!(acts(&mut bench), [id.into()]);
}

#[test]
fn who_forgot_its_numbers_is_told_the_next_also_after_actions_without_a_record() {
    let (mut bench, id) = begin(true);
    for (number, kind) in [(1, GROW), (2, FEEL), (3, FEEL), (4, 99)] {
        let id = ActionId { number, ..id };
        bench.say(MIND, W::Act(act(id, kind, &[])));
        bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    }
    let opened = |record: &&Record| matches!(record, Record::Opened(_));
    assert_eq!(bench.disk.iter().filter(opened).count(), 1);
    bench.core.closed(MIND);
    bench.out.clear();
    assert_eq!(mind_comes(&mut bench, true).unwrap().next_action, 5);
    // An old number starts nothing.
    acts(&mut bench);
    bench.say(MIND, W::Act(act(ActionId { number: 3, ..id }, GROW, &[])));
    assert_eq!(acts(&mut bench), []);
}

#[test]
fn a_number_has_a_limit_and_who_goes_beyond_it_loses_its_session() {
    let (mut bench, id) = begin(true);
    let highest = ActionId {
        number: (1 << 63) - 1,
        ..id
    };
    bench.say(MIND, W::Act(act(highest, GROW, &[])));
    assert_eq!(acts(&mut bench), [highest.into()]);
    let beyond = ActionId {
        number: 1 << 63,
        ..id
    };
    bench.say(MIND, W::Act(act(beyond, GROW, &[])));
    assert_eq!(acts(&mut bench), []);
    assert_eq!(bench.core.session(MIND), 0);
}

/// A mind that remembers nothing itself, and a core that is killed again and again, often before the disk has all.
#[test]
fn no_number_goes_to_a_device_twice_wherever_the_core_is_killed() {
    let (mut bench, id) = begin(true);
    let mut went = BTreeSet::new();
    let mut next = 1;
    let mut without_record = 0;
    for life in 0..400_u64 {
        // Now and then more than go without a record.
        let many = if life % 40 == 7 { 1_500 } else { life * 7 % 13 };
        for step in 0..many {
            bench.writes = many == 1_500 || (life + step) % 5 != 0;
            let id = ActionId { number: next, ..id };
            let kind = if step == 3 && life % 3 == 0 {
                GROW
            } else {
                FEEL
            };
            let on_disk = bench.disk.len();
            bench.say(MIND, W::Act(act(id, kind, &[])));
            next += 1;
            for key in acts(&mut bench) {
                assert!(
                    went.insert(key.number),
                    "life {life}: {} came twice",
                    key.number
                );
                without_record += u32::from(bench.disk.len() == on_disk);
                if many == 1_500 || (life + step) % 11 != 0 {
                    let over = ended(Outcome::Done, Why::Unspecified);
                    bench.say(ARM, said(key.into(), over));
                }
            }
            if bench.writes {
                bench.write();
                bench.gather();
            }
        }
        bench.restart();
        bench.writes = true;
        arm_comes(&mut bench);
        next = mind_comes(&mut bench, true).unwrap().next_action;
        assert_eq!(bench.origin(MIND), id.origin);
        assert!(went.last().is_none_or(|last| *last < next), "life {life}");
        // What is still open of before is over.
        for open in bench.core.open().collect::<Vec<_>>() {
            bench.say(ARM, said(open, ended(Outcome::Done, Why::Unspecified)));
        }
        bench.out.clear();
    }
    assert!(
        went.len() > 8_000 && without_record > 7_500,
        "{} {without_record}",
        went.len()
    );
}
