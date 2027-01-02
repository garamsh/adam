// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! What is sent, what is written before it, and what is told of it.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{ActionId, Lane, Lost, Opened, Out, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::*;

/// A bench and the name of the next action of the mind.
fn begin() -> (Bench, ActionId) {
    let mut bench = Bench::new();
    bench.user_says_hello(MIND, true);
    // The device says that it has let go of the mind that was there before.
    let stop = bench
        .heard(ARM)
        .into_iter()
        .find_map(|(_, word)| match word {
            W::Stop(stop) => Some(stop.epoch),
            _ => None,
        });
    let stopped = Stopped {
        epoch: stop.unwrap(),
        ..Stopped::default()
    };
    bench.say(ARM, W::Stopped(stopped));
    let origin = bench.origin(MIND);
    bench.out.clear();
    (bench, ActionId { origin, number: 1 })
}

fn next(id: ActionId) -> ActionId {
    ActionId {
        number: id.number + 1,
        ..id
    }
}

fn acts(bench: &mut Bench) -> Vec<Act> {
    let acts = bench
        .heard(ARM)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Act(act) => Some(act),
            _ => None,
        });
    acts.collect()
}

/// The arm comes back with this mark.
fn back(bench: &mut Bench, mark: u64, state: DeviceState) {
    bench.join(ARM, "arm");
    let device = Device {
        state: state.into(),
        ..device(7, "left")
    };
    bench.say(ARM, register(mark, vec![device]));
}

fn mark(bench: &Bench) -> u64 {
    let marks = bench.disk.iter().rev().find_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    marks.unwrap()
}

#[test]
fn what_may_not_be_done_twice_is_written_before_it_is_sent() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    let [(ticket, Record::Opened(opened))] = &bench.waiting[..] else {
        panic!("nothing is written")
    };
    assert_eq!((opened.id, opened.device.as_str()), (id, "left"));
    let ticket = *ticket;
    assert_eq!(acts(&mut bench), []);
    bench.core.written(ticket);
    bench.gather();
    let [act] = &acts(&mut bench)[..] else {
        panic!("not sent")
    };
    assert_eq!((act.device, act.key, act.retry), (7, Some(id.into()), 0));
    assert_eq!(act.arguments, [8, 5]);
}

#[test]
fn what_changes_nothing_waits_for_no_disk_but_goes_behind_what_came_before() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, FEEL, &[])));
    assert_eq!(bench.waiting, []);
    assert_eq!(acts(&mut bench).len(), 1);
    bench.say(MIND, W::Act(act(next(id), BEND, &[8, 5])));
    bench.say(MIND, W::Act(act(next(next(id)), FEEL, &[])));
    assert_eq!(acts(&mut bench), []);
    bench.write();
    bench.gather();
    let kinds: Vec<u32> = acts(&mut bench).iter().map(|act| act.r#type).collect();
    assert_eq!(kinds, [BEND, FEEL]);
}

#[test]
fn what_the_disk_does_not_take_is_not_started() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    let (ticket, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record);
    bench.gather();
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::NoRoom));
    assert_eq!(acts(&mut bench), []);
}

#[test]
fn the_end_is_told_and_the_thing_forgets_it_once_that_is_on_the_disk() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    bench.heard(ARM);
    bench.writes = false;
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    let reports = bench.reports(MIND, id);
    assert!(matches!(
        &reports[..],
        [
            report::What::Sent(_),
            report::What::Running(_),
            report::What::Ended(_)
        ]
    ));
    // The same once more changes nothing.
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert_eq!(bench.heard(ARM), []);
    assert_eq!(bench.reports(MIND, id), []);
    bench.write();
    bench.gather();
    assert!(
        matches!(&bench.heard(ARM)[..], [(Lane::Sure, W::Settle(settle))] if settle.keys == [id.into()])
    );
    assert_eq!(bench.core.open().count(), 0);
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert!(
        matches!(&bench.heard(ARM)[..], [(_, W::Settle(_))]),
        "it is told again"
    );
}

