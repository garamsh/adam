// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Stop: one action, what somebody held, and the whole body.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{ActionId, Lane, Lost, Out, Part, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::*;

fn begin() -> (Bench, ActionId) {
    let mut bench = Bench::empty(vec![limb()]);
    bench.join(ARM, "arm");
    bench.say(ARM, register(0, vec![device(7, "left")]));
    bench.user(MIND, "mind");
    let origin = bench.origin(MIND);
    bench.out.clear();
    (bench, ActionId { origin, number: 1 })
}

fn stops(bench: &mut Bench) -> Vec<(Lane, Stop)> {
    let stops = bench
        .heard(ARM)
        .into_iter()
        .filter_map(|(lane, word)| match word {
            W::Stop(stop) => Some((lane, stop)),
            _ => None,
        });
    stops.collect()
}

fn one(id: ActionId) -> W {
    let what = Some(stop::What::One(StopOne {
        key: Some(id.into()),
        retry: 0,
    }));
    W::Stop(Stop { what, epoch: 0 })
}

fn halted_stop(stops: &[(Lane, Stop)]) -> u32 {
    let [(Lane::Urgent, stop)] = stops else {
        panic!("not one stop: {stops:?}")
    };
    assert!(matches!(stop.what, Some(stop::What::Halt(_))));
    stop.epoch
}

fn state(bench: &mut Bench) -> Option<DeviceState> {
    bench
        .heard(MIND)
        .into_iter()
        .rev()
        .find_map(|(_, word)| match word {
            W::Register(register) => register.devices.last().map(|device| device.state()),
            _ => None,
        })
}

#[test]
fn a_stop_of_one_action_goes_before_all_that_waits_and_once_more_behind_it() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.heard(ARM);
    bench.writes = false;
    bench.say(MIND, one(id));
    // It does not wait for the disk.
    let lanes: Vec<Lane> = stops(&mut bench).iter().map(|(lane, _)| *lane).collect();
    assert_eq!(lanes, [Lane::Urgent, Lane::Sure]);
    assert!(matches!(&bench.waiting[..], [(_, Record::Stopped(of))] if *of == id));
}

#[test]
fn what_is_stopped_before_it_went_out_never_goes() {
    let (mut bench, id) = begin();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.say(MIND, one(id));
    bench.write();
    bench.gather();
    let heard = bench.heard(ARM);
    assert!(!heard.iter().any(|(_, word)| matches!(word, W::Act(_))));
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::StoppedBefore));
}

#[test]
fn a_stop_is_said_again_until_it_is_carried_out() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.closed(ARM);
    bench.say(MIND, one(id));
    let mark = bench.disk.iter().find_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    let mark = mark.unwrap();
    for _ in 0..2 {
        bench.restart();
        bench.join(ARM, "arm");
        bench.say(ARM, register(mark, vec![device(7, "left")]));
        assert_eq!(stops(&mut bench).len(), 2);
        bench.say(ARM, said(id, report::What::Running(Running::default())));
        assert_eq!(stops(&mut bench).len(), 2);
    }
    bench.say(ARM, said(id, ended(Outcome::Stopped, Why::Stopped)));
    assert_eq!(bench.core.open().count(), 0);
}

#[test]
fn a_part_stops_only_what_is_its_own() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.heard(ARM);
    bench.join(OTHER, "other");
    bench.say(OTHER, one(id));
    assert_eq!(stops(&mut bench), []);
    // Nor does it halt the body, in whatever form it says so.
    for what in [None, Some(stop::What::Halt(StopAll::default()))] {
        bench.say(OTHER, W::Stop(Stop { what, epoch: 0 }));
        assert_eq!(bench.core.halted(), None);
        assert_eq!(stops(&mut bench), []);
    }
    bench.say(MIND, W::Stop(Stop::default()));
    assert_eq!(bench.core.halted(), None);
    assert_eq!(stops(&mut bench).len(), 2);
}

