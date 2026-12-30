//! The rules of the journal that a run without a death does not come to.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use adam_contract::core::v1alpha1::{End, EndReason, Identity, Outcome};
use adam_contract::plugin::v1alpha1::{
    HostCancel, HostSaid, Running, input::What, late_answer::Answer,
};
use adam_core::journal::actions::{Accepted, GivenUp, Known, Request};
use adam_core::journal::brains::{StateWrite, Stored, Taken};
use adam_core::journal::halt::Resumed;
use adam_core::journal::{Journal, Options, Unstarted};
use adam_core::key::RepeatKey;
use adam_core::stop::{Side, Stops, Write};
use bytes::Bytes;
use prost::Message;

const BRAIN: &str = "llm";
const UNIT: &str = "desk";

fn open(folder: &Path) -> Journal {
    let mut journal = Journal::open(folder, Options::default()).unwrap();
    journal.brain_start(BRAIN).unwrap();
    journal
}

fn identity(own: &str, mark: &'static [u8]) -> Identity {
    Identity {
        own: own.to_owned(),
        mark: Bytes::from_static(mark),
    }
}

/// The key `name` of a brain that has started.
fn key_of(journal: &mut Journal, brain: &str, name: &str) -> RepeatKey {
    let prefix = journal.brain_start(brain).unwrap().key_prefix;
    RepeatKey::parse(&format!("{prefix}{name}")).unwrap()
}

fn key(journal: &mut Journal) -> RepeatKey {
    key_of(journal, BRAIN, "make")
}

fn request<'a>(
    brain: &'a str,
    key: &'a RepeatKey,
    identity: &'a Identity,
    content: &'a [u8],
) -> Request<'a> {
    Request {
        brain,
        key,
        unit: UNIT,
        identity,
        device: "desk.command",
        action_type: "start",
        content,
        end_can_be_looked_up: true,
        intent: true,
    }
}

fn intend(journal: &mut Journal, identity: &Identity, content: &[u8]) -> Accepted {
    let key = key(journal);
    let request = request(BRAIN, &key, identity, content);
    journal.intend(&[request]).unwrap().remove(0)
}

/// An action that was sent to `computer`.
fn sent(journal: &mut Journal) {
    let accepted = intend(journal, &identity("computer", b"mark"), b"make");
    assert!(matches!(accepted, Accepted::Send(_)), "{accepted:?}");
}

fn reason(journal: &mut Journal) -> EndReason {
    let key = key(journal);
    match journal.state_of(BRAIN, &key).unwrap() {
        Known::Ended(end) => {
            assert_eq!(end.outcome(), Outcome::Uncertain);
            end.reason()
        }
        other => panic!("no end: {other:?}"),
    }
}

fn record(number: u64, held_inputs: Vec<u64>, settled_keys: Vec<RepeatKey>) -> StateWrite {
    StateWrite::Record {
        number,
        content: Bytes::from_static(b"step"),
        held_inputs,
        settled_keys,
    }
}

#[test]
fn a_key_stands_for_one_content() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    sent(&mut journal);
    let computer = identity("computer", b"mark");
    assert_eq!(
        intend(&mut journal, &computer, b"make"),
        Accepted::Known(Known::NotKnownYet)
    );
    assert_eq!(intend(&mut journal, &computer, b"other"), Accepted::KeyUsed);
}

#[test]
fn a_record_that_names_an_open_key_keeps_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    let Taken::New(said) = journal
        .host_said(BRAIN, "say", b"", &HostSaid::default(), 1)
        .unwrap()
    else {
        panic!("not taken");
    };
    let write = record(1, vec![said.input.number], vec![key.clone()]);
    assert_eq!(journal.write_state(BRAIN, &write).unwrap(), Stored::OpenKey);
    let kept = journal.kept(BRAIN).unwrap().unwrap();
    assert_eq!(
        (
            kept.records.len(),
            kept.inputs.len(),
            kept.start.next_record
        ),
        (0, 1, 1)
    );
}

