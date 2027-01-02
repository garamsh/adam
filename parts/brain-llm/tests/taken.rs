//! What the brain does where a device, the model or the clock does not do its part.

#![expect(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

mod driver;

use std::time::Duration;

use adam_brain_llm::mind::{Activity, Config, Dev, Effect, Event, News, Offered, Refused};
use adam_brain_llm::provider::{Failure, FailureKind, Usage};
use adam_sdk::brain::Cause;
use adam_sdk::end::Outcome;
use adam_sdk::kinds::{files, text, tools};
use bytes::Bytes;

use driver::*;

/// A driver whose model was asked for the words "go".
fn asked() -> Driver {
    let mut d = Driver::new();
    d.words(1, "go");
    d
}

fn limited(change: impl FnOnce(&mut Config)) -> Driver {
    let mut d = Driver::new();
    let mut config = config();
    change(&mut config);
    d.restart(config);
    d.words(1, "go");
    d
}

/// The intent that was sent last.
fn last_sent(d: &Driver) -> (String, String, Vec<u8>) {
    let sent = d.log.iter().rev().find_map(|effect| match effect {
        Effect::Send(intent) => Some(intent),
        _ => None,
    });
    let sent = sent.unwrap();
    (sent.key.clone(), sent.action.clone(), sent.args.clone())
}

/// Lets the time pass, a second at a time.
fn pass(d: &mut Driver, seconds: u64) {
    for _ in 0..seconds {
        d.now += 1_000;
        d.ev(Event::Timer);
    }
}

fn ended(d: &mut Driver, key: &str, outcome: Outcome, detail: Bytes) {
    d.ev(Event::Acted {
        key: key.into(),
        news: News::Ended {
            outcome,
            text: String::new(),
            detail: detail.to_vec(),
            trusted: false,
        },
    });
}

fn content(digest: [u8; 32], data: &'static str) -> Bytes {
    files::Content {
        content: Bytes::from_static(data.as_bytes()),
        digest: Bytes::copy_from_slice(&digest),
        size: data.len() as u64,
    }
    .encode()
}

