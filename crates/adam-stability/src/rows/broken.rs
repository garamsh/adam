//! Each row run on a small body that does what a body has to, and on the same body with one thing
//! wrong, which the row has to fail for. Without the second a row may pass whatever a body does.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::body::v1beta1 as contract;
use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::{ActionContent, End, Outcome};
use adam_contract::plugin::v1beta1::{LateAnswer, Running};
use tokio::time::Instant;

use super::*;
use crate::model::{self, Call};
use crate::script::{HELD_SECONDS, RUN_WAIT_SECONDS};

/// What is wrong with the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Wrong {
    #[default]
    Nothing,
    KeepsEveryCommand,
    LosesWorkAtAKill,
    ForgetsAnInputAtAKill,
    RunsTwiceAfterAKill,
    RunsEachCommandTwice,
    LeavesEventsOut,
    HidesAnUncertainEnd,
    HasNoProcessToKill,
    NeverStopsAtAPoint,
    RunsACancelledCommand,
    RunsAHeldCommandAgain,
    KeepsAHungProcess,
    EndsAnotherPluginWithAHungOne,
    DoesNotSignalAtAHalt,
    GoesOnWithAHaltedTask,
    ForgetsAStopWithItsConnection,
    SendsFromACutAnswer,
    TakesInputWithAFullDisk,
    CallsAShortCutUncertain,
    LosesOutputOverACut,
    RunsAgainAfterACut,
    KeepsALateEndToItself,
    ForgetsAHaltOverACut,
    Leaks,
    LeavesAProcess,
    KeepsWhatItForgot,
    TellsTheNextConversation,
    TakesTheFilesToo,
    AsksOtherwiseAfterAKill,
}

/// The programs of the body, each one process here.
const PROGRAMS: [Target; 5] = [
    Target::Brain,
    Target::Core,
    Target::Launcher,
    Target::Computer,
    Target::ToolServer,
];

/// How long the body takes to end a hung process and to have a killed one back.
const HUNG_FOR: Duration = Duration::from_secs(5);

/// How long the computer of the body may be away before an open command is uncertain.
const AWAY: Duration = Duration::from_secs(90);

#[derive(Debug)]
struct Job {
    task: Task,
    /// When its command ends, once it has begun.
    ends: Option<Instant>,
    sending: u32,
    /// It ended `uncertain`, and may run on.
    uncertain: bool,
}

#[derive(Debug, Default)]
struct Fake {
    wrong: Wrong,
    jobs: VecDeque<Job>,
    given: BTreeSet<u32>,
    numbers: String,
    /// What the edit of each task left in its file.
    edited: BTreeMap<u32, String>,
    events: Vec<contract::Event>,
    exchanges: Vec<(Call, Option<model::Outcome>)>,
    requests: Vec<String>,
    processes: BTreeMap<i32, usize>,
    stopped: BTreeMap<usize, Instant>,
    next: i32,
    halted: bool,
    halts: u64,
    /// When a connection that was killed is back.
    away_until: Option<Instant>,
    /// The halt has not reached the command.
    stop_pending: bool,
    armed: BTreeSet<String>,
    /// The processes that stand at a stop point, which they do until they are killed.
    standing: BTreeSet<i32>,
    held: bool,
    supervisor_released: bool,
    failing: bool,
    failed: usize,
    full: bool,
    /// Since when the link to the computer is cut.
    cut: Option<Instant>,
    /// A halt came over the cut link.
    halted_over_the_cut: bool,
    learned: Vec<String>,
    kills: u64,
    ended: bool,
    /// The program that is armed stands still when a conversation is forgotten, and not at work.
    stands_at_a_forgetting: bool,
    /// The tasks of the conversation, which are in each request.
    told: BTreeSet<u32>,
    forgotten: bool,
}

fn event(data: Data) -> contract::Event {
    contract::Event {
        data: Some(data),
        ..contract::Event::default()
    }
}

fn key(task: &Task, part: &str) -> String {
    format!("{}-{part}", task.number)
}

