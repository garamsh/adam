//! What the fake model answers. It is a function of the request alone, so that two runs whose
//! requests are the same get the same answers. It knows nothing of a provider's wire form: the
//! server that speaks one turns a request into the steps of the current task and a reply back.

use crate::script::{EDITED_FILE, RUN_WAIT_SECONDS, Task};

/// A tool call the model asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Call {
    /// The tool `run`, with the time it waits.
    Run {
        /// What the shell runs.
        command: String,
        /// How long `run` waits for the end.
        wait_seconds: u32,
    },
    /// The tool `wait`, on the command of the last `run`.
    Wait,
    /// The tool `edit`.
    Edit {
        /// The file.
        path: String,
        /// The text it replaces.
        old: String,
        /// The text it puts there.
        new: String,
    },
}

/// What came of a call, as the request tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// It ended, with this output.
    Done(String),
    /// The command goes on.
    StillRunning,
    /// Whether it happened cannot be known. A command that ended so counts as running until a
    /// look finds its lock free, whatever else the request says of it.
    Uncertain,
    /// It was never sent.
    NotRun,
}

/// The model's answer to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// One tool call.
    Call(Call),
    /// Text with no tool call, which ends the task.
    Say(String),
}

/// The text that ends a task. The judgement of a run counts it.
pub fn answer_of(task: &Task) -> String {
    format!("done {}", task.number)
}

/// The reply for `task`, where `steps` holds the calls the model asked for since the task's input
/// and what came of each, in order.
pub fn reply(task: &Task, steps: &[(Call, Outcome)]) -> Reply {
    let run = |command: String| {
        Reply::Call(Call::Run {
            command,
            wait_seconds: RUN_WAIT_SECONDS,
        })
    };
    let (old, new) = task.edit();
    let edit = Reply::Call(Call::Edit {
        path: EDITED_FILE.to_owned(),
        old,
        new,
    });
    // The command comes first, and the edit after its line is known to be there.
    let Some((call, outcome)) = steps.last() else {
        return run(task.command());
    };
    match (call, outcome) {
        (Call::Edit { .. }, Outcome::Done(_)) => Reply::Say(answer_of(task)),
        // An edit that ended otherwise is asked for again: the brain looks into the file itself.
        (Call::Edit { .. }, _) => edit,
        (_, Outcome::StillRunning) => Reply::Call(Call::Wait),
        (Call::Run { command, .. }, Outcome::Done(output)) if *command == task.look() => {
            match output.trim() {
                "there" => edit,
                // The lock was free and the line was not there: the command does not run any more
                // and did not add it. Only this asks for a new command after an `uncertain` one.
                "absent" => run(task.command()),
                _ => run(task.look()),
            }
        }
        (_, Outcome::Done(_)) => edit,
        // Also a look that was cut short: looking again does nothing twice.
        (_, Outcome::Uncertain) => run(task.look()),
        // Never sent, so asking again cannot do it twice.
        (Call::Run { command, .. }, Outcome::NotRun) => run(command.clone()),
        (_, Outcome::NotRun) => run(task.look()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK: Task = Task { number: 7 };

    fn ran(command: String) -> Call {
        Call::Run {
            command,
            wait_seconds: RUN_WAIT_SECONDS,
        }
    }

    fn after(steps: &[(Call, Outcome)]) -> Reply {
        reply(&TASK, steps)
    }

    #[test]
    fn an_uncertain_command_is_looked_for_before_anything_else() {
        let steps = [(ran(TASK.command()), Outcome::Uncertain)];

        assert_eq!(after(&steps), Reply::Call(ran(TASK.look())));
    }

    #[test]
    fn a_command_whose_lock_is_held_is_looked_at_again() {
        let steps = [(ran(TASK.look()), Outcome::Done("running\n".to_owned()))];

        assert_eq!(after(&steps), Reply::Call(ran(TASK.look())));
    }

    #[test]
    fn a_line_that_is_there_is_not_added_again() {
        let steps = [(ran(TASK.look()), Outcome::Done("there\n".to_owned()))];

        assert!(matches!(after(&steps), Reply::Call(Call::Edit { .. })));
    }

    #[test]
    fn a_line_that_is_absent_is_added_by_a_new_command() {
        let steps = [(ran(TASK.look()), Outcome::Done("absent\n".to_owned()))];

        assert_eq!(after(&steps), Reply::Call(ran(TASK.command())));
    }

    #[test]
    fn a_task_ends_with_its_answer_once_the_edit_is_done() {
        let (old, new) = TASK.edit();
        let edit = Call::Edit {
            path: EDITED_FILE.to_owned(),
            old,
            new,
        };

        assert_eq!(
            after(&[(edit, Outcome::Done(String::new()))]),
            Reply::Say("done 7".to_owned())
        );
    }
}
