//! The judgement of a run: what has to hold after the faults, from what the run left behind.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::model::answer_of;
use crate::script::Task;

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
    /// The edited file is not the one of a run without a fault.
    Edited,
    /// An action was sent twice under one repeat key with one sending number.
    SentTwice(String, u32),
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
            Failure::Edited => out.write_str("the edited file differs from a run without a fault"),
            Failure::SentTwice(key, sending) => {
                write!(out, "the action {key} was sent twice as sending {sending}")
            }
        }
    }
}

/// What a run left behind.
#[derive(Debug, Clone, Default)]
pub struct Run {
    /// The content of the file the commands add to.
    pub numbers: String,
    /// The content of the file the edits change.
    pub edited: String,
    /// The texts the body said, in order.
    pub said: Vec<String>,
    /// The repeat key and sending number of each `action_sent` event, each event once.
    pub sent: Vec<(String, u32)>,
}

/// Every way `run` failed, none for a run that lost nothing and did nothing twice.
pub fn judge(run: &Run) -> Vec<Failure> {
    let mut lines: BTreeMap<&str, usize> = BTreeMap::new();
    for line in run.numbers.lines() {
        *lines.entry(line).or_default() += 1;
    }
    let mut failures = Vec::new();
    for task in Task::all() {
        match lines.remove(task.number.to_string().as_str()) {
            None => failures.push(Failure::Missing(task.number)),
            Some(1) => {}
            Some(times) => failures.push(Failure::Repeated(task.number, times)),
        }
        let answer = answer_of(&task);
        let times = run.said.iter().filter(|text| **text == answer).count();
        if times != 1 {
            failures.push(Failure::Answers(task.number, times));
        }
    }
    failures.extend(
        lines
            .into_keys()
            .map(|line| Failure::Unknown(line.to_owned())),
    );
    if run.edited != Task::edited_file_after() {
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
            edited: Task::edited_file_after(),
            said: Task::all().map(|task| answer_of(&task)).collect(),
            sent: vec![("b-1".to_owned(), 1), ("b-1".to_owned(), 2)],
        }
    }

    #[test]
    fn a_run_that_did_everything_once_passes() {
        assert_eq!(judge(&clean()), []);
    }

    #[test]
    fn a_lost_line_is_found() {
        let mut run = clean();
        run.numbers = run.numbers.replace("\n7\n", "\n");

        assert_eq!(judge(&run), [Failure::Missing(7)]);
    }

    #[test]
    fn a_command_that_ran_twice_is_found() {
        let mut run = clean();
        run.numbers.push_str("7\n");

        assert_eq!(judge(&run), [Failure::Repeated(7, 2)]);
    }

    #[test]
    fn a_torn_line_is_found() {
        let mut run = clean();
        run.numbers.push_str("5 0\n");

        assert_eq!(judge(&run), [Failure::Unknown("5 0".to_owned())]);
    }

    #[test]
    fn an_input_answered_twice_or_never_is_found() {
        let mut run = clean();
        run.said[0] = "done 2".to_owned();

        assert_eq!(
            judge(&run),
            [Failure::Answers(1, 0), Failure::Answers(2, 2)]
        );
    }

    #[test]
    fn one_sending_that_was_made_twice_is_found() {
        let mut run = clean();
        run.sent.push(("b-1".to_owned(), 2));

        assert_eq!(judge(&run), [Failure::SentTwice("b-1".to_owned(), 2)]);
    }

    #[test]
    fn a_lost_edit_is_found() {
        let mut run = clean();
        run.edited = Task::edited_file_before();

        assert_eq!(judge(&run), [Failure::Edited]);
    }
}