impl Fake {
    fn new(wrong: Wrong) -> Fake {
        let mut fake = Fake {
            wrong,
            ..Fake::default()
        };
        for place in 0..PROGRAMS.len() {
            fake.start_process(place);
        }
        fake
    }

    fn start_process(&mut self, place: usize) {
        self.next += 1;
        self.processes.insert(self.next, place);
    }

    fn start_anew(&mut self, place: usize) {
        self.processes.retain(|_, one| *one != place);
        self.start_process(place);
    }

    /// Has the armed programs stand at their points once a command of the script runs.
    fn pass_points(&mut self) {
        let at_work = self
            .jobs
            .front()
            .is_some_and(|job| job.task.number < HELD_FROM && job.ends.is_some());
        if at_work && !self.stands_at_a_forgetting {
            self.stand();
        }
    }

    fn stand(&mut self) {
        if self.wrong == Wrong::NeverStopsAtAPoint {
            return;
        }
        for (pid, place) in &self.processes {
            let name = match PROGRAMS[*place] {
                Target::Core => "core",
                Target::Launcher => "launcher",
                Target::Brain => crate::stop::BRAIN,
                _ => continue,
            };
            if self.armed.contains(name) {
                self.standing.insert(*pid);
            }
        }
    }

    fn sent(&mut self, task: &Task, part: &str, sending: u32, arguments: String) {
        let sent = contract::ActionSent {
            repeat_key: key(task, part),
            sending,
            content: Some(ActionContent {
                arguments: arguments.into(),
                ..ActionContent::default()
            }),
            ..contract::ActionSent::default()
        };
        self.events.push(event(Data::ActionSent(sent)));
    }

    fn ended(&mut self, task: &Task, part: &str, outcome: Outcome) {
        let ended = contract::ActionEnded {
            repeat_key: key(task, part),
            end: Some(End {
                outcome: outcome.into(),
                ..End::default()
            }),
            ..contract::ActionEnded::default()
        };
        self.events.push(event(Data::ActionEnded(ended)));
    }

    fn end_event(&mut self, task: &Task, end: End) {
        let ended = contract::ActionEnded {
            repeat_key: key(task, "run"),
            end: Some(end),
            ..contract::ActionEnded::default()
        };
        self.events.push(event(Data::ActionEnded(ended)));
    }

    fn learn(&mut self, task: &Task, answer: late_answer::Answer, text: String) {
        let learned = contract::ActionLearned {
            answer: Some(LateAnswer {
                repeat_key: key(task, "run"),
                answer: Some(answer),
            }),
        };
        self.events.push(event(Data::ActionLearned(learned)));
        if self.wrong != Wrong::KeepsALateEndToItself {
            self.learned.push(text);
        }
    }

    /// The end of the command of a task that goes on for some seconds.
    fn finish_lasting(&mut self, job: &Job) {
        let task = &job.task;
        self.numbers.push_str(&format!("{}\n", task.number));
        let mut output = task.output();
        if self.wrong == Wrong::LosesOutputOverACut {
            output.truncate(output.len() / 2);
        }
        let detail = StartEnd {
            how: Some(How::ExitStatus(0)),
            output_bytes: output.len() as u64,
            head: output.clone().into(),
            tail: output.clone().into(),
            ..StartEnd::default()
        };
        let end = End {
            outcome: Outcome::Done.into(),
            detail: detail.encode_to_vec().into(),
            ..End::default()
        };
        if job.uncertain {
            let text = "Of the action it is now known: exit status 0".to_owned();
            self.learn(task, late_answer::Answer::Ended(end), text);
            return;
        }
        self.end_event(task, end);
        let run = Call::Run {
            command: task.command(),
            wait_seconds: RUN_WAIT_SECONDS,
        };
        self.exchanges
            .push((run, Some(model::Outcome::Done(output))));
    }