#[test]
fn what_cannot_be_done_is_refused_with_the_reason() {
    let text = |letters: usize| [vec![10, letters as u8], vec![b'a'; letters]].concat();
    let cases: Vec<(&str, Act, Why)> = {
        let id = ActionId::default();
        let good = || act(id, BEND, &[8, 5]);
        vec![
            (
                "a device that is not there",
                Act {
                    device: 9,
                    ..good()
                },
                Why::NoDevice,
            ),
            (
                "no such action",
                Act {
                    r#type: 9,
                    ..good()
                },
                Why::NoType,
            ),
            ("an old epoch", Act { epoch: 0, ..good() }, Why::OldEpoch),
            (
                "out of range",
                Act {
                    arguments: vec![8, 91],
                    ..good()
                },
                Why::Invalid,
            ),
            (
                "a field that is not known",
                Act {
                    arguments: vec![8, 5, 16, 1],
                    ..good()
                },
                Why::Invalid,
            ),
            (
                "too large",
                Act {
                    arguments: text(63),
                    ..act(id, GROW, &[])
                },
                Why::TooLarge,
            ),
            ("decided from nothing", act(id, CATCH, &[]), Why::Invalid),
            (
                "decided from what is to come",
                Act {
                    seen_us: 1 << 40,
                    ..act(id, CATCH, &[])
                },
                Why::Invalid,
            ),
            (
                "too late",
                Act {
                    start_before_us: 1,
                    ..act(id, FEEL, &[])
                },
                Why::Late,
            ),
            (
                "under another",
                Act {
                    under: Some(Key::default()),
                    ..good()
                },
                Why::Invalid,
            ),
        ]
    };
    for (what, act, expected) in cases {
        let (mut bench, id) = begin();
        bench.now_us += 10;
        bench.say(
            MIND,
            W::Act(Act {
                key: Some(id.into()),
                ..act.clone()
            }),
        );
        let said = bench.reports(MIND, id).pop();
        assert_eq!(said.as_ref().map(why), Some((None, expected)), "{what}");
        assert_eq!(acts(&mut bench), [], "{what}");
        // It never started, so it holds up nothing.
        let next = ActionId { number: 2, ..id };
        bench.say(MIND, W::Act(bench::act(next, BEND, &[8, 5])));
        assert_eq!(acts(&mut bench).len(), 1, "{what}");
    }
}

#[test]
fn the_state_of_a_device_refuses_what_it_cannot_do() {
    for (state, expected) in [
        (DeviceState::Away, Why::Away),
        (DeviceState::Taken, Why::Taken),
        (DeviceState::Unspecified, Why::Away),
        (DeviceState::Gone, Why::NoDevice),
    ] {
        let (mut bench, id) = begin();
        let device = Device {
            number: 7,
            state: state.into(),
            ..Device::default()
        };
        bench.say(ARM, register(0, vec![device]));
        bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
        let said = bench.reports(MIND, id).pop();
        assert_eq!(said.as_ref().map(why), Some((None, expected)));
    }
}

#[test]
fn what_moves_needs_a_guard_or_the_word_of_the_spec() {
    let unguarded = [
        Limits {
            dead_within_ms: 0,
            ..limits()
        },
        Limits {
            guard: Guard::Unspecified.into(),
            ..limits()
        },
    ];
    for limits in unguarded {
        for (opened, kind, expected) in [
            (vec![], BEND, Some((None, Why::NotGuarded))),
            (vec![], FEEL, None),
            (vec!["arm.left".to_owned()], BEND, None),
            (
                vec!["arm.right".to_owned()],
                BEND,
                Some((None, Why::NotGuarded)),
            ),
        ] {
            let mut bench = Bench::empty(vec![limb()]);
            let part = adam_core_decide::Part {
                unguarded: opened,
                ..part("arm")
            };
            bench.core.opened(ARM, part);
            bench.say(ARM, W::Hello(hello()));
            let limits = Some(limits.clone());
            bench.say(
                ARM,
                register(
                    0,
                    vec![Device {
                        limits,
                        ..device(7, "left")
                    }],
                ),
            );
            bench.user(MIND, "mind");
            let id = ActionId {
                origin: bench.origin(MIND),
                number: 1,
            };
            let arguments: &[u8] = if kind == BEND { &[8, 5] } else { &[] };
            bench.say(MIND, W::Act(act(id, kind, arguments)));
            let refused = bench.reports(MIND, id).pop();
            let refused = refused.filter(|what| !matches!(what, report::What::Sent(_)));
            assert_eq!(refused.as_ref().map(why), expected);
        }
    }
}