#[test]
fn a_stop_of_a_form_that_is_not_known_is_a_halt_from_who_may_halt() {
    let (mut bench, _) = begin();
    bench.core.opened(
        OTHER,
        Part {
            may_halt: true,
            ..part("other")
        },
    );
    bench.say(OTHER, W::Hello(hello()));
    bench.say(OTHER, W::Stop(Stop::default()));
    assert_eq!(bench.core.halted(), Some(1));
}

#[test]
fn a_halt_stops_everything_and_its_end_waits_for_the_devices() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.writes = false;
    let waiting = ActionId { number: 2, ..id };
    bench.say(MIND, W::Act(act(waiting, GROW, &[])));
    bench.heard(MIND);
    bench.out.clear();
    bench.core.halt("host", "");
    bench.gather();
    assert!(matches!(
        bench.out.first(),
        Some(Out::Send {
            lane: Lane::Urgent,
            ..
        })
    ));
    assert_eq!(why(&bench.reports(MIND, waiting)[0]), (None, Why::Halted));
    bench.write();
    bench.gather();
    let heard = bench.heard(ARM);
    assert!(!heard.iter().any(|(_, word)| matches!(word, W::Act(_))));

    let (mut bench, id) = begin();
    bench.core.halt("host", "");
    bench.gather();
    let epoch = halted_stop(&stops(&mut bench));
    assert_eq!(state(&mut bench), Some(DeviceState::Halted));
    bench.say(MIND, W::Act(act(id, FEEL, &[])));
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::Halted));

    assert!(bench.core.resume(1).is_some());
    bench.gather();
    bench.write();
    assert_eq!(
        state(&mut bench),
        Some(DeviceState::Away),
        "it has not said that it stopped"
    );
    bench.say(ARM, stopped(epoch));
    assert_eq!(state(&mut bench), Some(DeviceState::Ready));
}

#[test]
fn a_halt_that_waits_for_the_disk_cannot_be_ended() {
    let (mut bench, _) = begin();
    bench.writes = false;
    let ticket = bench.core.halt("host", "");
    bench.gather();
    assert_eq!(bench.core.resume(1), None);
    let (_, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record);
    bench.wait(1_100);
    assert!(
        matches!(&bench.waiting[..], [(again, Record::Halted { number: 1, .. })] if *again == ticket)
    );
    assert!(!bench.core.is_idle());
    bench.write();
    assert!(bench.core.is_idle());
    assert!(bench.core.resume(1).is_some());
}

#[test]
fn a_halt_outlives_the_core_and_ends_only_by_its_own_number() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.halt("host", "");
    bench.gather();
    bench.core.halt("host", "");
    bench.gather();
    bench.restart();
    assert_eq!(bench.core.halted(), Some(2));
    assert_eq!(bench.core.resume(1), None);
    let Some(Record::Unit { mark, .. }) = bench.disk.first().cloned() else {
        panic!("no unit")
    };
    bench.join(ARM, "arm");
    bench.say(ARM, register(mark, vec![device(7, "left")]));
    // The action that ran before the halt is stopped too, whatever the thing makes of the halt.
    let stops = stops(&mut bench);
    assert_eq!(stops.len(), 3);
    halted_stop(&stops[2..]);
    assert!(bench.core.resume(2).is_some());
    bench.gather();
    assert_eq!(bench.core.halted(), None);
    bench.restart();
    assert_eq!(bench.core.halted(), None);
}

#[test]
fn a_device_side_that_does_not_say_that_it_stopped_is_lost() {
    let (mut bench, _) = begin();
    bench.core.halt("host", "");
    bench.gather();
    bench.wait(2_900);
    assert_eq!(bench.core.session(ARM), 1);
    bench.wait(200);
    assert!(bench.out.contains(&Out::Lost {
        link: ARM,
        why: Lost::NoAnswer
    }));
}