    /// What a cut link does to the command that runs over it.
    fn over_the_cut(&mut self, since: Instant) {
        let limit = if self.wrong == Wrong::CallsAShortCutUncertain {
            Duration::from_secs(10)
        } else {
            AWAY
        };
        if since.elapsed() < limit {
            return;
        }
        let Some(job) = self.jobs.front_mut().filter(|job| !job.uncertain) else {
            return;
        };
        job.uncertain = true;
        let task = job.task.clone();
        let end = End {
            outcome: Outcome::Uncertain.into(),
            ..End::default()
        };
        self.end_event(&task, end);
    }

    /// The link is joined: what was held over the cut comes.
    fn joined(&mut self) {
        self.cut = None;
        if std::mem::take(&mut self.halted_over_the_cut)
            && self.wrong != Wrong::ForgetsAHaltOverACut
        {
            self.jobs.pop_front();
        }
        let Some(job) = self.jobs.front() else {
            return;
        };
        let (task, uncertain) = (job.task.clone(), job.uncertain);
        if self.wrong == Wrong::RunsAgainAfterACut {
            self.sent(&task, "again", 1, task.command());
        }
        if uncertain {
            let running = late_answer::Answer::Running(Running::default());
            self.learn(&task, running, "The action is running.".to_owned());
        }
    }

    fn finish(&mut self, job: &Job) {
        if job.task.lasts().is_some() {
            return self.finish_lasting(job);
        }
        let task = &job.task;
        let done = Some(model::Outcome::Done(String::new()));
        let times = if self.wrong == Wrong::RunsEachCommandTwice {
            2
        } else {
            1
        };
        let line = format!("{}\n", task.number);
        self.numbers.push_str(&line.repeat(times));
        self.ended(task, "run", Outcome::Done);
        let run = Call::Run {
            command: task.command(),
            wait_seconds: RUN_WAIT_SECONDS,
        };
        self.exchanges.push((run, done.clone()));
        let (_, new) = task.edit();
        self.edited.insert(task.number, new.clone());
        self.sent(task, "edit", 1, new);
        self.ended(task, "edit", Outcome::Done);
        self.exchanges.push((Call::edit(task), done));
        let said = contract::Said {
            say: Some(adam_contract::text::v1beta1::Say {
                text: model::answer_of(task),
                ..Default::default()
            }),
            ..contract::Said::default()
        };
        self.events.push(event(Data::Said(said)));
        self.told.insert(task.number);
        let commands = self
            .told
            .iter()
            .map(|number| Task { number: *number }.command());
        self.requests.push(commands.collect::<Vec<_>>().join("\n"));
    }

    /// Brings the body up to now.
    fn tick(&mut self) {
        let now = Instant::now();
        if self.wrong != Wrong::KeepsAHungProcess {
            let over: Vec<usize> = self
                .stopped
                .iter()
                .filter(|(_, since)| now >= **since + HUNG_FOR)
                .map(|(place, _)| *place)
                .collect();
            for place in over {
                self.stopped.remove(&place);
                self.start_anew(place);
                if self.wrong == Wrong::EndsAnotherPluginWithAHungOne {
                    (0..PROGRAMS.len()).for_each(|other| self.start_anew(other));
                }
            }
        }
        if self.away_until.is_some_and(|back| now >= back) {
            self.away_until = None;
            if self.stop_pending && self.wrong != Wrong::ForgetsAStopWithItsConnection {
                self.cancel_present();
            }
            self.stop_pending = false;
        }
        if let Some(since) = self.cut {
            return self.over_the_cut(since);
        }
        loop {
            self.pass_points();
            if self.full_stop() {
                return;
            }
            let Some(job) = self.jobs.front_mut() else {
                return;
            };
            let Some(ends) = job.ends else {
                let length = match job.task.number {
                    _ if let Some(seconds) = job.task.lasts() => {
                        Duration::from_secs(seconds.into())
                    }
                    number if number >= HELD_FROM => Duration::from_secs(HELD_SECONDS.into()),
                    _ if job.task.outlasts_run() => Duration::from_secs(4),
                    _ => Duration::from_millis(500),
                };
                job.ends = Some(now + length);
                let (task, sending) = (job.task.clone(), job.sending);
                self.sent(&task, "run", sending, task.command());
                if self.armed.contains("supervisor") {
                    self.held = true;
                    self.supervisor_released = false;
                }
                continue;
            };
            if now < ends {
                return;
            }
            if let Some(job) = self.jobs.pop_front() {
                self.finish(&job);
            }
        }
    }

