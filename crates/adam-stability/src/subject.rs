//! What a row does to a body under test and what it sees of it. The rows are written against this,
//! so that each can be run on a body that is wrong on purpose and seen to fail.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::core::v1alpha1::End;
use adam_contract::kind::{Package, PackageError};
use adam_contract::plugin::v1alpha1::LateAnswer;

use crate::Error;
use crate::fake::ApiFailure;
use crate::fault::Fault;
use crate::model::{Call, Outcome};
use crate::script::Task;

/// What a body has beside its brain and its connection to a computer in a box of this machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setup {
    Plain,
    /// Its state is on a disk of `disk::SIZE` bytes, which only the body and what is below it see. No
    /// right of root is needed for it.
    SmallDisk,
    /// The folder its commands run in is the one that the launcher makes for the agent.
    MadeFolder,
    /// A computer behind a link instead, whose open actions are uncertain when it has been away for
    /// this long.
    Linked(Duration),
    /// A tool server too, to which the fake model leaves the commands of the script.
    ToolServer,
    /// What is kept of finished commands and of calls stays for `rows::kept_for` alone.
    ShortKeep,
}

/// What a body takes at one moment.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// The resident memory of the processes in KiB.
    pub memory: u64,
    /// The open files of the processes.
    pub files: u64,
    /// The bytes that the body's folder takes on the disk.
    pub disk: u64,
    /// Of those, what the launcher keeps of commands.
    pub commands: u64,
    /// Of those, the core's journal, with what it keeps of calls.
    pub journal: u64,
}

/// A stop point, and the name of the program that is to stop there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Armed<'a> {
    pub name: &'a str,
    pub point: &'a str,
}

/// What a fault is put on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Brain,
    Core,
    Launcher,
    /// The connection to the computer.
    Computer,
    /// The connection to the tool server.
    ToolServer,
    /// The command line, the core, the launcher and the plugins at once.
    WholeBody,
    /// The launcher and everything below it: its boxes, supervisors and commands.
    LauncherAndBoxes,
}

/// One process, told from a later one with the same number by when it started.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Process {
    pub pid: i32,
    pub started: u64,
}

/// The type of the action that says something to the host.
const SAY: &str = "say";

/// What a body's events told, up to the last one.
#[derive(Debug, Default, Clone)]
pub struct Events {
    /// The events, in order.
    pub all: Vec<contract::Event>,
    /// The number after which the events went on, of each place where the core said that some are missing.
    pub gaps: Vec<u64>,
}

impl Events {
    /// The texts the body said.
    pub fn said(&self) -> Vec<String> {
        self.data()
            .filter_map(|data| match data {
                Data::Said(said) => said.say.as_ref().map(|say| say.text.clone()),
                _ => None,
            })
            .collect()
    }

    /// The repeat key and sending number of each action sent.
    pub fn sent(&self) -> Vec<(String, u32)> {
        self.data()
            .filter_map(|data| match data {
                Data::ActionSent(sent) => Some((sent.repeat_key.clone(), sent.sending)),
                _ => None,
            })
            .collect()
    }