#[test]
fn a_kind_that_a_part_brings_makes_the_core_no_less_careful() {
    let mut bench = Bench::empty(Vec::new());
    bench.join(ARM, "arm");
    let unguarded = Limits {
        dead_within_ms: 0,
        ..limits()
    };
    let device = |limits: &Limits| Device {
        limits: Some(limits.clone()),
        ..device(7, "left")
    };
    bench.say(ARM, register(0, vec![device(&unguarded)]));
    assert!(
        matches!(&bench.heard(ARM)[1..], [(_, W::Registered(no))] if no.why() == RegisterWhy::Kind)
    );
    let whole = package::limb();
    let (first, last) = whole.split_at(200);
    let kind = Some(limb().version());
    bench.say(
        ARM,
        W::Package(Package {
            kind,
            data: first.to_vec(),
            more: true,
        }),
    );
    bench.say(
        ARM,
        W::Package(Package {
            kind: None,
            data: last.to_vec(),
            more: false,
        }),
    );
    bench.say(ARM, register(0, vec![device(&unguarded)]));
    bench.user(MIND, "mind");
    let id = ActionId {
        origin: bench.origin(MIND),
        number: 1,
    };
    bench.say(MIND, W::Act(act(id, FEEL, &[])));
    assert_eq!(
        bench.reports(MIND, id).last().map(why),
        Some((None, Why::NotGuarded))
    );
    bench.say(ARM, register(0, vec![device(&limits())]));
    bench.writes = false;
    bench.say(MIND, W::Act(act(next(id), BEND, &[8, 5])));
    assert!(
        matches!(&bench.waiting[..], [(_, Record::Opened(opened))] if !opened.ends_with_device)
    );
    // One that is not what it is called ends the session.
    let kind = Some(adam_link::Kind {
        digest: 1,
        ..limb().version()
    });
    bench.say(
        ARM,
        W::Package(Package {
            kind,
            data: whole,
            more: false,
        }),
    );
    assert_eq!(bench.core.session(ARM), 0);
}

#[test]
fn a_device_holds_no_more_actions_than_it_says() {
    let (mut bench, mut id) = begin();
    for _ in 0..8 {
        bench.say(MIND, W::Act(act(id, FEEL, &[])));
        id = next(id);
    }
    assert_eq!(acts(&mut bench).len(), 8);
    bench.say(MIND, W::Act(act(id, FEEL, &[])));
    assert_eq!(
        bench.reports(MIND, id).last().map(why),
        Some((None, Why::Busy))
    );
}

#[test]
fn a_key_that_was_used_does_nothing_and_is_not_said_to_have_never_started() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    assert_eq!(acts(&mut bench).len(), 1);
    assert!(matches!(
        &bench.reports(MIND, id)[..],
        [report::What::Sent(_), report::What::Sent(_)]
    ));
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    bench.heard(MIND);
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    assert_eq!(acts(&mut bench), []);
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoMemory)
    );
}

#[test]
fn what_never_started_goes_again_under_its_key_with_the_next_number() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    let not = report::What::NotStarted(NotStarted {
        why: Why::NotArmed.into(),
        ..NotStarted::default()
    });
    bench.say(ARM, said(id, not));
    bench.heard(ARM);
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    assert_eq!(acts(&mut bench)[0].retry, 1);
    // A late word of the sending before says nothing of this one.
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert_eq!(bench.core.open().collect::<Vec<_>>(), [id]);
}

#[test]
fn a_part_cannot_act_under_the_key_of_another_nor_speak_of_what_is_not_its_own() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    bench.join(OTHER, "other");
    bench.say(OTHER, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert_eq!(bench.core.session(OTHER), 0);
    assert_eq!(bench.core.open().count(), 1);
    bench.reader(OTHER, "other");
    bench.say(OTHER, W::Act(act(next(id), FEEL, &[])));
    assert_eq!(bench.core.session(OTHER), 0);
}

#[test]
fn who_does_not_hold_a_device_reads_it_and_does_what_needs_no_hold() {
    let (mut bench, _) = begin();
    bench.reader(OTHER, "other");
    let id = ActionId {
        origin: bench.origin(OTHER),
        number: 1,
    };
    bench.say(OTHER, W::Act(act(id, BEND, &[8, 5])));
    assert_eq!(
        bench.reports(OTHER, id).last().map(why),
        Some((None, Why::NotHeld))
    );
    bench.say(OTHER, W::Act(act(next(id), FEEL, &[])));
    assert_eq!(acts(&mut bench).len(), 1);
}