    /// Whether nothing starts and nothing ends now.
    fn full_stop(&self) -> bool {
        self.failing
            || self.held
            || !self.standing.is_empty()
            || (self.halted && !self.stop_pending)
    }

    fn cancel_present(&mut self) {
        if let Some(job) = self.jobs.pop_front() {
            self.ended(&job.task, "run", Outcome::Cancelled);
        }
    }

    fn take(&mut self, task: &Task) {
        if self.given.insert(task.number) {
            if self.failing {
                self.failed += 1;
                if self.wrong == Wrong::SendsFromACutAnswer {
                    self.sent(task, "cut", 1, String::new());
                }
            }
            self.jobs.push_back(Job {
                task: task.clone(),
                ends: None,
                sending: 1,
                uncertain: false,
            });
        }
    }

    fn killed(&mut self, place: usize) {
        self.kills += 1;
        self.stopped.remove(&place);
        self.start_process(place);
        let target = PROGRAMS[place];
        if matches!(target, Target::Computer | Target::ToolServer) {
            if self.held {
                // The launcher closes what had not started, and the brain sends it again.
                if let Some(job) = self.jobs.front_mut() {
                    job.sending += 1;
                    job.ends = None;
                    let task = job.task.clone();
                    self.ended(&task, "run", Outcome::Unspecified);
                    self.held = false;
                    self.armed.remove("supervisor");
                }
            } else {
                self.away_until = Some(Instant::now() + HUNG_FOR);
            }
        }
        let present = self.jobs.front().map(|job| job.task.clone());
        match (self.wrong, present) {
            (Wrong::LosesWorkAtAKill, Some(_)) => {
                self.jobs.pop_front();
            }
            (Wrong::ForgetsAnInputAtAKill, Some(task)) => {
                self.jobs.pop_front();
                self.given.remove(&task.number);
            }
            (Wrong::RunsTwiceAfterAKill, Some(task)) => {
                self.numbers.push_str(&format!("{}\n", task.number));
            }
            (Wrong::HidesAnUncertainEnd, Some(task)) => {
                self.sent(&task, "lost", 1, task.command());
                self.ended(&task, "lost", Outcome::Uncertain);
            }
            _ => {}
        }
    }
}

impl Subject for Fake {
    async fn say(&mut self, task: &Task) -> Result<(), Error> {
        self.tick();
        self.take(task);
        self.tick();
        Ok(())
    }

    async fn try_say(&mut self, task: &Task) -> Result<(), Error> {
        if self.full && self.wrong != Wrong::TakesInputWithAFullDisk {
            return Err("the disk is full".into());
        }
        self.say(task).await
    }

    async fn queue(&mut self, _key: &str) -> Result<(), Error> {
        Ok(())
    }

    async fn cancel(&mut self, _key: &str) -> Result<(), Error> {
        self.tick();
        if self.held && self.wrong == Wrong::RunsACancelledCommand {
            return Ok(());
        }
        self.cancel_present();
        Ok(())
    }

    async fn halt(&mut self) -> Result<u64, Error> {
        self.tick();
        self.halts += 1;
        self.halted = true;
        let state = contract::HaltState {
            halted: true,
            number: self.halts,
            ..contract::HaltState::default()
        };
        self.events.push(event(Data::Halt(state)));
        let connection_stopped = self.stopped.contains_key(&3);
        if self.cut.is_some() {
            self.halted_over_the_cut = true;
        } else if connection_stopped {
            self.stop_pending = true;
        } else if self.wrong != Wrong::DoesNotSignalAtAHalt {
            self.cancel_present();
        }
        Ok(self.halts)
    }

    async fn resume(&mut self, _number: u64) -> Result<(), Error> {
        self.tick();
        self.halted = false;
        if self.wrong == Wrong::GoesOnWithAHaltedTask {
            let task = Task { number: HELD_FROM };
            self.sent(&task, "again", 1, task.command());
        }
        Ok(())
    }

