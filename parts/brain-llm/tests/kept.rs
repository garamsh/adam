//! What the brain keeps to where the model, a person, a command or a restart tries it.

#![expect(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

mod driver;

use std::time::Duration;

use adam_brain_llm::mind::{Activity, Config, Effect, Event, News, Refused};
use adam_brain_llm::provider::{Call, Failure, FailureKind, Reply, Stop, Usage};
use adam_sdk::brain::Cause;
use adam_sdk::end::Outcome;
use adam_sdk::kinds::{command, files, text};

use driver::*;

fn limited(change: impl FnOnce(&mut Config)) -> (Driver, Config) {
    let mut d = Driver::new();
    let mut new = config();
    change(&mut new);
    d.restart(new.clone());
    d.words(1, "go");
    (d, new)
}

fn pass(d: &mut Driver, seconds: u64) {
    for _ in 0..seconds {
        d.now += 1_000;
        d.ev(Event::Timer);
    }
}

fn fails(d: &mut Driver, kind: FailureKind, cause: Cause, reason: &str, used: Usage) {
    d.ev(Event::Answered {
        answer: Err(Failure {
            kind,
            cause,
            reason: reason.into(),
        }),
        used,
        jitter: 0.0,
    });
}

/// Ends every text that was sent last, as the device does.
fn said(d: &mut Driver) {
    let (key, action) = d.sent().pop().unwrap();
    assert_eq!(action, text::SAY);
    d.end(&key, Outcome::Done);
}

fn last_report(d: &Driver) -> (Activity, String, Option<Cause>, bool) {
    let mut reports = d.log.iter().rev().filter_map(|effect| match effect {
        Effect::Report {
            activity,
            message,
            cause,
            no_work,
        } => Some((*activity, message.clone(), *cause, *no_work)),
        _ => None,
    });
    reports.next().unwrap()
}

