//! What the fake model answers. It is a function of the request alone, so that two runs whose
//! requests are the same get the same answers. It knows nothing of a provider's wire form:
//! `conversation` turns a request into the steps of each task and a reply back.

use serde::{Deserialize, Serialize};

use crate::script::{EDITED_FILE, RUN_WAIT_SECONDS, Task};

/// A tool call the model asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The tool of the tool server, which runs the command of a task there.
    ToolServer {
        /// The arguments, which name the task.
        arguments: String,
    },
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// It ended in another way, which this text tells.
    Ended(String),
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
/// and what came of each, in order. A model that has the tool of the `tool_server` leaves the task's
/// command to it.
pub fn reply(task: &Task, steps: &[(Call, Outcome)], tool_server: bool) -> Reply {
    let run = |command: String| {
        Reply::Call(Call::Run {
            command,
            wait_seconds: RUN_WAIT_SECONDS,
        })
    };
    let begin = || {
        if tool_server {
            let arguments = task.arguments();
            Reply::Call(Call::ToolServer { arguments })
        } else {
            run(task.command())
        }
    };
    let (old, new) = task.edit();
    let edit = Reply::Call(Call::Edit {
        path: EDITED_FILE.to_owned(),
        old,
        new,
    });
    // The command comes first, and the edit after its line is known to be there.
    let Some((last, outcome)) = steps.last() else {
        return begin();
    };
    // What a wait ends with is the end of the command before it.
    let calls = steps.iter().rev().map(|(call, _)| call);
    let call = calls
        .into_iter()
        .find(|call| **call != Call::Wait)
        .unwrap_or(last);
    match (call, outcome) {
        (_, Outcome::StillRunning) => Reply::Call(Call::Wait),
        // One command is all it asks for. What becomes of one that was uncertain comes as an input.
        _ if task.lasts().is_some() => Reply::Say(answer_of(task)),
        (Call::Edit { .. }, Outcome::Done(_)) => Reply::Say(answer_of(task)),
        (Call::Edit { .. }, Outcome::NotRun) => edit,
        // The file may hold the change already.
        (Call::Edit { .. }, _) => run(task.look_at_edit()),
        (Call::Run { command, .. }, _) if *command == task.look_at_edit() => match outcome {
            Outcome::Done(output) if output.trim() == "changed" => Reply::Say(answer_of(task)),
            Outcome::Done(output) if output.trim() == "open" => edit,
            _ => run(task.look_at_edit()),
        },
        (Call::Run { command, .. }, Outcome::Done(output)) if *command == task.look() => {
            match output.trim() {
                "there" => edit,
                // The lock was free and the line was not there: the command does not run any more
                // and did not add it. Only this asks for a new command after an `uncertain` one.
                "absent" => begin(),
                _ => run(task.look()),
            }
        }
        (_, Outcome::Done(_)) => edit,
        // Never sent, so asking again cannot do it twice.
        (Call::Run { command, .. }, Outcome::NotRun) if *last != Call::Wait => run(command.clone()),
        (Call::ToolServer { .. }, Outcome::NotRun) => begin(),
        // Also a look that was cut short: looking again does nothing twice.
        _ => run(task.look()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK: Task = Task { number: 7 };

    #[test]
    fn a_lasting_command_is_waited_for_and_never_asked_for_twice() {
        let task = Task::lasting(60);
        let run = ran(task.command());

        let while_it_runs = [(run.clone(), Outcome::StillRunning)];
        assert_eq!(reply(&task, &while_it_runs, false), Reply::Call(Call::Wait));
        for end in [Outcome::Done(task.output()), Outcome::Uncertain] {
            let ended = [(run.clone(), Outcome::StillRunning), (Call::Wait, end)];
            assert_eq!(reply(&task, &ended, false), Reply::Say(answer_of(&task)));
        }
    }

    fn ran(command: String) -> Call {
        Call::Run {
            command,
            wait_seconds: RUN_WAIT_SECONDS,
        }
    }

    fn after(steps: &[(Call, Outcome)]) -> Reply {
        reply(&TASK, steps, false)
    }

    #[test]
    fn a_call_of_the_tool_server_that_is_uncertain_is_looked_for_on_the_computer() {
        let call = Call::ToolServer {
            arguments: "{\"task\":7}".to_owned(),
        };
        let begun = reply(&TASK, &[], true);
        assert_eq!(begun, Reply::Call(call.clone()));

        let mut steps = vec![(call.clone(), Outcome::Uncertain)];
        assert_eq!(reply(&TASK, &steps, true), Reply::Call(ran(TASK.look())));

        steps.push((ran(TASK.look()), Outcome::Done("absent\n".to_owned())));
        assert_eq!(reply(&TASK, &steps, true), Reply::Call(call));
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
    fn a_wait_ends_as_the_command_before_it() {
        let begun = (ran(TASK.look()), Outcome::StillRunning);
        let absent = (Call::Wait, Outcome::Done("absent\n".to_owned()));

        assert_eq!(after(std::slice::from_ref(&begun)), Reply::Call(Call::Wait));
        assert_eq!(after(&[begun, absent]), Reply::Call(ran(TASK.command())));
    }

    #[test]
    fn an_edit_that_failed_is_looked_at_before_it_is_made_again() {
        let (old, new) = TASK.edit();
        let edit = Call::Edit {
            path: EDITED_FILE.to_owned(),
            old,
            new,
        };
        let failed = (
            edit.clone(),
            Outcome::Ended("the file has changed".to_owned()),
        );
        let look = |output: &str| (ran(TASK.look_at_edit()), Outcome::Done(output.to_owned()));

        assert_eq!(
            after(std::slice::from_ref(&failed)),
            Reply::Call(ran(TASK.look_at_edit()))
        );
        assert_eq!(after(&[failed.clone(), look("open\n")]), Reply::Call(edit));
        assert_eq!(
            after(&[failed, look("changed\n")]),
            Reply::Say("done 7".to_owned())
        );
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