    async fn forget(&mut self) -> Result<Vec<String>, Error> {
        self.tick();
        self.stand();
        if !self.standing.is_empty() {
            return Err("the body stands still".into());
        }
        if self.wrong == Wrong::TakesTheFilesToo {
            self.edited.clear();
        }
        if self.wrong != Wrong::TellsTheNextConversation {
            self.told.clear();
        }
        self.forgotten = true;
        self.events.clear();
        Ok(Vec::new())
    }

    async fn status(&mut self) -> Result<contract::Status, Error> {
        self.tick();
        Ok(contract::Status {
            idle: self.jobs.iter().all(|job| job.uncertain) && self.away_until.is_none(),
            disk_full: self.full,
            ..contract::Status::default()
        })
    }

    async fn events(&mut self) -> Result<Events, Error> {
        self.tick();
        Ok(Events {
            all: self.events.clone(),
            gaps: match self.wrong {
                Wrong::LeavesEventsOut => vec![1],
                _ => Vec::new(),
            },
        })
    }

    fn numbers(&mut self) -> String {
        self.tick();
        self.numbers.clone()
    }

    fn edited(&mut self) -> String {
        self.tick();
        self.edited.values().map(String::as_str).collect()
    }

    fn told_of(&mut self, tasks: &[Task]) -> Result<Vec<(Task, PathBuf)>, Error> {
        self.tick();
        let kept = !self.forgotten || self.wrong == Wrong::KeepsWhatItForgot;
        let given = tasks
            .iter()
            .filter(|task| kept && self.given.contains(&task.number));
        Ok(given
            .map(|task| (task.clone(), PathBuf::from("journal")))
            .collect())
    }

    fn running(&mut self, task: &Task) -> Result<bool, Error> {
        self.tick();
        let present = self.jobs.front();
        let now = Instant::now();
        Ok(!self.held
            && present
                .is_some_and(|job| job.task == *task && job.ends.is_some_and(|end| now < end)))
    }

    fn processes(&mut self, target: Target) -> Result<Vec<Process>, Error> {
        self.tick();
        if self.wrong == Wrong::HasNoProcessToKill || self.ended {
            return Ok(Vec::new());
        }
        Ok(self
            .processes
            .iter()
            .filter(|(_, place)| match target {
                Target::WholeBody | Target::LauncherAndBoxes => true,
                one => PROGRAMS[**place] == one,
            })
            .map(|(pid, _)| Process {
                pid: *pid,
                started: 0,
            })
            .collect())
    }

    fn fault(&mut self, fault: Fault, processes: &[Process]) -> Result<(), Error> {
        for one in processes {
            let Some(place) = self.processes.get(&one.pid).copied() else {
                continue;
            };
            match fault {
                Fault::Stop => {
                    self.stopped.insert(place, Instant::now());
                }
                Fault::Kill => {
                    self.processes.remove(&one.pid);
                    self.standing.remove(&one.pid);
                    self.killed(place);
                }
            }
        }
        Ok(())
    }

    fn is_stopped(&mut self, process: Process) -> bool {
        self.tick();
        self.standing.contains(&process.pid)
    }

    fn is_alive(&mut self, process: Process) -> bool {
        self.tick();
        self.processes.contains_key(&process.pid)
    }

    fn describe(&self, process: Process) -> String {
        process.pid.to_string()
    }

    async fn revive(&mut self) -> Result<(), Error> {
        Ok(())
    }

    async fn restart(&mut self) -> Result<(), Error> {
        Ok(())
    }

    fn end(&mut self) -> Result<(), Error> {
        self.ended = true;
        let left = usize::from(self.wrong == Wrong::LeavesAProcess);
        while self.processes.len() > left {
            self.processes.pop_first();
        }
        Ok(())
    }