const RUN: (&str, &str) = ("run", r#"{"command":"make"}"#);
const LEFT: (&str, &str) = ("run", r#"{"command":"serve","wait_seconds":0}"#);

#[test]
fn an_answer_with_nothing_in_it_is_asked_again_and_the_third_stops_the_task() {
    let mut d = Driver::new();
    d.words(1, "go");
    for asks in 1..=3 {
        assert_eq!(d.asks().len(), asks);
        d.answers("", &[]);
    }
    assert_eq!(d.asks().len(), 3);
    let says = d.says();
    assert!(says[0].contains("nothing three times"), "{says:?}");
}

#[test]
fn the_calls_of_an_answer_that_did_not_end_whole_are_not_run() {
    for stop in [Stop::CutOff, Stop::Refused] {
        let mut d = Driver::new();
        d.words(1, "go");
        d.ev(Event::Answered {
            answer: Ok(Reply {
                raw: "raw".into(),
                text: String::new(),
                calls: vec![Call {
                    id: "c0".into(),
                    name: RUN.0.into(),
                    input: RUN.1.into(),
                }],
                stop,
            }),
            used: Usage::default(),
            jitter: 0.0,
        });
        let started = d.sent().iter().any(|(_, a)| a == command::START);
        assert!(!started, "{stop:?}: {:?}", d.sent());
    }
}

#[test]
fn a_brain_that_the_model_will_not_serve_is_stuck_also_after_a_restart() {
    for (kind, cause, expected) in [
        (
            FailureKind::KeyRefused,
            Cause::KeyRefused,
            "refused the key",
        ),
        (FailureKind::Blocked, Cause::Other, "the gateway blocks it"),
    ] {
        let mut d = Driver::new();
        d.words(1, "go");
        fails(
            &mut d,
            kind,
            cause,
            "the gateway blocks it",
            Usage::default(),
        );
        said(&mut d);
        for restarted in [false, true] {
            if restarted {
                d.restart(config());
            }
            let (activity, message, of, no_work) = last_report(&d);
            assert_eq!(
                (activity, of, no_work),
                (Activity::Stuck, Some(cause), true)
            );
            assert!(message.contains(expected), "{restarted} {message}");
            assert_eq!(d.asks().len(), 1);
        }
    }
}

#[test]
fn a_task_stops_at_its_limit_of_steps() {
    let (mut d, _) = limited(|config| config.max_steps = 1);
    d.answers("", &[RUN]);
    let key = d.sent().last().unwrap().0.clone();
    d.end(&key, Outcome::Done);
    assert_eq!(d.asks().len(), 1);
    let says = d.says();
    assert!(says[0].contains("limit of steps"), "{says:?}");
}

/// A conversation that is long, whose next request the API finds too long.
fn too_long() -> Driver {
    let mut d = Driver::new();
    for n in 1..4 {
        d.words(n, &"가".repeat(20_000));
        d.answers("read", &[]);
        said(&mut d);
    }
    d.words(4, "hi");
    fails(
        &mut d,
        FailureKind::TooLong,
        Cause::Other,
        "too long",
        Usage::default(),
    );
    d
}

#[test]
fn a_summary_reports_what_it_used_and_a_refusal_of_it_leaves_the_brain_stuck() {
    let used = Usage {
        input: 5,
        ..Usage::default()
    };
    let reports = |d: &Driver| {
        let of_use = |e: &&Effect| matches!(e, Effect::Used { .. });
        d.log.iter().filter(of_use).count()
    };
    // The summary comes, or the gateway blocks the call for it.
    for blocked in [false, true] {
        let mut d = too_long();
        let before = reports(&d);
        if blocked {
            fails(&mut d, FailureKind::Blocked, Cause::Other, "no way", used);
            said(&mut d);
            let (activity, message, _, _) = last_report(&d);
            assert_eq!(activity, Activity::Stuck, "{message}");
        } else {
            d.ev(Event::Answered {
                answer: Ok(Reply {
                    raw: "raw".into(),
                    text: "the short of it".into(),
                    calls: Vec::new(),
                    stop: Stop::Done,
                }),
                used,
                jitter: 0.0,
            });
            let request = format!("{:?}", d.asks().last().unwrap().turns);
            assert!(request.contains("the short of it"), "{request}");
        }
        assert_eq!(reports(&d), before + 1, "{blocked}");
    }
}

#[test]
fn a_person_who_writes_ends_each_wait_for_a_command() {
    let mut d = Driver::new();
    d.words(1, "go");
    d.answers("", &[RUN]);
    let key = d.sent().last().unwrap().0.clone();
    d.words(2, "and?");
    let (said, _) = last_result_of_asks(&d);
    assert!(said.contains("still running"), "{said}");
    for n in 3..5 {
        let asks = d.asks().len();
        d.answers("", &[("wait", &format!(r#"{{"handle":"{key}"}}"#))]);
        d.words(n, "and now?");
        assert_eq!(d.asks().len(), asks + 1, "{n}");
    }
    assert!(d.cancels().is_empty(), "{:?}", d.cancels());
}

/// The result in the last request, wherever words of a person follow it.
fn last_result_of_asks(d: &Driver) -> (String, bool) {
    use adam_brain_llm::provider::{Block, Turn};
    let turns = d.asks().last().unwrap().turns.iter().rev();
    let mut results = turns.filter_map(|turn| match turn {
        Turn::Brain(blocks) => blocks.iter().rev().find_map(|block| match block {
            Block::Result { text, failed, .. } => Some((text.clone(), *failed)),
            _ => None,
        }),
        Turn::Model { .. } => None,
    });
    results.next().unwrap()
}

#[test]
fn a_command_past_its_time_is_cancelled_while_the_model_is_asked_and_again_after_a_restart() {
    let (mut d, limit) = limited(|config| config.max_command = Duration::from_secs(10));
    d.answers("", &[LEFT]);
    let key = d.sent().last().unwrap().0.clone();
    pass(&mut d, 2);
    assert_eq!(d.asks().len(), 2);
    assert!(d.cancels().is_empty(), "{:?}", d.cancels());
    pass(&mut d, 20);
    assert_eq!(d.cancels(), std::slice::from_ref(&key));
    d.restart(limit);
    assert_eq!(d.cancels(), [key.clone(), key]);
}

#[test]
fn a_wait_and_a_stop_for_a_command_that_the_core_does_not_have_end() {
    for call in ["wait", "stop"] {
        let mut d = Driver::new();
        d.words(1, "go");
        d.answers("", &[LEFT]);
        let key = d.sent().last().unwrap().0.clone();
        pass(&mut d, 2);
        d.answers("", &[(call, &format!(r#"{{"handle":"{key}"}}"#))]);
        let asks = d.asks().len();
        refused(&mut d, &key, Refused::ForGood, "no such action");
        assert_eq!(d.asks().len(), asks + 1, "{call}");
        let (said, failed) = last_result(&d);
        assert!(failed && said.contains("no such action"), "{call}: {said}");
    }
}

#[test]
fn nothing_from_before_a_stop_is_sent_after_a_restart() {
    // A command that runs, and a text that has not gone out.
    for run in [true, false] {
        let mut d = Driver::new();
        d.words(1, "go");
        if run {
            d.answers("", &[RUN]);
        } else {
            d.answers("the answer", &[]);
        }
        let key = d.sent().last().unwrap().0.clone();
        if !run {
            refused(&mut d, &key, Refused::ForNow, "away");
        }
        d.stop(2);
        pass(&mut d, 3);
        let sent = |d: &Driver| d.sent().iter().filter(|(k, _)| *k == key).count();
        let before = sent(&d);
        d.restart(config());
        pass(&mut d, 5);
        assert_eq!(sent(&d), before, "{run}: {:?}", d.sent());
        if run {
            assert!(d.cancels().contains(&key), "{:?}", d.cancels());
        }
    }
}

#[test]
fn a_part_of_a_file_or_of_an_output_says_where_the_rest_is() {
    let read = files::Content {
        content: bytes::Bytes::from_static(b"abc"),
        digest: bytes::Bytes::copy_from_slice(&[7; 32]),
        size: 10,
    }
    .encode();
    let ran = command::Ran {
        how: command::How::Exit(0),
        dropped_bytes: 100,
        output_path: "/results/out".into(),
        ..Default::default()
    }
    .encode();
    for (call, detail, expected) in [
        (("read", r#"{"path":"/f"}"#), read, "[bytes 0 to 3 of 10]"),
        (RUN, ran, "All of it is in /results/out"),
    ] {
        let mut d = Driver::new();
        d.words(1, "go");
        d.answers("", &[call]);
        let key = d.sent().last().unwrap().0.clone();
        d.ev(Event::Acted {
            key,
            news: News::Ended {
                outcome: Outcome::Done,
                text: String::new(),
                detail: detail.to_vec(),
            },
        });
        let (said, _) = last_result(&d);
        assert!(said.contains(expected), "{said}");
    }
}

#[test]
fn what_a_call_used_is_told_before_the_answer_is_written_down() {
    let mut d = Driver::new();
    d.words(1, "go");
    let before = d.log.len();
    d.ev(Event::Answered {
        answer: Ok(Reply {
            raw: "raw".into(),
            text: "the answer".into(),
            calls: Vec::new(),
            stop: Stop::Done,
        }),
        used: Usage {
            output: 5,
            ..Usage::default()
        },
        jitter: 0.0,
    });
    let at = |wanted: &dyn Fn(&Effect) -> bool| d.log[before..].iter().position(wanted);
    let told = at(&|e| matches!(e, Effect::Used { .. }));
    let written = at(
        &|e| matches!(e, Effect::Write { data, .. } if String::from_utf8_lossy(data).contains("the answer")),
    );
    assert!(told.is_some() && told < written, "{told:?}, {written:?}");
}
