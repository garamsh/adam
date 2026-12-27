//! The rules of the journal that a run without a death does not come to.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;

use adam_contract::core::v1alpha1::{End, EndReason, Identity, Outcome};
use adam_contract::plugin::v1alpha1::{HostSaid, Running, input::What, late_answer::Answer};
use adam_core::journal::actions::{Accepted, GivenUp, Known, Request};
use adam_core::journal::brains::{StateWrite, Stored, Taken};
use adam_core::journal::halt::Resumed;
use adam_core::journal::{Journal, Options};
use adam_core::key::RepeatKey;
use bytes::Bytes;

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

fn key() -> RepeatKey {
    RepeatKey::parse("make").unwrap()
}

fn intend(journal: &mut Journal, identity: &Identity, content: &[u8]) -> Accepted {
    let key = key();
    let request = Request {
        brain: BRAIN,
        key: &key,
        unit: UNIT,
        identity,
        device: "desk.command",
        action_type: "start",
        content,
        end_can_be_looked_up: true,
    };
    journal.intend(&[request]).unwrap().remove(0)
}

/// An action that was sent to `computer`.
fn sent(journal: &mut Journal) {
    let accepted = intend(journal, &identity("computer", b"mark"), b"make");
    assert!(matches!(accepted, Accepted::Send(_)), "{accepted:?}");
}

fn reason(journal: &mut Journal) -> EndReason {
    match journal.state_of(BRAIN, &key()).unwrap() {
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
    sent(&mut journal);
    let Taken::New(said) = journal
        .host_said(BRAIN, "say", &HostSaid::default(), 1)
        .unwrap()
    else {
        panic!("not taken");
    };
    let write = record(1, vec![said.input.number], vec![key()]);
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
    let mut say = |said: &HostSaid, at| journal.host_said(BRAIN, "say", said, at).unwrap();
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
    sent(&mut journal);
    journal
        .give_up(&[(key(), 1)], GivenUp::AwayTooLong, 1)
        .unwrap();
    assert_eq!(reason(&mut journal), EndReason::AwayTooLong);
    assert_eq!(journal.open_of(UNIT).unwrap(), Vec::new());
    assert_eq!(
        journal
            .write_state(BRAIN, &record(1, Vec::new(), vec![key()]))
            .unwrap(),
        Stored::Yes
    );

    // Settled, and still to be stopped: it may run.
    let (_, effects) = journal.halt("host", "stop", 2).unwrap();
    assert_eq!(effects.stops.len(), 1);

    let effects = journal.running(&key(), 1, &Running::default(), 3).unwrap();
    assert_eq!(effects.stops.len(), 1);
    assert!(matches!(
        effects.inputs.as_slice(),
        [late] if matches!(
            &late.input.what,
            Some(What::LateAnswer(answer)) if matches!(answer.answer, Some(Answer::Running(_)))
        )
    ));
    let again = journal.running(&key(), 1, &Running::default(), 4).unwrap();
    assert_eq!(again.inputs, Vec::new(), "it is said once");
    assert_eq!(journal.due(UNIT).unwrap().forget, Vec::new());

    let done = End {
        outcome: Outcome::Done.into(),
        ..End::default()
    };
    let effects = journal.ended(&key(), 1, &done, 5).unwrap();
    assert_eq!((effects.inputs.len(), effects.ends.len()), (1, 0));
    assert_eq!(journal.due(UNIT).unwrap().forget, vec![key()]);
}

#[test]
fn what_was_heard_to_run_and_is_not_known_is_uncertain() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    sent(&mut journal);
    journal.running(&key(), 1, &Running::default(), 1).unwrap();
    journal.not_started(&key(), 1, 2).unwrap();
    assert_eq!(reason(&mut journal), EndReason::MemoryLost);
}

#[test]
fn a_report_of_an_earlier_sending_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let mut journal = open(folder.path());
    sent(&mut journal);
    journal.not_started(&key(), 1, 1).unwrap();
    sent(&mut journal);
    journal.not_started(&key(), 1, 2).unwrap();
    assert_eq!(journal.open_of(UNIT).unwrap(), vec![(key(), 2)]);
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
        sent(&mut journal);
        if halt {
            journal.halt("host", "stop", 1).unwrap();
            journal.resume(1).unwrap();
        } else {
            journal.cancel(BRAIN, &key()).unwrap();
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
    sent(&mut journal);
    let done = End {
        outcome: Outcome::Done.into(),
        ..End::default()
    };
    journal.ended(&key(), 1, &done, 1).unwrap();
    journal
        .write_state(BRAIN, &record(1, Vec::new(), vec![key()]))
        .unwrap();
    let computer = identity("computer", b"mark");
    for _ in 0..2 {
        let registration = journal.registered(UNIT, &computer, 2).unwrap();
        assert_eq!(registration.forget, vec![key()]);
    }
    journal.forgotten(UNIT, &[key()]).unwrap();
    let registration = journal.registered(UNIT, &computer, 3).unwrap();
    assert_eq!(registration.forget, Vec::new());
}