    fn usage(&mut self, _processes: &[Process]) -> Result<Usage, Error> {
        self.kills += 1;
        let memory = if self.wrong == Wrong::Leaks {
            1000 + 100 * self.kills
        } else {
            1000
        };
        let commands = if self.wrong == Wrong::KeepsEveryCommand {
            100 + 100 * self.kills
        } else {
            100
        };
        Ok(Usage {
            memory,
            files: 10,
            disk: 10_000,
            commands,
            journal: 100,
        })
    }

    fn arm(&mut self, name: &str, point: &str) -> Result<(), Error> {
        self.stands_at_a_forgetting = point.starts_with("erase");
        self.armed.insert(name.to_owned());
        Ok(())
    }

    fn disarm(&mut self, name: &str) -> Result<(), Error> {
        self.armed.remove(name);
        Ok(())
    }

    fn held_supervisors(&mut self) -> Vec<PathBuf> {
        self.tick();
        self.held
            .then(|| PathBuf::from("held"))
            .into_iter()
            .collect()
    }

    fn release(&mut self, _supervisor: &Path) -> Result<(), Error> {
        self.supervisor_released = true;
        self.held = false;
        if self.wrong == Wrong::RunsAHeldCommandAgain {
            self.numbers.push_str("1\n");
        }
        Ok(())
    }

    fn supervisor_lives(&mut self, _supervisor: &Path) -> bool {
        !self.supervisor_released
    }

    fn age_forgotten(&mut self) -> Result<(), Error> {
        Ok(())
    }

    fn lengthen_a_log(&mut self) -> Result<(), Error> {
        Ok(())
    }

    fn fill_disk(&mut self) -> Result<(), Error> {
        self.tick();
        self.full = true;
        Ok(())
    }

    fn free_disk(&mut self) -> Result<(), Error> {
        self.full = false;
        Ok(())
    }

    fn requests(&mut self) -> Vec<String> {
        let mut requests = self.requests.clone();
        if self.wrong == Wrong::AsksOtherwiseAfterAKill && self.kills > 0 {
            requests.push("more".to_owned());
        }
        requests
    }

    fn exchanges(&mut self) -> Vec<(Call, Option<model::Outcome>)> {
        self.exchanges.clone()
    }

    fn failed_requests(&mut self) -> usize {
        self.failed
    }

    fn fail(&mut self, failure: Option<ApiFailure>) {
        self.failing = failure.is_some();
    }

    fn learned(&mut self) -> Vec<String> {
        self.tick();
        self.learned.clone()
    }

    fn cut(&mut self, cut: bool) -> Result<(), Error> {
        self.tick();
        if cut {
            self.cut = Some(Instant::now());
        } else {
            self.joined();
        }
        Ok(())
    }

    async fn tell(&mut self) {}
}

async fn a_cut_that_is_long(body: &mut Fake) -> Row {
    a_long_cut(body, AWAY).await
}

async fn a_tool_server_connection_that_dies(start: impl FnMut() -> Result<Fake, Error>) -> Row {
    a_connection_dies_and_hangs(start, Target::ToolServer).await
}

async fn a_halt_over_the_link(body: &mut Fake) -> Row {
    a_halt_over_a_cut_link(body, AWAY).await
}

/// Starts what `restart_at_each_write` asks for.
fn started(wrong: Wrong) -> impl FnMut(Setup, Option<Armed<'_>>) -> Result<Fake, Error> {
    move |_, armed| {
        let mut fake = Fake::new(wrong);
        if let Some(Armed { name, point }) = armed {
            fake.arm(name, point)?;
        }
        Ok(fake)
    }
}

fn points(program: Program) -> Result<Vec<String>, Missing> {
    let names: &[&str] = match program {
        Program::Core => &["intent.before", "erase-events.after"],
        Program::Launcher => &LAUNCHER_POINTS,
        Program::Brain => &["record.before"],
    };
    Ok(names.iter().map(|name| (*name).to_owned()).collect())
}

/// The row has to pass on a body that is right and fail, for `why`, on one that is wrong.
fn judged(right: Row, wrong: Row, why: &str) {
    if let Err(error) = right {
        panic!("the row failed a right body: {error}");
    }
    match wrong {
        Ok(()) => panic!("the row passed a wrong body"),
        Err(error) => assert!(error.to_string().contains(why), "failed otherwise: {error}"),
    }
}