#[test]
fn a_host_key_stands_for_its_call_for_seven_days() {
    let week = 7 * 24 * 60 * 60 * 1_000_000_000;
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let first = HostSaid::default();
    let mut say = |said: &HostSaid, at| {
        journal
            .host_said(BRAIN, "say", &said.encode_to_vec(), said, at)
            .unwrap()
    };
    assert!(matches!(say(&first, 0), Taken::New(_)));
    assert_eq!(say(&first, week), Taken::Before(1));
    let other = HostSaid {
        source: "other".to_owned(),
        ..HostSaid::default()
    };
    assert_eq!(say(&other, week), Taken::OtherContent);
    assert!(matches!(say(&first, week + 1), Taken::New(_)));
}

#[test]
fn a_halt_stays_until_a_resume_names_it() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let (first, effects) = journal.halt("host", "one", 1).unwrap();
    assert_eq!(effects.inputs.len(), 1);
    let (second, effects) = journal.halt("host", "two", 2).unwrap();
    assert_eq!(effects.inputs.len(), 0, "the body was halted already");

    drop(journal);
    let mut journal = open(folder.path());
    let state = journal.halt_state().unwrap();
    assert_eq!((state.halted, state.number), (true, second));
    let computer = identity("computer", b"mark");
    assert_eq!(intend(&mut journal, &computer, b"make"), Accepted::Halted);

    assert_eq!(journal.resume(0).unwrap(), Resumed::NoSuchHalt);
    assert_eq!(journal.resume(second + 1).unwrap(), Resumed::NoSuchHalt);
    assert!(matches!(
        journal.resume(first).unwrap(),
        Resumed::NewerHalt(_)
    ));
    assert!(journal.halt_state().unwrap().halted);
    assert!(matches!(journal.resume(second).unwrap(), Resumed::Done(_)));
    assert!(matches!(journal.resume(first).unwrap(), Resumed::Done(_)));
    assert!(!journal.halt_state().unwrap().halted);
    let (_, effects) = journal.halt("host", "three", 3).unwrap();
    assert_eq!(effects.inputs.len(), 1, "the body became halted again");
}

#[test]
fn what_ran_out_of_time_is_still_stopped_and_answered_late() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal
        .give_up(UNIT, &[(key.clone(), 1)], GivenUp::AwayTooLong, 1)
        .unwrap();
    assert_eq!(reason(&mut journal), EndReason::AwayTooLong);
    assert_eq!(journal.open_of(UNIT).unwrap(), Vec::new());
    assert_eq!(
        journal
            .write_state(BRAIN, &record(1, Vec::new(), vec![key.clone()]))
            .unwrap(),
        Stored::Yes
    );

    // Settled, and still to be stopped: it may run.
    let (_, effects) = journal.halt("host", "stop", 2).unwrap();
    assert_eq!(effects.stops.len(), 1);

    let effects = journal
        .running(UNIT, &key, 1, &Running::default(), 3)
        .unwrap();
    assert_eq!(effects.stops.len(), 1);
    assert!(matches!(
        effects.inputs.as_slice(),
        [late] if matches!(
            &late.input.what,
            Some(What::LateAnswer(answer)) if matches!(answer.answer, Some(Answer::Running(_)))
        )
    ));
    let again = journal
        .running(UNIT, &key, 1, &Running::default(), 4)
        .unwrap();
    assert_eq!(again.inputs, Vec::new(), "it is said once");
    assert_eq!(journal.due(UNIT).unwrap().forget, Vec::new());

    let done = End {
        outcome: Outcome::Done.into(),
        ..End::default()
    };
    let effects = journal.ended(UNIT, &key, 1, &done, 5).unwrap();
    assert_eq!((effects.inputs.len(), effects.ends.len()), (1, 0));
    assert_eq!(journal.due(UNIT).unwrap().forget, vec![key.clone()]);
}

#[test]
fn what_was_heard_to_run_and_is_not_known_is_uncertain() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal
        .running(UNIT, &key, 1, &Running::default(), 1)
        .unwrap();
    journal.not_started(UNIT, &key, 1, 2).unwrap();
    assert_eq!(reason(&mut journal), EndReason::MemoryLost);
}

#[test]
fn a_report_of_an_earlier_sending_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal.not_started(UNIT, &key, 1, 1).unwrap();
    sent(&mut journal);
    journal.not_started(UNIT, &key, 1, 2).unwrap();
    assert_eq!(journal.open_of(UNIT).unwrap(), vec![(key.clone(), 2)]);
}