#[test]
fn what_a_device_side_is_not_sure_of_is_not_hidden() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.halt("host", "");
    bench.gather();
    let epoch = halted_stop(&stops(&mut bench));
    let stopped = Stopped {
        epoch,
        unsure: vec![id.into()],
        unsure_devices: vec![7],
        more: false,
    };
    bench.say(ARM, W::Stopped(stopped));
    let told = Out::Stopped {
        link: ARM,
        unsure: vec![id],
        unsure_devices: vec![1],
    };
    assert!(bench.out.contains(&told));
    bench.core.resume(1);
    bench.gather();
    assert_eq!(state(&mut bench), Some(DeviceState::Away));
}

#[test]
fn the_next_holder_gets_a_device_when_it_has_let_go_of_the_one_before() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, BEND, &[8, 5])));
    bench.heard(ARM);
    bench.core.closed(MIND);
    bench.gather();
    let released = stops(&mut bench);
    bench.user(OTHER, "other");
    let origin = bench.origin(OTHER);
    let Some((Lane::Urgent, stop)) = released.first() else {
        panic!("no stop")
    };
    assert!(matches!(&stop.what, Some(stop::What::Release(release)) if release.devices == [7]));
    let other = |number| ActionId { origin, number };
    bench.say(OTHER, W::Act(act(other(1), BEND, &[8, 5])));
    assert_eq!(
        bench.reports(OTHER, other(1)).last().map(why),
        Some((None, Why::Away))
    );
    bench.say(ARM, stopped(stop.epoch));
    bench.say(OTHER, W::Act(act(other(2), BEND, &[8, 5])));
    assert!(matches!(
        bench.reports(OTHER, other(2)).last(),
        Some(report::What::Sent(_))
    ));
}

#[test]
fn many_devices_are_let_go_in_words_that_fit_each_with_its_own_epoch() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.core.opened(ARM, part("arm"));
    bench.say(
        ARM,
        W::Hello(Hello {
            max_word: 256,
            ..hello()
        }),
    );
    // Numbers that take as much room as a number can.
    let devices = (0..100)
        .map(|at| device(u32::MAX - at, &format!("d{at}")))
        .collect();
    bench.say(ARM, register(0, devices));
    bench.user(MIND, "mind");
    bench.out.clear();
    bench.core.closed(MIND);
    bench.gather();
    let stops = stops(&mut bench);
    let mut epochs: Vec<u32> = stops.iter().map(|(_, stop)| stop.epoch).collect();
    epochs.dedup();
    assert!(stops.len() > 2 && epochs.len() == stops.len());
    let count = |(_, stop): &(Lane, Stop)| match &stop.what {
        Some(stop::What::Release(release)) => release.devices.len(),
        _ => 0,
    };
    assert_eq!(stops.iter().map(count).sum::<usize>(), 100);
    for (_, stop) in stops {
        assert!(
            Word {
                word: Some(W::Stop(stop))
            }
            .encoded_len()
                <= 256
        );
    }
}

#[test]
fn a_halt_that_the_disk_took_behind_a_later_one_does_not_hide_the_next() {
    let (mut bench, _) = begin();
    bench.writes = false;
    bench.core.halt("host", "");
    bench.gather();
    let (ticket, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record);
    bench.core.halt("host", "");
    bench.gather();
    bench.write();
    bench.wait(1_200);
    bench.write();
    assert!(bench.core.resume(2).is_some());
    bench.gather();
    bench.write();
    let halted = |record: &Record| match record {
        Record::Halted { number, .. } => Some(*number),
        _ => None,
    };
    let order: Vec<Option<u64>> = bench.disk.iter().map(halted).collect();
    assert!(
        order.ends_with(&[Some(2), Some(1), None]),
        "{:?}",
        bench.disk
    );
    bench.restart();
    assert_eq!(bench.core.halted(), None);
    bench.core.halt("host", "");
    assert_eq!(bench.core.halted(), Some(3));
}