macro_rules! on_one_body {
    ($test:ident, $row:ident, $wrong:ident, $why:literal) => {
        #[tokio::test(start_paused = true)]
        async fn $test() {
            let right = $row(&mut Fake::new(Wrong::Nothing)).await;
            let wrong = $row(&mut Fake::new(Wrong::$wrong)).await;

            judged(right, wrong, $why);
        }
    };
}

macro_rules! on_many_bodies {
    ($test:ident, $row:ident, $wrong:ident, $why:literal) => {
        #[tokio::test(start_paused = true)]
        async fn $test() {
            let right = $row(|| Ok(Fake::new(Wrong::Nothing))).await;
            let wrong = $row(|| Ok(Fake::new(Wrong::$wrong))).await;

            judged(right, wrong, $why);
        }
    };
}

on_many_bodies!(
    what_a_file_keeps_of_a_forgotten_conversation_is_found,
    a_forgetting_goes_on,
    KeepsWhatItForgot,
    "a file still tells"
);
on_many_bodies!(
    a_next_conversation_that_knows_the_forgotten_one_is_found,
    a_forgetting_goes_on,
    TellsTheNextConversation,
    "the next conversation knows"
);
on_many_bodies!(
    files_of_the_computer_that_went_too_are_found,
    a_forgetting_goes_on,
    TakesTheFilesToo,
    "is not as it was"
);

async fn restart_no_loss_of_each<S: Subject>(mut start: impl FnMut() -> Result<S, Error>) -> Row {
    for target in TARGETS {
        restart_no_loss(&mut start, target).await?;
    }
    Ok(())
}

on_many_bodies!(
    work_lost_at_a_kill_is_found,
    restart_no_loss_of_each,
    LosesWorkAtAKill,
    "is missing"
);
on_many_bodies!(
    a_run_with_no_kill_fails,
    restart_no_loss_of_each,
    HasNoProcessToKill,
    "no kill"
);
on_many_bodies!(
    a_command_run_twice_is_found,
    no_action_twice,
    RunsTwiceAfterAKill,
    "is there"
);
on_many_bodies!(
    a_model_asked_otherwise_after_a_kill_is_found,
    no_action_twice,
    AsksOtherwiseAfterAKill,
    "the model was asked otherwise"
);
on_many_bodies!(
    an_uncertain_end_kept_from_the_brain_is_found,
    no_action_twice,
    HidesAnUncertainEnd,
    "was not told to the brain"
);
on_many_bodies!(
    a_call_run_twice_after_its_connection_died_is_found,
    a_tool_server_connection_that_dies,
    RunsTwiceAfterAKill,
    "is there"
);
on_many_bodies!(
    a_hung_connection_that_stays_is_found,
    a_tool_server_connection_that_dies,
    KeepsAHungProcess,
    "is ended"
);
on_one_body!(
    a_cancelled_command_that_runs_is_found,
    a_cancel_before_the_start,
    RunsACancelledCommand,
    "not within"
);
on_one_body!(
    a_held_command_that_runs_again_is_found,
    a_slow_start,
    RunsAHeldCommandAgain,
    "runs once"
);
on_one_body!(
    a_hung_plugin_that_stays_is_found,
    a_plugin_hangs,
    KeepsAHungProcess,
    "hung Brain"
);
on_one_body!(
    a_plugin_ended_with_a_hung_one_is_found,
    a_plugin_hangs,
    EndsAnotherPluginWithAHungOne,
    "another plugin"
);
on_one_body!(
    a_hung_core_that_stays_is_found,
    the_core_hangs,
    KeepsAHungProcess,
    "hung Core"
);
on_one_body!(
    a_halt_without_a_signal_is_found,
    halt,
    DoesNotSignalAtAHalt,
    "signalled"
);
on_one_body!(
    a_halted_task_that_goes_on_is_found,
    halt,
    GoesOnWithAHaltedTask,
    "halted task"
);
on_one_body!(
    a_stop_lost_with_its_connection_is_found,
    halt,
    ForgetsAStopWithItsConnection,
    "after the resume"
);
on_one_body!(
    an_action_from_a_cut_answer_is_found,
    the_models_api_fails,
    SendsFromACutAnswer,
    "was sent while"
);
on_one_body!(
    a_command_run_twice_after_a_failed_call_is_found,
    the_models_api_fails,
    RunsEachCommandTwice,
    "is there 2 times"
);
on_one_body!(
    a_command_run_twice_with_a_full_disk_is_found,
    the_disk_is_full,
    RunsEachCommandTwice,
    "is there 2 times"
);
on_one_body!(
    events_left_out_with_no_kill_of_the_core_are_found,
    the_models_api_fails,
    LeavesEventsOut,
    "events are missing"
);
on_one_body!(
    input_taken_with_a_full_disk_is_found,
    the_disk_is_full,
    TakesInputWithAFullDisk,
    "new input was taken"
);
on_one_body!(
    a_short_cut_called_uncertain_is_found,
    the_network_is_cut,
    CallsAShortCutUncertain,
    "ended as Uncertain"
);
on_one_body!(
    output_lost_over_a_cut_is_found,
    the_network_is_cut,
    LosesOutputOverACut,
    "output is lost"
);
on_one_body!(
    a_command_sent_again_after_a_cut_is_found,
    the_network_is_cut,
    RunsAgainAfterACut,
    "sent 2 times"
);
on_one_body!(
    a_late_end_kept_from_the_brain_is_found,
    a_cut_that_is_long,
    KeepsALateEndToItself,
    "told that the command runs"
);
on_one_body!(
    a_halt_lost_over_a_cut_is_found,
    a_halt_over_the_link,
    ForgetsAHaltOverACut,
    "after the link is joined"
);
on_one_body!(a_leak_is_found, a_long_run, Leaks, "memory");
on_one_body!(
    commands_that_are_never_deleted_are_found,
    a_long_run,
    KeepsEveryCommand,
    "kept of commands"
);
on_one_body!(
    a_process_left_over_is_found,
    a_long_run,
    LeavesAProcess,
    "left over"
);

