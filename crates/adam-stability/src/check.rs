//! The judgement of a run: what has to hold after the faults, from what the run left behind.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use adam_contract::body::v1alpha1::event::Data;
use adam_contract::core::v1alpha1::Outcome as End;

use crate::model::{Call, Outcome, answer_of};
use crate::script::{HELD_FROM, LASTING_FROM, Task};
use crate::subject::Events;

/// One way a run failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The number is not in the file: the work of an input was lost.
    Missing(u32),
    /// The number is there more than once: its command ran twice.
    Repeated(u32, usize),
    /// The file holds a line that no command of the script writes.
    Unknown(String),
    /// The input was not answered exactly once.
    Answers(u32, usize),
    /// The edited files are not those of a run without a fault.
    Edited,
    /// An action was sent twice under one repeat key with one sending number.
    SentTwice(String, u32),
    /// The model asked for a call and no later request said how it ended.
    NotTold(String),
    /// Actions that ran this ended, and the brain was told of fewer.
    EndNotTold(String),
    /// Actions that ran this ended `uncertain`, and the brain was told so of fewer.
    UncertainNotTold(String),
}

impl fmt::Display for Failure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Missing(number) => write!(out, "number {number} is missing"),
            Failure::Repeated(number, times) => {
                write!(out, "number {number} is there {times} times")
            }
            Failure::Unknown(line) => write!(out, "the line {line:?} belongs to no command"),
            Failure::Answers(number, times) => {
                write!(out, "input {number} was answered {times} times")
            }
            Failure::Edited => out.write_str("the edited files differ from a run without a fault"),
            Failure::SentTwice(key, sending) => {
                write!(out, "the action {key} was sent twice as sending {sending}")
            }
            Failure::NotTold(call) => write!(out, "the brain never told what came of {call}"),
            Failure::EndNotTold(what) => write!(out, "an end of {what} did not reach the brain"),
            Failure::UncertainNotTold(what) => {
                write!(out, "an uncertain end of {what} was not told to the brain")
            }
        }
    }
}

/// What a run left behind.
#[derive(Debug, Clone, Default)]
pub struct Run {
    /// The content of the file the commands add to.
    pub numbers: String,
    /// The content of the files the edits change, in the order of their tasks.
    pub edited: String,
    /// The texts the body said, in order.
    pub said: Vec<String>,
    /// The repeat key and sending number of each `action_sent` event of an action that has an intent,
    /// each event once.
    pub sent: Vec<(String, u32)>,
}

/// What a call puts into the arguments of its action. A wait has nothing of its own.
fn mark_of(call: &Call) -> Option<&str> {
    match call {
        Call::Run { command, .. } => Some(command),
        Call::Edit { new, .. } => Some(new),
        Call::ToolServer { arguments } => Some(arguments),
        Call::Wait => None,
    }
}

/// The calls of the tasks that a row cancels or halts, whose ends no model hears of.
fn is_held(call: &Call) -> bool {
    mark_of(call)
        .and_then(Task::of)
        .is_some_and(|task| (HELD_FROM..LASTING_FROM).contains(&task.number))
}

/// Every way an end did not reach the brain: the events say which actions ended and how, and the
/// exchanges of the model say what the brain told it. That every action has its end is not to be seen
/// here: one that never started has none, and the event of an end is left out when the disk is full or
/// the core dies right before it. The core's own list of open actions tells it, and a row waits until
/// that is empty.
pub fn judge_ends(events: &Events, exchanges: &[(Call, Option<Outcome>)]) -> Vec<Failure> {
    let mut sent = BTreeMap::new();
    let mut ends = BTreeMap::new();
    for data in events.data() {
        match data {
            Data::ActionSent(one) => {
                let arguments = one.content.as_ref().map_or_else(String::new, |content| {
                    String::from_utf8_lossy(&content.arguments).into_owned()
                });
                sent.insert(one.repeat_key.clone(), arguments);
            }
            Data::ActionEnded(one) => {
                let outcome = one.end.as_ref().map(|end| end.outcome());
                ends.insert(one.repeat_key.clone(), outcome);
            }
            _ => {}
        }
    }
    let mut failures: Vec<Failure> = exchanges
        .iter()
        .filter(|(call, outcome)| {
            matches!(outcome, None | Some(Outcome::StillRunning)) && !is_held(call)
        })
        .map(|(call, _)| Failure::NotTold(format!("{call:?}")))
        .collect();
    // The same command is asked for again after some ends, so they are counted by what they run. An
    // edit is not: the brain looks an uncertain write up in the file and does it again by itself.
    let marks: BTreeSet<&str> = exchanges
        .iter()
        .filter(|(call, _)| !is_held(call) && !matches!(call, Call::Edit { .. }))
        .filter_map(|(call, _)| mark_of(call))
        .collect();
    for mark in marks {
        let of_mark = |key: &&String| sent.get(*key).is_some_and(|text| text.contains(mark));
        let ended = ends.keys().filter(of_mark).count();
        let uncertain = ends
            .iter()
            .filter(|(key, end)| of_mark(key) && **end == Some(End::Uncertain))
            .count();
        let told: Vec<&Outcome> = exchanges
            .iter()
            .filter(|(call, _)| mark_of(call) == Some(mark))
            .filter_map(|(_, outcome)| outcome.as_ref())
            .collect();
        if told.len() < ended {
            failures.push(Failure::EndNotTold(mark.to_owned()));
        }
        if told
            .iter()
            .filter(|one| ***one == Outcome::Uncertain)
            .count()
            < uncertain
        {
            failures.push(Failure::UncertainNotTold(mark.to_owned()));
        }
    }
    failures
}