#[test]
fn a_stop_that_is_there_before_its_action_holds_until_it_is_said_again() {
    let (mut bench, id) = begin();
    let grow = |bench: &mut Bench, id| {
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        let began = bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)));
        (began, bench.reports(MIND, id).pop().unwrap())
    };
    bench.say(MIND, one(id));
    let (began, last) = grow(&mut bench, id);
    assert!(!began);
    assert_eq!(why(&last), (None, Why::StoppedBefore));
    assert!(
        grow(&mut bench, ActionId { number: 2, ..id }).0,
        "another one is not stopped"
    );
    // The second stop comes behind the action, and the sender may begin it anew.
    bench.say(MIND, one(id));
    assert!(grow(&mut bench, id).0);
}

#[test]
fn of_more_early_stops_than_the_core_remembers_none_is_forgotten() {
    let (mut bench, id) = begin();
    for number in 1..=70 {
        bench.say(MIND, one(ActionId { number, ..id }));
    }
    for (number, begins) in [(1, false), (6, false), (70, false), (71, true)] {
        let id = ActionId { number, ..id };
        bench.say(MIND, W::Act(act(id, FEEL, &[])));
        let began = bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)));
        assert_eq!(began, begins, "{number}");
    }
}

#[test]
fn who_may_not_halt_stops_also_what_it_sent_before_and_comes_later() {
    let (mut bench, id) = begin();
    let told = |bench: &mut Bench| {
        let heard = bench.heard(MIND).into_iter().rev();
        let mut epochs = heard.filter_map(|(_, word)| match word {
            W::Register(register) => Some(register.devices[0].epoch),
            _ => None,
        });
        epochs.next().unwrap()
    };
    bench.core.closed(MIND);
    bench.user(MIND, "mind");
    let id = ActionId {
        origin: bench.origin(MIND),
        ..id
    };
    let before = told(&mut bench);
    let release = stops(&mut bench)[0].1.epoch;
    bench.say(ARM, stopped(release));
    bench.say(MIND, W::Stop(Stop::default()));
    let after = told(&mut bench);
    for (number, epoch, begins) in [(1, before, false), (2, after, true)] {
        let act = Act {
            epoch,
            ..act(ActionId { number, ..id }, GROW, &[])
        };
        bench.say(MIND, W::Act(act));
        let began = bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)));
        assert_eq!(began, begins, "{number}");
    }
}

#[test]
fn a_halt_needs_no_session() {
    for what in [None, Some(stop::What::Halt(StopAll::default()))] {
        for may_halt in [true, false] {
            let (mut bench, _) = begin();
            bench.core.opened(
                OTHER,
                Part {
                    may_halt,
                    ..part("other")
                },
            );
            bench.say(
                OTHER,
                W::Stop(Stop {
                    what: what.clone(),
                    epoch: 0,
                }),
            );
            assert_eq!(bench.core.halted().is_some(), may_halt);
        }
    }
}

#[test]
fn a_device_is_let_go_once_until_it_has_answered() {
    let (mut bench, _) = begin();
    let release = |devices: Vec<u32>| {
        let release = StopRelease {
            devices,
            ..StopRelease::default()
        };
        W::Stop(Stop {
            what: Some(stop::What::Release(release)),
            epoch: 0,
        })
    };
    bench.say(MIND, release(vec![1; 64]));
    let first = stops(&mut bench);
    assert_eq!(first.len(), 1);
    assert!(matches!(&first[0].1.what, Some(stop::What::Release(r)) if r.devices == [7]));
    bench.say(MIND, release(vec![1]));
    assert_eq!(stops(&mut bench), []);
    bench.say(ARM, stopped(first[0].1.epoch));
    bench.say(MIND, release(vec![1]));
    assert_eq!(stops(&mut bench).len(), 1);
    assert_ne!(bench.core.session(MIND), 0);
    bench.say(MIND, release(vec![1; 65]));
    assert_eq!(bench.core.session(MIND), 0);
}