const CALLS: [(&str, &str); 3] = [
    ("run", r#"{"command":"make"}"#),
    ("read", r#"{"path":"/f"}"#),
    ("write", r#"{"path":"/f","content":"new"}"#),
];

#[test]
fn a_call_waits_up_to_a_minute_for_a_computer_that_is_away() {
    for call in CALLS {
        // It is back before the minute is over, or it is not.
        for back in [true, false] {
            let mut d = asked();
            d.answers("", &[call]);
            let (key, _, _) = last_sent(&d);
            let mut tries = 1;
            let limit = if back { 30 } else { 90 };
            for _ in 0..limit {
                if d.sent().len() == tries {
                    refused(&mut d, &key, Refused::ForNow, "the device is not reached");
                    tries += 1;
                }
                pass(&mut d, 1);
            }
            assert!(d.sent().iter().all(|(sent, _)| *sent == key), "{call:?}");
            if back {
                assert!(d.sent().len() > 20, "{call:?}: {}", d.sent().len());
                assert_eq!(d.asks().len(), 1, "{call:?}");
            } else {
                assert_eq!(d.sent().len(), 61, "{call:?}");
                let (said, failed) = last_result(&d);
                assert!(failed && said.contains("not reached"), "{call:?}: {said}");
            }
        }
    }
}

#[test]
fn a_stop_ends_the_wait_for_a_computer_that_is_away() {
    for call in CALLS {
        let mut d = asked();
        d.answers("", &[call]);
        let (key, _, _) = last_sent(&d);
        refused(&mut d, &key, Refused::ForNow, "away");
        d.stop(2);
        pass(&mut d, 5);
        let actions: Vec<_> = d
            .sent()
            .into_iter()
            .filter(|(_, a)| a != text::SAY)
            .collect();
        assert_eq!(actions.len(), 1, "{call:?}");
    }
}

#[test]
fn the_model_is_told_of_a_device_that_went_away_while_a_task_runs() {
    let mut d = asked();
    d.answers("", &[("run", r#"{"command":"make"}"#)]);
    let (key, _, _) = last_sent(&d);
    d.ev(Event::Went(vec!["docs".into()]));
    d.end(&key, Outcome::Done);
    let request = format!("{:?}", d.asks().last().unwrap().turns);
    assert!(request.contains("The device docs went away."), "{request}");

    // Without a task nothing is said of it.
    let mut idle = Driver::new();
    idle.ev(Event::Went(vec!["docs".into()]));
    idle.words(1, "go");
    let request = format!("{:?}", idle.asks()[0].turns);
    assert!(!request.contains("went away"), "{request}");
}

/// A write of "new" over a file that was read, whose end is uncertain, and the read that looks.
fn uncertain_write(new_file: bool) -> (Driver, String, [u8; 32]) {
    let mut d = asked();
    let old = [7; 32];
    if !new_file {
        d.answers("", &[("read", r#"{"path":"/f"}"#)]);
        let (key, _, _) = last_sent(&d);
        ended(&mut d, &key, Outcome::Done, content(old, "old"));
    }
    d.answers("", &[("write", r#"{"path":"/f","content":"new"}"#)]);
    if !new_file {
        // A file that was read is read again before it is written over.
        let (key, _, _) = last_sent(&d);
        ended(&mut d, &key, Outcome::Done, content(old, "old"));
    }
    let (write, _, args) = last_sent(&d);
    ended(&mut d, &write, Outcome::Unknown, Bytes::new());
    let (look, action, _) = last_sent(&d);
    assert_eq!(action, files::READ);
    assert_ne!(look, write);
    let wanted = files::Write::decode(&args).unwrap().to;
    (d, look, wanted)
}

#[test]
fn a_write_whose_end_is_uncertain_is_looked_up_in_the_file() {
    // What the file holds, whether the write is sent again, and what the model is told.
    let there = |digest| Some((Outcome::Done, digest));
    let (old, other) = ([7; 32], [9; 32]);
    for new_file in [false, true] {
        let (_, _, wanted) = uncertain_write(new_file);
        let known = |new: &'static str, old: &'static str| if new_file { new } else { old };
        let found = [
            (there(wanted), false, known("created /f", "+new")),
            (there(old), !new_file, known("changed meanwhile", "")),
            (there(other), false, "changed meanwhile"),
            (None, new_file, known("", "uncertain")),
        ];
        for (file, again, told) in found {
            let (mut d, look, _) = uncertain_write(new_file);
            match file {
                Some((outcome, digest)) => ended(&mut d, &look, outcome, content(digest, "x")),
                None => ended(&mut d, &look, Outcome::Failed, Bytes::new()),
            }
            let (key, action, args) = last_sent(&d);
            assert_eq!(action == files::WRITE && key != look, again, "{told}");
            if again {
                assert_eq!(files::Write::decode(&args).unwrap().to, wanted);
            } else if !told.is_empty() {
                let (said, failed) = last_result(&d);
                assert!(said.contains(told), "{said}");
                assert_eq!(failed, file.is_none_or(|(_, digest)| digest != wanted));
            }
        }
    }
}

#[test]
fn after_a_stop_the_file_is_still_looked_at_and_nothing_is_written() {
    let mut d = asked();
    d.answers("", &[("write", r#"{"path":"/f","content":"new"}"#)]);
    let (write, _, _) = last_sent(&d);
    d.stop(2);
    ended(&mut d, &write, Outcome::Unknown, Bytes::new());
    let (look, action, _) = last_sent(&d);
    assert_eq!(action, files::READ);
    ended(&mut d, &look, Outcome::Failed, Bytes::new());
    let writes = d.sent().iter().filter(|(_, a)| a == files::WRITE).count();
    assert_eq!(writes, 1);
}

#[test]
fn a_write_that_the_file_could_not_be_looked_at_for_stays_uncertain() {
    // How the read that looks for it ends, on a file that was read before and on a new one.
    let refusals = [Refused::ForNow, Refused::NoDevice, Refused::ForGood].map(Err);
    let ends = [Outcome::Stopped, Outcome::Unknown].map(Ok);
    for end in refusals.into_iter().chain(ends) {
        for new_file in [false, true] {
            let (mut d, _, _) = uncertain_write(new_file);
            for _ in 0..90 {
                if d.m.state().intent.is_none() {
                    break;
                }
                let (look, action, _) = last_sent(&d);
                assert_eq!(action, files::READ, "{end:?}");
                match end {
                    Err(why) => refused(&mut d, &look, why, "not reached"),
                    Ok(outcome) => ended(&mut d, &look, outcome, Bytes::new()),
                }
                pass(&mut d, 1);
            }
            still_uncertain(&d, &format!("{end:?} {new_file}"));
        }
    }
    // A file that was there cannot be read now.
    let (mut d, look, _) = uncertain_write(false);
    ended(&mut d, &look, Outcome::Failed, Bytes::new());
    still_uncertain(&d, "failed");

    // After a stop and a new start the core does not have the read, which is not sent again.
    let mut d = asked();
    d.answers("", &[("write", r#"{"path":"/f","content":"new"}"#)]);
    let (write, _, _) = last_sent(&d);
    d.stop(2);
    ended(&mut d, &write, Outcome::Unknown, Bytes::new());
    let (look, _, _) = last_sent(&d);
    d.restart(config());
    d.ev(Event::Acted {
        key: look,
        news: News::NotStarted {
            unexplained: true,
            again: false,
            refused: Refused::ForGood,
            text: String::new(),
        },
    });
    assert!(d.m.state().unsure.contains_key(&write), "after a new start");
}

/// The write is known to be uncertain under its own key, and the model is told so.
fn still_uncertain(d: &Driver, case: &str) {
    let write = d.log.iter().find_map(|effect| match effect {
        Effect::Send(intent) if intent.action == files::WRITE => Some(intent.key.clone()),
        _ => None,
    });
    assert!(d.m.state().unsure.contains_key(&write.unwrap()), "{case}");
    let (said, failed) = last_result(d);
    assert!(failed && said.starts_with("uncertain"), "{case}: {said}");
}

#[test]
fn a_read_whose_end_is_uncertain_is_sent_again_a_few_times() {
    let mut d = asked();
    d.answers("", &[("read", r#"{"path":"/f"}"#)]);
    for _ in 0..10 {
        let (key, _, _) = last_sent(&d);
        ended(&mut d, &key, Outcome::Unknown, Bytes::new());
    }
    assert_eq!(d.sent().len(), 7, "{:?}", d.sent());
    let (said, failed) = last_result(&d);
    assert!(failed && said.starts_with("uncertain"), "{said}");
}

fn fails(d: &mut Driver, after: u64) {
    d.ev(Event::Answered {
        answer: Err(Failure {
            kind: FailureKind::Retry {
                after: Some(Duration::from_secs(after)),
            },
            cause: Cause::UsageLimit,
            reason: "429".into(),
        }),
        used: Usage::default(),
        jitter: 0.0,
    });
}

/// The reports of a wait for the model.
fn waits(d: &Driver) -> usize {
    let waits = |effect: &&Effect| {
        matches!(
            effect,
            Effect::Report {
                activity: Activity::WaitingForModel,
                cause: Some(Cause::UsageLimit),
                ..
            }
        )
    };
    d.log.iter().filter(waits).count()
}

#[test]
fn a_wait_for_the_model_is_said_once_and_a_minute_after_the_first_failure() {
    // One failure whose wait is long: the minute is said while nothing happens.
    let mut d = asked();
    fails(&mut d, 3600);
    pass(&mut d, 59);
    assert_eq!(waits(&d), 0);
    pass(&mut d, 1);
    assert_eq!(waits(&d), 1);
    pass(&mut d, 600);
    assert_eq!(waits(&d), 1);

    // Many failures, of which the first ones are over within the minute.
    let mut d = asked();
    for _ in 0..9 {
        fails(&mut d, 20);
        pass(&mut d, 20);
    }
    assert_eq!((waits(&d), d.asks().len()), (1, 10));
    d.answers("done", &[]);
    let working = d.log.iter().rev().find_map(|effect| match effect {
        Effect::Report { activity, .. } => Some(*activity),
        _ => None,
    });
    assert_eq!(working, Some(Activity::Working));

    // A short wait is not said.
    let mut d = asked();
    fails(&mut d, 5);
    pass(&mut d, 5);
    d.answers("done", &[]);
    pass(&mut d, 120);
    assert_eq!(waits(&d), 0);
}

#[test]
fn the_limit_of_time_ends_a_silent_call_and_the_waits_between_tries() {
    for retries in [false, true] {
        let mut d = limited(|config| config.max_time = Duration::from_secs(10));
        if retries {
            fails(&mut d, 3600);
        }
        pass(&mut d, 9);
        assert!(d.says().is_empty(), "{retries}");
        pass(&mut d, 1);
        let said = d.says();
        assert!(said[0].contains("limit of time"), "{retries}: {said:?}");
        assert_eq!(d.asks().len(), 1, "{retries}");
        let gave_up = d.log.contains(&Effect::GiveUp);
        assert_eq!(gave_up, !retries);
    }
}

#[test]
fn a_stop_that_gives_up_a_call_of_the_model_says_that_its_answer_is_not_used() {
    for halted in [false, true] {
        let mut d = asked();
        if halted {
            d.ev(Event::Halt);
            d.ev(Event::Timer);
            assert_eq!(d.asks().len(), 1, "asked while the body is halted");
        }
        d.stop(2);
        let said = d.says();
        assert!(said[0].contains("is not used"), "{halted}: {said:?}");
        assert_eq!(d.asks().len(), 1, "{halted}");
    }
}

#[test]
fn a_large_answer_of_a_tool_server_is_written_to_a_file_before_the_model_gets_it() {
    let long = "x".repeat(20_000);
    // Where it is written, and how the writing ends.
    let cases = [
        ("/results", Some(Ok(Outcome::Done))),
        ("/results", Some(Ok(Outcome::Failed))),
        ("/results", Some(Err(Refused::ForNow))),
        ("/results", Some(Err(Refused::NoDevice))),
        ("/results", Some(Err(Refused::ForGood))),
        ("", None),
    ];
    for (folder, wrote) in cases {
        let mut d = limited(|config| folder.clone_into(&mut config.results_folder));
        let mut devices: Vec<Dev> = [files::KIND, text::KIND, tools::KIND]
            .map(|kind| Dev {
                name: kind.into(),
                kind: kind.into(),
            })
            .to_vec();
        devices[2].name = "s".into();
        let list = tools::ToolList {
            tools: vec![tools::Tool {
                name: "t".into(),
                ..tools::Tool::default()
            }],
            left_out: 0,
        };
        d.ev(Event::Tools(Offered::of("s", "", list)));
        d.ev(Event::Devices(devices));
        d.answers("", &[("s__t", "{}")]);
        let (call, _, _) = last_sent(&d);
        let end = tools::CallEnd {
            parts: vec![tools::Part::Text(long.clone())],
            ..tools::CallEnd::default()
        };
        ended(&mut d, &call, Outcome::Done, end.encode());
        if let Some(outcome) = wrote {
            let (key, action, args) = last_sent(&d);
            assert_eq!(action, files::WRITE);
            let write = files::Write::decode(&args).unwrap();
            assert_eq!(write.path, format!("{folder}/{call}.txt"));
            assert_eq!(write.content, long.as_bytes());
            match outcome {
                Ok(outcome) => ended(&mut d, &key, outcome, Bytes::new()),
                Err(why) => {
                    for _ in 0..90 {
                        if d.m.state().intent.is_none() {
                            break;
                        }
                        refused(&mut d, &key, why, "not reached");
                        pass(&mut d, 1);
                    }
                }
            }
        }
        let (said, failed) = last_result(&d);
        assert!(!failed && said.contains("characters left out"), "{folder}");
        assert_eq!(
            said.contains("All of it is in /results/"),
            wrote == Some(Ok(Outcome::Done)),
            "{folder} {wrote:?}"
        );
    }
}

#[test]
fn what_waits_goes_on_once_no_device_is_halted() {
    let mut d = asked();
    d.answers("done", &[]);
    let (say, _, _) = last_sent(&d);
    // The halt is heard again by a brain that gets no input to end it.
    d.ev(Event::Halt);
    d.words(2, "more");
    d.ev(Event::Halt);
    ended(&mut d, &say, Outcome::Done, Bytes::new());
    pass(&mut d, 600);
    assert_eq!(d.asks().len(), 1);
    d.ev(Event::Resumed);
    assert_eq!(d.asks().len(), 2);
}

#[test]
fn a_device_that_goes_away_while_the_last_answer_is_said_is_told_with_the_next_input() {
    let mut d = asked();
    d.answers("done", &[]);
    let (say, _, _) = last_sent(&d);
    d.ev(Event::Went(vec!["docs".into()]));
    ended(&mut d, &say, Outcome::Done, Bytes::new());
    assert_eq!((d.asks().len(), d.says().len()), (1, 1));
    d.words(2, "and?");
    let request = format!("{:?}", d.asks().last().unwrap().turns);
    assert!(request.contains("docs"), "{request}");
}