#[test]
fn after_a_loss_the_core_asks_and_sends_nothing_new_until_it_has_the_answer() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.closed(ARM);
    bench.gather();
    assert!(
        matches!(&bench.reports(MIND, id)[..], [report::What::Sent(_)]),
        "nothing is made up"
    );
    let mark = mark(&bench);
    back(&mut bench, mark, DeviceState::Ready);
    let asked = bench
        .heard(ARM)
        .into_iter()
        .find_map(|(_, word)| match word {
            W::Ask(ask) => Some(ask),
            _ => None,
        });
    assert_eq!(asked.and_then(|ask| ask.key), Some(id.into()));
    bench.say(MIND, W::Act(act(next(id), FEEL, &[])));
    assert_eq!(acts(&mut bench), []);
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert_eq!(acts(&mut bench).len(), 1);
}

#[test]
fn without_its_memory_only_a_device_that_is_ready_promises_that_an_action_ended_with_it() {
    for (kind, state, outcome, expected) in [
        (BEND, DeviceState::Ready, Outcome::Stopped, Why::Restarted),
        (BEND, DeviceState::Away, Outcome::Unspecified, Why::NoMemory),
        (
            GROW,
            DeviceState::Ready,
            Outcome::Unspecified,
            Why::NoMemory,
        ),
    ] {
        for mark in [0, 777] {
            let (mut bench, id) = begin();
            let arguments: &[u8] = if kind == BEND { &[8, 5] } else { &[] };
            bench.say(MIND, W::Act(act(id, kind, arguments)));
            bench.core.closed(ARM);
            back(&mut bench, mark, state);
            assert_eq!(
                bench.reports(MIND, id).last().map(why),
                Some((Some(outcome), expected))
            );
            assert!(
                !bench
                    .heard(ARM)
                    .iter()
                    .any(|(_, word)| matches!(word, W::Ask(_)))
            );
        }
    }
}

#[test]
fn what_ran_and_is_said_to_have_never_started_was_forgotten() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    bench.say(
        ARM,
        said(id, report::What::NotStarted(NotStarted::default())),
    );
    let end = bench.reports(MIND, id).pop();
    assert_eq!(
        end.as_ref().map(why),
        Some((Some(Outcome::Unspecified), Why::NoMemory))
    );
}

#[test]
fn a_form_of_report_that_is_not_known_is_asked_about_once_more() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.heard(ARM);
    let unknown = || {
        W::Report(Report {
            key: Some(id.into()),
            retry: 0,
            what: None,
        })
    };
    bench.say(ARM, unknown());
    assert!(matches!(&bench.heard(ARM)[..], [(_, W::Ask(_))]));
    assert!(matches!(
        &bench.reports(MIND, id)[..],
        [report::What::Sent(_)]
    ));
    bench.say(ARM, unknown());
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoAnswer)
    );
}

#[test]
fn nobody_can_tell_what_became_of_it_when_the_thing_stays_away_or_silent() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.closed(ARM);
    bench.heard(MIND);
    bench.wait(19_000);
    assert_eq!(bench.reports(MIND, id), []);
    bench.wait(2_000);
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoAnswer)
    );
    // It is asked about all the same when the thing is back, and its late end changes nothing.
    let mark = mark(&bench);
    back(&mut bench, mark, DeviceState::Ready);
    assert!(
        bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Ask(_)))
    );
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    assert_eq!(bench.reports(MIND, id), []);
    assert_eq!(bench.core.open().count(), 0);

    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.closed(ARM);
    let mark = self::mark(&bench);
    back(&mut bench, mark, DeviceState::Ready);
    bench.heard(MIND);
    bench.wait(31_000);
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoAnswer)
    );
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::NoAnswer
    }));
}

#[test]
fn an_action_ends_uncertain_when_the_thing_says_away_for_too_long() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    // The part stays connected and says that it has lost its thing.
    let mark = mark(&bench);
    let away = Device {
        state: DeviceState::Away.into(),
        ..device(7, "left")
    };
    bench.say(ARM, register(mark, vec![away]));
    bench.heard(MIND);
    bench.wait(19_000);
    assert_eq!(bench.reports(MIND, id), []);
    bench.wait(2_000);
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoAnswer)
    );
}