#[test]
fn another_thing_behind_the_unit_is_not_asked() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    sent(&mut journal);
    let registration = journal
        .registered(UNIT, &identity("other", b"mark"), 1)
        .unwrap();
    assert_eq!(registration.ask, Vec::new());
    assert_eq!(reason(&mut journal), EndReason::OtherIdentity);
}

#[test]
fn a_thing_with_no_mark_cannot_be_looked_in() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let markless = identity("computer", b"");
    intend(&mut journal, &markless, b"make");
    let registration = journal.registered(UNIT, &markless, 1).unwrap();
    assert_eq!(registration.ask, Vec::new());
    assert_eq!(reason(&mut journal), EndReason::NoLookup);
}

#[test]
fn a_second_core_cannot_open_the_journal() {
    let folder = tempfile::tempdir().unwrap();
    let _first = open(folder.path());
    assert!(Journal::open(folder.path(), Options::default()).is_err());
}

#[test]
fn a_cancel_and_a_halt_are_still_due_after_a_restart() {
    for halt in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = open(folder.path());
        let key = key(&mut journal);
        sent(&mut journal);
        if halt {
            journal.halt("host", "stop", 1).unwrap();
            journal.resume(1).unwrap();
        } else {
            journal.cancel(BRAIN, &key).unwrap();
        }
        drop(journal);
        let mut journal = open(folder.path());
        let due = journal.due(UNIT).unwrap().stops;
        assert!(matches!(due.as_slice(), [stop] if stop.halt == halt));
        let registration = journal
            .registered(UNIT, &identity("computer", b"mark"), 2)
            .unwrap();
        assert_eq!(registration.effects.stops, due);
    }
}

#[test]
fn a_settled_key_is_to_be_forgotten_until_the_connection_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    let done = End {
        outcome: Outcome::Done.into(),
        ..End::default()
    };
    journal.ended(UNIT, &key, 1, &done, 1).unwrap();
    journal
        .write_state(BRAIN, &record(1, Vec::new(), vec![key.clone()]))
        .unwrap();
    let computer = identity("computer", b"mark");
    for _ in 0..2 {
        let registration = journal.registered(UNIT, &computer, 2).unwrap();
        assert_eq!(registration.forget, vec![key.clone()]);
    }
    journal.forgotten(UNIT, std::slice::from_ref(&key)).unwrap();
    let registration = journal.registered(UNIT, &computer, 3).unwrap();
    assert_eq!(registration.forget, Vec::new());
}

fn done() -> End {
    End {
        outcome: Outcome::Done.into(),
        ..End::default()
    }
}

fn late_answers(inputs: &[adam_core::journal::BrainInput]) -> Vec<Answer> {
    inputs
        .iter()
        .filter_map(|input| match &input.input.what {
            Some(What::LateAnswer(late)) => late.answer.clone(),
            _ => None,
        })
        .collect()
}

#[test]
fn what_ran_and_ran_out_of_time_is_never_said_not_to_have_started() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal
        .running(UNIT, &key, 1, &Running::default(), 1)
        .unwrap();
    journal
        .give_up(UNIT, &[(key.clone(), 1)], GivenUp::AwayTooLong, 2)
        .unwrap();
    let effects = journal.not_started(UNIT, &key, 1, 3).unwrap();
    assert_eq!(effects.inputs, Vec::new());
    assert_eq!(effects.not_started, Vec::new());
    assert_eq!(reason(&mut journal), EndReason::AwayTooLong);
    let computer = identity("computer", b"mark");
    let registration = journal.registered(UNIT, &computer, 4).unwrap();
    assert_eq!(registration.ask, Vec::new(), "nothing more is asked");
}

#[test]
fn what_was_said_late_to_run_is_not_then_said_not_to_have_started() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal
        .give_up(UNIT, &[(key.clone(), 1)], GivenUp::NoAnswer, 1)
        .unwrap();
    let effects = journal
        .running(UNIT, &key, 1, &Running::default(), 2)
        .unwrap();
    assert!(matches!(
        late_answers(&effects.inputs).as_slice(),
        [Answer::Running(_)]
    ));
    let effects = journal.not_started(UNIT, &key, 1, 3).unwrap();
    assert_eq!(effects.inputs, Vec::new());
}

