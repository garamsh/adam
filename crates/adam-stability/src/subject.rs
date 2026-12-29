//! What a row does to a body under test and what it sees of it. The rows are written against this,
//! so that each can be run on a body that is wrong on purpose and seen to fail.

use std::path::{Path, PathBuf};

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::core::v1alpha1::End;
use adam_contract::plugin::v1alpha1::LateAnswer;

use crate::Error;
use crate::fake::ApiFailure;
use crate::fault::Fault;
use crate::model::{Call, Outcome};
use crate::script::Task;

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

/// What a body's events told, up to the last one.
#[derive(Debug, Default, Clone)]
pub struct Events {
    /// The events, in order.
    pub all: Vec<contract::Event>,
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

    /// Each end of an action, with the action's key.
    pub fn ends(&self) -> impl Iterator<Item = (&str, &End)> {
        self.data().filter_map(|data| match data {
            Data::ActionEnded(one) => Some((one.repeat_key.as_str(), one.end.as_ref()?)),
            _ => None,
        })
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
    async fn status(&mut self) -> Result<contract::Status, Error>;
    async fn events(&mut self) -> Result<Events, Error>;

    /// The content of the file the commands add to.
    fn numbers(&mut self) -> String;
    /// The content of the file the edits change.
    fn edited(&mut self) -> String;
    /// Puts the line of `task` into the edited file, if it is not there.
    fn prepare(&mut self, task: &Task) -> Result<(), Error>;
    /// Whether the command of `task` holds its lock.
    fn running(&mut self, task: &Task) -> Result<bool, Error>;

    fn processes(&mut self, target: Target) -> Result<Vec<Process>, Error>;
    fn fault(&mut self, fault: Fault, processes: &[Process]) -> Result<(), Error>;
    /// Whether the process stopped itself.
    fn is_stopped(&mut self, process: Process) -> bool;
    fn is_alive(&mut self, process: Process) -> bool;
    /// Starts the command line again after the whole body was killed.
    async fn revive(&mut self) -> Result<(), Error>;
    /// Stops the body and starts it again.
    async fn restart(&mut self) -> Result<(), Error>;
    /// Ends the body.
    fn end(&mut self) -> Result<(), Error>;
    /// The memory in KiB and the open files of the processes, and the bytes of the body's folder.
    fn usage(&mut self, processes: &[Process]) -> Result<(u64, u64, u64), Error>;

    fn arm(&mut self, name: &str, point: &str) -> Result<(), Error>;
    fn disarm(&mut self, name: &str) -> Result<(), Error>;
    /// The folders of the supervisors that are held at a point now.
    fn held_supervisors(&mut self) -> Vec<PathBuf>;
    fn release(&mut self, supervisor: &Path) -> Result<(), Error>;
    fn supervisor_lives(&mut self, supervisor: &Path) -> bool;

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
}