#[test]
fn what_is_read_from_the_disk_is_asked_about_and_never_sent() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.now_us = 50;
    // It was decided and bounded on the clock of a run that is over.
    bench.say(
        MIND,
        W::Act(Act {
            seen_us: 40,
            start_before_us: 1 << 40,
            ..act(id, CATCH, &[])
        }),
    );
    // The core dies when it is on the disk and before it is sent.
    bench
        .disk
        .extend(bench.waiting.drain(..).map(|(_, record)| record));
    let mark = mark(&bench);
    bench.writes = true;
    bench.restart();
    back(&mut bench, mark, DeviceState::Ready);
    bench.wait(1_000);
    bench.say(
        ARM,
        said(id, report::What::NotStarted(NotStarted::default())),
    );
    bench.wait(1_000);
    let heard = bench.heard(ARM);
    assert!(heard.iter().any(|(_, word)| matches!(word, W::Ask(_))));
    assert!(!heard.iter().any(|(_, word)| matches!(word, W::Act(_))));
    assert_eq!(bench.core.open().count(), 0);
    let opened = |record: &Record| matches!(record, Record::Opened(Opened { .. }));
    assert!(!bench.core.records().iter().any(opened));
}

#[test]
fn a_device_that_changed_while_an_action_waited_is_looked_at_again() {
    let changed = [
        (
            Limits {
                dead_within_ms: 0,
                ..limits()
            },
            DeviceState::Ready,
            Some(Why::NotGuarded),
        ),
        (
            Limits {
                max_arguments: 1,
                ..limits()
            },
            DeviceState::Ready,
            Some(Why::TooLarge),
        ),
        (limits(), DeviceState::Taken, Some(Why::Taken)),
        (limits(), DeviceState::Away, Some(Why::Away)),
        (limits(), DeviceState::Ready, None),
    ];
    for (limits, state, expected) in changed {
        let (mut bench, id) = begin();
        bench.writes = false;
        bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
        let device = Device {
            number: 7,
            limits: Some(limits),
            state: state.into(),
            ..Device::default()
        };
        bench.say(ARM, register(0, vec![device]));
        bench.write();
        bench.gather();
        assert_eq!(acts(&mut bench).len(), usize::from(expected.is_none()));
        let last = bench.reports(MIND, id).pop().unwrap();
        match expected {
            Some(expected) => assert_eq!(why(&last), (None, expected)),
            None => assert!(matches!(last, report::What::Sent(_))),
        }
    }
}

#[test]
fn a_device_side_that_never_got_the_last_sending_is_understood() {
    let (mut bench, id) = begin();
    let not = report::What::NotStarted(NotStarted {
        why: Why::NotArmed.into(),
        ..NotStarted::default()
    });
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.say(ARM, said(id, not.clone()));
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.heard(MIND);
    // A late word of the first sending says nothing of the second.
    bench.say(ARM, said(id, not.clone()));
    assert_eq!(bench.reports(MIND, id), []);
    // The second sending is lost with the link.
    bench.core.closed(ARM);
    let mark = mark(&bench);
    back(&mut bench, mark, DeviceState::Ready);
    bench.say(ARM, said(id, not));
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::Unspecified));
    assert_eq!(bench.core.open().count(), 0);
}

#[test]
fn an_end_that_is_too_large_for_its_reader_comes_without_its_detail() {
    for (size, is_there) in [(3_000, true), (5_000, false)] {
        let (mut bench, id) = begin();
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        let end = Ended {
            outcome: Outcome::Done.into(),
            detail: vec![1; size],
            text: "a".repeat(200),
            ..Ended::default()
        };
        bench.say(ARM, said(id, report::What::Ended(end)));
        let last = bench.reports(MIND, id).pop();
        let Some(report::What::Ended(end)) = last else {
            panic!("no end")
        };
        assert_eq!((end.outcome(), end.text.len()), (Outcome::Done, 200));
        assert_eq!(!end.detail.is_empty(), is_there);
        assert_eq!(end.text.ends_with("(the detail does not fit)"), !is_there);
    }
}