#[test]
fn what_was_said_to_run_is_not_given_up_for_want_of_an_answer() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    let computer = identity("computer", b"mark");
    journal
        .running(UNIT, &key, 1, &Running::default(), 1)
        .unwrap();
    let open = [(key.clone(), 1)];
    let effects = journal.give_up(UNIT, &open, GivenUp::NoAnswer, 2).unwrap();
    assert_eq!(effects.ends, Vec::new());
    assert_eq!(effects.inputs, Vec::new());
    // It is asked again after the next registration, and silent then.
    journal.registered(UNIT, &computer, 3).unwrap();
    journal.give_up(UNIT, &open, GivenUp::NoAnswer, 4).unwrap();
    assert_eq!(reason(&mut journal), EndReason::NoAnswer);
}

#[test]
fn what_never_ran_and_ran_out_of_time_is_answered_not_started() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal
        .give_up(UNIT, &[(key.clone(), 1)], GivenUp::NoAnswer, 1)
        .unwrap();
    let effects = journal.not_started(UNIT, &key, 1, 2).unwrap();
    assert!(matches!(
        late_answers(&effects.inputs).as_slice(),
        [Answer::NotStarted(_)]
    ));
}

#[test]
fn a_brain_cannot_touch_the_keys_of_another() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    journal.brain_start("other").unwrap();
    sent(&mut journal);
    let computer = identity("computer", b"mark");
    let stolen = request("other", &key, &computer, b"make");
    assert_eq!(journal.intend(&[stolen]).unwrap(), [Accepted::NotOwnKey]);
    assert_eq!(journal.cancel("other", &key).unwrap().stops, Vec::new());
    assert_eq!(journal.due(UNIT).unwrap().stops, Vec::new());
    journal.ended(UNIT, &key, 1, &done(), 1).unwrap();
    assert_eq!(journal.state_of("other", &key).unwrap(), Known::NotStarted);
    let write = record(1, Vec::new(), vec![key.clone()]);
    assert_eq!(
        journal.write_state("other", &write).unwrap(),
        Stored::ForeignKey
    );
    assert_eq!(journal.kept("other").unwrap().unwrap().start.next_record, 1);
    assert_eq!(journal.state_of(BRAIN, &key).unwrap(), Known::Ended(done()));
}

#[test]
fn a_number_too_large_to_be_one_is_refused_and_nothing_else() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    for write in [
        record(u64::MAX, Vec::new(), Vec::new()),
        record(1, vec![u64::MAX], Vec::new()),
        StateWrite::Snapshot {
            up_to: u64::MAX,
            content: Bytes::new(),
        },
    ] {
        assert_eq!(
            journal.write_state(BRAIN, &write).unwrap(),
            Stored::WrongNumber,
            "{write:?}"
        );
    }
    assert_eq!(journal.kept(BRAIN).unwrap().unwrap().records, Vec::new());
}

#[test]
fn a_record_number_stands_for_one_content() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let write = record(1, Vec::new(), Vec::new());
    assert_eq!(journal.write_state(BRAIN, &write).unwrap(), Stored::Yes);
    assert_eq!(journal.write_state(BRAIN, &write).unwrap(), Stored::Yes);
    let other = StateWrite::Record {
        number: 1,
        content: Bytes::from_static(b"other"),
        held_inputs: Vec::new(),
        settled_keys: Vec::new(),
    };
    assert_eq!(
        journal.write_state(BRAIN, &other).unwrap(),
        Stored::WrongNumber
    );
}