    /// The same, without the actions that need no intent, as a read. The core writes none of these
    /// down, so one that is asked for again after its death goes out as the first sending again.
    pub fn sent_with_an_intent(&self) -> Result<Vec<(String, u32)>, PackageError> {
        let mut without = BTreeSet::new();
        for kind in Package::common()? {
            let actions = kind.actions.into_iter();
            without.extend(actions.filter_map(|(name, one)| (!one.needs_intent()).then_some(name)));
        }
        let sent = self.data().filter_map(|data| match data {
            Data::ActionSent(sent) => Some(sent),
            _ => None,
        });
        let kept = sent.filter(|sent| {
            let content = sent.content.as_ref();
            !content.is_some_and(|content| without.contains(&content.r#type))
        });
        Ok(kept
            .map(|sent| (sent.repeat_key.clone(), sent.sending))
            .collect())
    }

    /// The repeat keys of the actions with which the body says something to its host.
    fn says(&self) -> BTreeSet<&str> {
        self.data()
            .filter_map(|data| match data {
                Data::ActionSent(sent) if sent.content.as_ref()?.r#type == SAY => {
                    Some(sent.repeat_key.as_str())
                }
                _ => None,
            })
            .collect()
    }

    /// Each end of an action that does something, which is any but a `say`, with the action's key.
    pub fn ends(&self) -> impl Iterator<Item = (&str, &End)> {
        let says = self.says();
        self.data().filter_map(move |data| match data {
            Data::ActionEnded(one) if !says.contains(one.repeat_key.as_str()) => {
                Some((one.repeat_key.as_str(), one.end.as_ref()?))
            }
            _ => None,
        })
    }

    /// The repeat key of each sending of an action that does something, from the event `from` on.
    pub fn sent_from(&self, from: usize) -> Vec<String> {
        let says = self.says();
        let later = self.all.iter().skip(from);
        later
            .filter_map(|event| match &event.data {
                Some(Data::ActionSent(sent)) if !says.contains(sent.repeat_key.as_str()) => {
                    Some(sent.repeat_key.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// What was learned of each action that had ended uncertain.
    pub fn learned(&self) -> impl Iterator<Item = &LateAnswer> {
        self.data().filter_map(|data| match data {
            Data::ActionLearned(one) => one.answer.as_ref(),
            _ => None,
        })
    }

    /// The data of each event.
    pub fn data(&self) -> impl Iterator<Item = &Data> {
        self.all.iter().filter_map(|event| event.data.as_ref())
    }
}

/// A body under test, with the fake model it talks to.
#[expect(async_fn_in_trait, reason = "only the rows of this crate call it")]
pub trait Subject {
    /// Gives the input of `task` under its key, until the body takes it. The same task again is the
    /// same input.
    async fn say(&mut self, task: &Task) -> Result<(), Error>;
    /// Gives it once, and says whether the body took it.
    async fn try_say(&mut self, task: &Task) -> Result<(), Error>;
    /// Gives an input that asks for nothing, under `key`.
    async fn queue(&mut self, key: &str) -> Result<(), Error>;
    async fn cancel(&mut self, key: &str) -> Result<(), Error>;
    /// Halts the body and gives the number of the halt.
    async fn halt(&mut self) -> Result<u64, Error>;
    async fn resume(&mut self, number: u64) -> Result<(), Error>;
    /// Has the body forget the conversation of its brain, always under the same key, and gives the
    /// units that have something of it left.
    async fn forget(&mut self) -> Result<Vec<String>, Error>;
    async fn status(&mut self) -> Result<contract::Status, Error>;
    async fn events(&mut self) -> Result<Events, Error>;

    /// The content of the file the commands add to.
    fn numbers(&mut self) -> String;
    /// The content of the files the edits change, in the order of their tasks.
    fn edited(&mut self) -> String;
    /// The files in the folder of the body that tell of one of `tasks`, each with the task.
    fn told_of(&mut self, tasks: &[Task]) -> Result<Vec<(Task, PathBuf)>, Error>;
    /// Whether the command of `task` holds its lock.
    fn running(&mut self, task: &Task) -> Result<bool, Error>;

    fn processes(&mut self, target: Target) -> Result<Vec<Process>, Error>;
    fn fault(&mut self, fault: Fault, processes: &[Process]) -> Result<(), Error>;
    /// Whether the process stopped itself.
    fn is_stopped(&mut self, process: Process) -> bool;
    fn is_alive(&mut self, process: Process) -> bool;
    /// What a process is, for the message of a row that failed.
    fn describe(&self, process: Process) -> String;
    /// Starts the command line again after the whole body was killed.
    async fn revive(&mut self) -> Result<(), Error>;
    /// Stops the body and starts it again.
    async fn restart(&mut self) -> Result<(), Error>;
    /// Stops the body in order.
    fn end(&mut self) -> Result<(), Error>;
    /// What the processes and the body's folder take now.
    fn usage(&mut self, processes: &[Process]) -> Result<Usage, Error>;

    fn arm(&mut self, name: &str, point: &str) -> Result<(), Error>;
    fn disarm(&mut self, name: &str) -> Result<(), Error>;
    /// The folders of the supervisors that are held at a point now.
    fn held_supervisors(&mut self) -> Vec<PathBuf>;
    fn release(&mut self, supervisor: &Path) -> Result<(), Error>;
    fn supervisor_lives(&mut self, supervisor: &Path) -> bool;
    /// Has the launcher take the commands that were forgotten for ones forgotten long ago.
    fn age_forgotten(&mut self) -> Result<(), Error>;
    /// Makes the log of the brain longer than the launcher lets one be.
    fn lengthen_a_log(&mut self) -> Result<(), Error>;

    fn fill_disk(&mut self) -> Result<(), Error>;
    fn free_disk(&mut self) -> Result<(), Error>;

    /// The requests the model was sent, without what differs between two runs.
    fn requests(&mut self) -> Vec<String>;
    /// Every call the model asked for, with what a later request said came of it.
    fn exchanges(&mut self) -> Vec<(Call, Option<Outcome>)>;
    /// What the model was told of actions that had ended uncertain.
    fn learned(&mut self) -> Vec<String>;
    /// How many requests the model answered with a failure.
    fn failed_requests(&mut self) -> usize;
    fn fail(&mut self, failure: Option<ApiFailure>);

    /// Cuts the link to the computer, or joins it again.
    fn cut(&mut self, cut: bool) -> Result<(), Error>;

    /// Prints the last that is known of the body, for a row that failed.
    async fn tell(&mut self);
}

#[cfg(test)]
mod tests {
    use adam_contract::core::v1alpha1::ActionContent;

    use super::*;

    #[test]
    fn a_read_has_no_intent() {
        let sent = |r#type: &str| contract::Event {
            data: Some(Data::ActionSent(contract::ActionSent {
                repeat_key: r#type.to_owned(),
                sending: 1,
                content: Some(ActionContent {
                    r#type: r#type.to_owned(),
                    ..ActionContent::default()
                }),
                ..contract::ActionSent::default()
            })),
            ..contract::Event::default()
        };
        let all = ["start", "read", "write", "say"].map(sent).to_vec();

        let kept = Events {
            all,
            ..Events::default()
        }
        .sent_with_an_intent()
        .unwrap();

        let with_one = ["start", "write", "say"].map(|name| (name.to_owned(), 1));
        assert_eq!(kept, with_one);
    }
}