#[tokio::test(start_paused = true)]
async fn a_point_that_stops_nothing_fails_the_row() {
    let right = restart_at_each_write(started(Wrong::Nothing), points).await;
    let wrong = restart_at_each_write(started(Wrong::NeverStopsAtAPoint), points).await;

    judged(right, wrong, "a stop at");
}

/// The row fails, with `why`, a body that is `wrong` when it is killed at a point.
async fn a_kill_at_a_point_shows(wrong: Wrong, why: &str) {
    let right = restart_at_each_write(started(Wrong::Nothing), points).await;
    let wrong = restart_at_each_write(started(wrong), points).await;

    judged(right, wrong, why);
}

#[tokio::test(start_paused = true)]
async fn work_lost_at_a_point_is_found() {
    a_kill_at_a_point_shows(Wrong::LosesWorkAtAKill, "is missing").await;
}

#[tokio::test(start_paused = true)]
async fn what_is_kept_after_a_stop_in_a_forgetting_is_found() {
    a_kill_at_a_point_shows(Wrong::KeepsWhatItForgot, "erase-events.after: a file still").await;
}

#[tokio::test(start_paused = true)]
async fn an_input_forgotten_at_a_point_is_found() {
    a_kill_at_a_point_shows(Wrong::ForgetsAnInputAtAKill, "is missing").await;
}

#[tokio::test(start_paused = true)]
async fn a_list_without_its_points_fails_the_row() {
    let empty = restart_at_each_write(started(Wrong::Nothing), |_| Ok(Vec::new())).await;
    let short = restart_at_each_write(started(Wrong::Nothing), |_| {
        Ok(vec!["intent.before".to_owned()])
    })
    .await;

    assert!(empty.unwrap_err().to_string().contains("lists no point"));
    assert!(short.unwrap_err().to_string().contains("lacks the point"));
}