#[test]
fn a_snapshot_names_the_last_record_and_takes_the_place_of_the_records() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    for number in [1, 2] {
        let write = record(number, Vec::new(), Vec::new());
        journal.write_state(BRAIN, &write).unwrap();
    }
    let snapshot = |up_to| StateWrite::Snapshot {
        up_to,
        content: Bytes::from_static(b"all"),
    };
    for wrong in [0, 1, 3] {
        assert_eq!(
            journal.write_state(BRAIN, &snapshot(wrong)).unwrap(),
            Stored::WrongNumber,
            "{wrong}"
        );
    }
    assert_eq!(journal.kept(BRAIN).unwrap().unwrap().records.len(), 2);
    assert_eq!(
        journal.write_state(BRAIN, &snapshot(2)).unwrap(),
        Stored::Yes
    );
    let kept = journal.kept(BRAIN).unwrap().unwrap();
    assert_eq!(kept.records, Vec::new());
    assert_eq!(kept.snapshot, Some((2, Bytes::from_static(b"all"))));
}

#[test]
fn a_cancel_after_a_halt_leaves_it_a_halt() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal.halt("host", "stop", 1).unwrap();
    let effects = journal.cancel(BRAIN, &key).unwrap();
    assert!(matches!(effects.stops.as_slice(), [stop] if stop.halt));
}

#[test]
fn what_was_to_be_stopped_and_did_not_start_ends_cancelled() {
    for (halt, reason) in [(false, EndReason::Cancel), (true, EndReason::Halt)] {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = open(folder.path());
        let key = key(&mut journal);
        sent(&mut journal);
        if halt {
            journal.halt("host", "stop", 1).unwrap();
        } else {
            journal.cancel(BRAIN, &key).unwrap();
        }
        let effects = journal.not_started(UNIT, &key, 1, 2).unwrap();
        assert!(matches!(
            effects.ends.as_slice(),
            [ending] if ending.end.outcome() == Outcome::Cancelled && ending.end.reason() == reason
        ));
        assert_eq!(
            effects.not_started,
            Vec::new(),
            "it is not to be sent again"
        );
    }
}

#[test]
fn a_sending_that_did_not_start_is_told_to_its_brain() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    let effects = journal.not_started(UNIT, &key, 1, 1).unwrap();
    assert_eq!(
        effects.not_started,
        [Unstarted {
            brain: BRAIN.to_owned(),
            key
        }]
    );
}

#[test]
fn what_nobody_can_tell_is_uncertain() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal.unknown(UNIT, &key, 1, 1).unwrap();
    assert_eq!(reason(&mut journal), EndReason::Unknown);
    assert_eq!(journal.open_of(UNIT).unwrap(), Vec::new());
}

/// A way in which an open action becomes uncertain.
type Way = fn(&mut Journal, &RepeatKey);

#[test]
fn what_is_uncertain_ends_where_it_was_last_told() {
    let unknown = |journal: &mut Journal, key: &RepeatKey| {
        journal.unknown(UNIT, key, 1, 3).unwrap();
    };
    let lost = |journal: &mut Journal, key: &RepeatKey| {
        let running = Running::default();
        journal.running(UNIT, key, 1, &running, 2).unwrap();
        journal.not_started(UNIT, key, 1, 3).unwrap();
    };
    let away = |journal: &mut Journal, key: &RepeatKey| {
        let sendings = [(key.clone(), 1)];
        journal
            .give_up(UNIT, &sendings, GivenUp::AwayTooLong, 3)
            .unwrap();
    };
    let another = |journal: &mut Journal, _: &RepeatKey| {
        journal
            .registered(UNIT, &identity("other", b"mark"), 3)
            .unwrap();
    };
    let ways: [Way; 4] = [unknown, lost, away, another];
    for ends in ways {
        for told in [&[][..], &[4, 7]] {
            let folder = tempfile::tempdir().unwrap();
            let mut journal = open(folder.path());
            let key = key(&mut journal);
            sent(&mut journal);
            for position in told {
                journal.reached(&key, *position);
            }
            ends(&mut journal, &key);
            let Known::Ended(end) = journal.state_of(BRAIN, &key).unwrap() else {
                panic!("no end");
            };
            assert_eq!(end.outcome(), Outcome::Uncertain);
            assert_eq!(end.position, told.last().copied(), "{end:?}");
        }
    }
}