#[test]
fn stops_go_out_before_anything_is_written() {
    let (mut bench, id) = begin();
    for number in 1..=4 {
        bench.say(MIND, W::Act(act(ActionId { number, ..id }, GROW, &[])));
    }
    bench.out.clear();
    bench.core.closed(MIND);
    let out = bench.core.take();
    let urgent = |one: &Out| {
        matches!(
            one,
            Out::Send {
                lane: Lane::Urgent,
                ..
            }
        )
    };
    let writes = |one: &Out| matches!(one, Out::Write { .. });
    assert_eq!(out.iter().filter(|one| urgent(one)).count(), 5);
    assert_eq!(out.iter().filter(|one| writes(one)).count(), 4);
    assert!(out.iter().rposition(urgent) < out.iter().position(writes));
}

#[test]
fn who_halted_and_why_is_of_the_newest_halt_also_after_a_restart() {
    let (mut bench, _) = begin();
    assert_eq!(bench.core.halted_by(), ("", ""));
    bench.core.halt("host", "the task has ended");
    bench.gather();
    bench.core.opened(
        OTHER,
        Part {
            may_halt: true,
            ..part("button")
        },
    );
    bench.say(OTHER, W::Hello(hello()));
    let what = Some(stop::What::Halt(StopAll {
        text: "it was pressed".into(),
    }));
    bench.say(OTHER, W::Stop(Stop { what, epoch: 0 }));
    assert_eq!(bench.core.halted_by(), ("button", "it was pressed"));
    assert_eq!(bench.core.last_halt(), 2);
    bench.restart();
    assert_eq!(bench.core.halted_by(), ("button", "it was pressed"));
    assert!(bench.core.resume(2).is_some());
    bench.gather();
    bench.write();
    bench.restart();
    assert_eq!(bench.core.halted(), None);
    assert_eq!(bench.core.halted_by(), ("button", "it was pressed"));
    assert_eq!(bench.core.last_halt(), 2);
}

#[test]
fn a_reason_is_cut_to_4_kib_between_two_characters() {
    let (mut bench, _) = begin();
    // Three bytes each, so that the 4,096th is inside one.
    let long = "\u{d55c}".repeat(1_400);
    bench.core.halt("host", &long);
    assert_eq!(bench.core.halted_by().1, "\u{d55c}".repeat(1_365));
}

fn unconfirmed(bench: &mut Bench) -> Vec<ActionId> {
    let (listed, more) = bench.core.unconfirmed();
    assert!(!more);
    listed.into_iter().map(|(id, _)| id).collect()
}

#[test]
fn what_a_device_side_is_unsure_of_is_named_until_its_end_also_after_a_resume() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.heard(ARM);
    bench.core.halt("host", "");
    bench.gather();
    let epoch = halted_stop(&stops(&mut bench)[..1]);
    assert_eq!(unconfirmed(&mut bench), []);
    let stopped = Stopped {
        epoch,
        unsure: vec![id.into()],
        unsure_devices: Vec::new(),
        more: false,
    };
    bench.say(ARM, W::Stopped(stopped));
    assert_eq!(unconfirmed(&mut bench), [id]);
    assert!(bench.core.resume(1).is_some());
    bench.gather();
    bench.write();
    assert_eq!(unconfirmed(&mut bench), [id]);
    bench.say(ARM, said(id, ended(Outcome::Stopped, Why::Stopped)));
    assert_eq!(unconfirmed(&mut bench), []);
}

#[test]
fn what_may_run_on_a_unit_that_is_not_there_is_named_while_halted() {
    let (mut bench, id) = begin();
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.core.closed(ARM);
    assert_eq!(unconfirmed(&mut bench), [], "the body is not halted");
    bench.core.halt("host", "");
    bench.gather();
    assert_eq!(unconfirmed(&mut bench), [id]);
    // And by a core that starts again halted, also when the unit is back before anybody asks, and it stays there
    // when the halt is over.
    let mark = bench.disk.iter().find_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    bench.restart();
    bench.join(ARM, "arm");
    bench.say(ARM, register(mark.unwrap(), vec![device(7, "left")]));
    assert!(bench.core.resume(1).is_some());
    bench.gather();
    bench.write();
    assert_eq!(unconfirmed(&mut bench), [id]);
}