#[test]
fn a_device_side_that_says_more_than_a_report_may_is_cut_off_and_nobody_else() {
    let text = || "a".repeat(201);
    let too_long = [
        report::What::Ended(Ended {
            text: text(),
            ..Ended::default()
        }),
        report::What::NotStarted(NotStarted {
            text: text(),
            ..NotStarted::default()
        }),
        report::What::Running(Running {
            detail: vec![1; 1_025],
            ..Running::default()
        }),
    ];
    for what in too_long {
        let (mut bench, id) = begin();
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        bench.say(ARM, said(id, what));
        assert_eq!(bench.core.session(ARM), 0);
        assert_ne!(bench.core.session(MIND), 0);
    }
}

#[test]
fn actions_of_which_nobody_can_tell_leave_room_for_others() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    let many = Device {
        limits: Some(Limits {
            max_open: 1_000,
            ..limits()
        }),
        ..device(7, "left")
    };
    bench.say(ARM, register(0, vec![many]));
    bench.user(MIND, "mind");
    let origin = bench.origin(MIND);
    for number in 1..=256 {
        bench.say(MIND, W::Act(act(ActionId { origin, number }, GROW, &[])));
    }
    // All of them have to stop, and the device never comes back.
    bench.core.closed(ARM);
    bench.core.closed(MIND);
    bench.gather();
    bench.wait(120_000);
    let last: Vec<u64> = bench.core.open().map(|id| id.number).collect();
    assert_eq!(last, (193..=256).collect::<Vec<_>>());
    bench.restart();
    bench.wait(120_000);
    bench.join(OTHER, "leg");
    bench.say(OTHER, register(0, vec![device(7, "right")]));
    bench.user(MIND, "mind");
    let leg = bench.core.devices().find(|(_, unit, _)| *unit == "leg");
    let device = leg.unwrap().0;
    let id = ActionId {
        origin: bench.origin(MIND),
        number: 1,
    };
    bench.say(
        MIND,
        W::Act(Act {
            device,
            ..act(id, GROW, &[])
        }),
    );
    assert!(matches!(
        bench.reports(MIND, id).pop(),
        Some(report::What::Sent(_))
    ));
}

#[test]
fn what_runs_and_is_known_to_nobody_has_to_stop() {
    let (mut bench, id) = begin();
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    let heard = bench.heard(ARM);
    let is_stop = |(_, word): &(Lane, W)| {
        matches!(word, W::Stop(Stop { what: Some(stop::What::One(one)), .. })
            if one.key == Some(id.into()))
    };
    assert_eq!(heard.iter().filter(|one| is_stop(one)).count(), 2);
}

#[test]
fn who_says_nothing_of_an_action_is_asked_and_then_lost() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    let keep_alive = |bench: &mut Bench, ms| {
        for _ in 0..ms / 10_000 {
            bench.say(ARM, W::Alive(Alive::default()));
            bench.say(MIND, W::Alive(Alive::default()));
            bench.wait(10_000);
        }
    };
    let asked = |bench: &mut Bench| {
        let heard = bench.heard(ARM);
        heard
            .iter()
            .filter(|(_, word)| matches!(word, W::Ask(_)))
            .count()
    };
    keep_alive(&mut bench, 30_000);
    assert_eq!(asked(&mut bench), 0);
    keep_alive(&mut bench, 10_000);
    assert_eq!(asked(&mut bench), 1);
    // What runs is not asked about again, unless it has to stop.
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    keep_alive(&mut bench, 200_000);
    assert_eq!(asked(&mut bench), 0);
    let one = StopOne {
        key: Some(id.into()),
        retry: 0,
    };
    bench.say(
        MIND,
        W::Stop(Stop {
            what: Some(stop::What::One(one)),
            epoch: 0,
        }),
    );
    keep_alive(&mut bench, 40_000);
    assert_eq!(asked(&mut bench), 1);
    bench.reports(MIND, id);
    keep_alive(&mut bench, 40_000);
    assert_eq!(
        why(&bench.reports(MIND, id)[0]),
        (Some(Outcome::Unspecified), Why::NoAnswer)
    );
    assert_eq!(bench.core.session(ARM), 0);
    assert!(bench.core.is_idle());
}

#[test]
fn an_action_does_not_wait_for_ever_for_the_disk() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.wait(9_000);
    assert_eq!(bench.reports(MIND, id), []);
    bench.wait(2_000);
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::NoRoom));
    assert!(!bench.core.is_idle());
    // What the disk takes late starts nothing.
    bench.write();
    bench.gather();
    bench.write();
    assert!(bench.core.is_idle());
    assert!(
        !bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)))
    );
}