#[test]
fn an_end_that_cannot_be_looked_up_says_so_and_is_not_asked_again() {
    for registers in [false, true] {
        let folder = tempfile::tempdir().unwrap();
        let mut journal = open(folder.path());
        let key = key(&mut journal);
        let computer = identity("computer", b"mark");
        let mut request = request(BRAIN, &key, &computer, b"make");
        request.end_can_be_looked_up = false;
        journal.intend(&[request]).unwrap();
        if registers {
            journal.registered(UNIT, &computer, 1).unwrap();
        } else {
            journal
                .give_up(UNIT, &[(key.clone(), 1)], GivenUp::NoAnswer, 1)
                .unwrap();
        }
        assert_eq!(reason(&mut journal), EndReason::NoLookup);
        let again = journal.registered(UNIT, &computer, 2).unwrap();
        assert_eq!(again.ask, Vec::new());
    }
}

#[test]
fn a_report_of_another_unit_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let key = key(&mut journal);
    sent(&mut journal);
    journal.ended("other", &key, 1, &done(), 1).unwrap();
    journal.not_started("other", &key, 1, 1).unwrap();
    journal.unknown("other", &key, 1, 1).unwrap();
    journal
        .running("other", &key, 1, &Running::default(), 1)
        .unwrap();
    journal
        .give_up("other", &[(key.clone(), 1)], GivenUp::NoAnswer, 1)
        .unwrap();
    assert_eq!(journal.state_of(BRAIN, &key).unwrap(), Known::NotKnownYet);
}

/// Counts the writes that say a sending runs.
struct CountRunning(Arc<AtomicU32>);

impl Stops for CountRunning {
    fn at(&self, write: Write, side: Side) {
        if (write, side) == (Write::Running, Side::After) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[test]
fn that_a_sending_runs_is_written_once() {
    let folder = tempfile::tempdir().unwrap();
    let written = Arc::new(AtomicU32::new(0));
    let options = Options {
        stops: Some(Box::new(CountRunning(Arc::clone(&written)))),
        ..Options::default()
    };
    let mut journal = Journal::open(folder.path(), options).unwrap();
    let key = key(&mut journal);
    sent(&mut journal);
    for _ in 0..3 {
        journal
            .running(UNIT, &key, 1, &Running::default(), 1)
            .unwrap();
    }
    assert_eq!(written.load(Ordering::SeqCst), 1);
    journal.cancel(BRAIN, &key).unwrap();
    let effects = journal
        .running(UNIT, &key, 1, &Running::default(), 2)
        .unwrap();
    assert_eq!(effects.stops.len(), 1, "the stop is sent again");
}

#[test]
fn ends_come_in_the_order_the_actions_were_first_sent() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let computer = identity("computer", b"mark");
    let keys = ["a", "b", "c"].map(|name| key_of(&mut journal, BRAIN, name));
    for key in &keys {
        journal
            .intend(&[request(BRAIN, key, &computer, b"make")])
            .unwrap();
    }
    for key in keys.iter().rev() {
        journal.ended(UNIT, key, 1, &done(), 1).unwrap();
    }
    let ends: Vec<_> = journal
        .kept(BRAIN)
        .unwrap()
        .unwrap()
        .ends
        .into_iter()
        .map(|ending| ending.key)
        .collect();
    assert_eq!(ends, keys);
}

#[test]
fn a_halt_says_who_halted_and_why() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    journal.halt("eyes", "a hand is in the way", 1).unwrap();
    drop(journal);
    let state = open(folder.path()).halt_state().unwrap();
    assert_eq!(
        (state.by.as_str(), state.reason.as_str()),
        ("eyes", "a hand is in the way")
    );
}

#[test]
fn a_brain_that_has_not_started_is_answered_and_the_body_goes_on() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    let said = journal
        .host_said("nobody", "say", b"", &HostSaid::default(), 1)
        .unwrap();
    assert_eq!(said, Taken::NoSuchBrain);
    let cancelled = journal
        .host_cancel("nobody", "cancel", b"", &HostCancel::default(), 1)
        .unwrap();
    assert_eq!(cancelled, Taken::NoSuchBrain);
}

#[test]
fn an_empty_journal_beside_its_log_is_not_taken_for_a_new_one() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::write(folder.path().join("journal.db"), b"").unwrap();
    std::fs::write(folder.path().join("journal.db-wal"), b"left over").unwrap();
    assert!(Journal::open(folder.path(), Options::default()).is_err());
}