/// Every way `run` failed for the inputs of `tasks`, in the order they were given, none for a run
/// that lost nothing and did nothing twice.
pub fn judge(run: &Run, tasks: &[Task]) -> Vec<Failure> {
    let mut lines: BTreeMap<&str, usize> = BTreeMap::new();
    for line in run.numbers.lines() {
        *lines.entry(line).or_default() += 1;
    }
    let mut failures = Vec::new();
    for task in tasks.iter().filter(|task| task.number < HELD_FROM) {
        match lines.remove(task.number.to_string().as_str()) {
            None => failures.push(Failure::Missing(task.number)),
            Some(1) => {}
            Some(times) => failures.push(Failure::Repeated(task.number, times)),
        }
        let answer = answer_of(task);
        // One text may answer several inputs, each in a line of its own.
        let lines = run.said.iter().flat_map(|text| text.lines());
        let times = lines.filter(|line| **line == answer).count();
        if times != 1 {
            failures.push(Failure::Answers(task.number, times));
        }
    }
    failures.extend(
        lines
            .into_keys()
            .map(|line| Failure::Unknown(line.to_owned())),
    );
    let edits = tasks.iter().filter(|task| !task.is_one_command());
    let edited: String = edits.map(|task| task.edit().1).collect();
    if run.edited != edited {
        failures.push(Failure::Edited);
    }
    let mut sent = BTreeSet::new();
    failures.extend(
        run.sent
            .iter()
            .filter(|one| !sent.insert(*one))
            .map(|(key, sending)| Failure::SentTwice(key.clone(), *sending)),
    );
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean() -> Run {
        Run {
            numbers: Task::all()
                .map(|task| format!("{}\n", task.number))
                .collect(),
            edited: Task::all().map(|task| task.edit().1).collect(),
            said: Task::all().map(|task| answer_of(&task)).collect(),
            sent: vec![("b-1".to_owned(), 1), ("b-1".to_owned(), 2)],
        }
    }

    fn all() -> Vec<Task> {
        Task::all().collect()
    }

    #[test]
    fn a_run_that_did_everything_once_passes() {
        assert_eq!(judge(&clean(), &all()), []);
    }

    #[test]
    fn a_lost_line_is_found() {
        let mut run = clean();
        run.numbers = run.numbers.replace("\n7\n", "\n");

        assert_eq!(judge(&run, &all()), [Failure::Missing(7)]);
    }

    #[test]
    fn a_command_that_ran_twice_is_found() {
        let mut run = clean();
        run.numbers.push_str("7\n");

        assert_eq!(judge(&run, &all()), [Failure::Repeated(7, 2)]);
    }

    #[test]
    fn a_torn_line_is_found() {
        let mut run = clean();
        run.numbers.push_str("5 0\n");

        assert_eq!(judge(&run, &all()), [Failure::Unknown("5 0".to_owned())]);
    }

    #[test]
    fn an_input_answered_twice_or_never_is_found() {
        let mut run = clean();
        run.said[0] = "done 2".to_owned();

        assert_eq!(
            judge(&run, &all()),
            [Failure::Answers(1, 0), Failure::Answers(2, 2)]
        );
    }

    #[test]
    fn one_sending_that_was_made_twice_is_found() {
        let mut run = clean();
        run.sent.push(("b-1".to_owned(), 2));

        assert_eq!(
            judge(&run, &all()),
            [Failure::SentTwice("b-1".to_owned(), 2)]
        );
    }

    #[test]
    fn a_lost_edit_is_found() {
        let mut run = clean();
        run.edited = Task::all().map(|task| task.edit().0).collect();

        assert_eq!(judge(&run, &all()), [Failure::Edited]);
    }
}
