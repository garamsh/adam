//! Each row run on a small body that does what a body has to, and on the same body with one thing
//! wrong, which the row has to fail for. Without the second a row may pass whatever a body does.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::core::v1alpha1::{ActionContent, End, Outcome};
use tokio::time::Instant;

use super::*;
use crate::model::{self, Call};
use crate::script::{EDITED_FILE, HELD_SECONDS, RUN_WAIT_SECONDS};

/// What is wrong with the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Wrong {
    #[default]
    Nothing,
    LosesWorkAtAKill,
    RunsTwiceAfterAKill,
    HidesAnUncertainEnd,
    HasNoProcessToKill,
    NeverStopsAtAPoint,
    RunsACancelledCommand,
    RunsAHeldCommandAgain,
    KeepsAHungProcess,
    DoesNotSignalAtAHalt,
    GoesOnWithAHaltedTask,
    ForgetsAStopWithItsConnection,
    SendsFromACutAnswer,
    TakesInputWithAFullDisk,
    Leaks,
    LeavesAProcess,
}

/// The programs of the body, each one process here.
const PROGRAMS: [Target; 4] = [
    Target::Brain,
    Target::Core,
    Target::Launcher,
    Target::Sandbox,
];

/// How long the body takes to end a hung process and to have a killed one back.
const HUNG_FOR: Duration = Duration::from_secs(5);

#[derive(Debug)]
struct Job {
    task: Task,
    /// When its command ends, once it has begun.
    ends: Option<Instant>,
    sending: u32,
}

#[derive(Debug, Default)]
struct Fake {
    wrong: Wrong,
    jobs: VecDeque<Job>,
    given: BTreeSet<u32>,
    numbers: String,
    edited: String,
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
    held: bool,
    supervisor_released: bool,
    failing: bool,
    failed: usize,
    full: bool,
    kills: u64,
    ended: bool,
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
            edited: Task::edited_file_before(),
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

    fn finish(&mut self, job: &Job) {
        let task = &job.task;
        let done = Some(model::Outcome::Done(String::new()));
        self.numbers.push_str(&format!("{}\n", task.number));
        self.ended(task, "run", Outcome::Done);
        let run = Call::Run {
            command: task.command(),
            wait_seconds: RUN_WAIT_SECONDS,
        };
        self.exchanges.push((run, done.clone()));
        let (old, new) = task.edit();
        self.edited = self.edited.replace(&old, &new);
        self.sent(task, "edit", 1, new.clone());
        self.ended(task, "edit", Outcome::Done);
        let edit = Call::Edit {
            path: EDITED_FILE.to_owned(),
            old,
            new,
        };
        self.exchanges.push((edit, done));
        let said = contract::Said {
            say: Some(adam_contract::text::v1alpha1::Say {
                text: model::answer_of(task),
                ..Default::default()
            }),
            ..contract::Said::default()
        };
        self.events.push(event(Data::Said(said)));
        self.requests.push(format!("task {}", task.number));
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
                self.processes.retain(|_, one| *one != place);
                self.start_process(place);
            }
        }
        if self.away_until.is_some_and(|back| now >= back) {
            self.away_until = None;
            if self.stop_pending && self.wrong != Wrong::ForgetsAStopWithItsConnection {
                self.cancel_present();
            }
            self.stop_pending = false;
        }
        loop {
            if self.full_stop() {
                return;
            }
            let Some(job) = self.jobs.front_mut() else {
                return;
            };
            let Some(ends) = job.ends else {
                let length = match job.task.number {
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
        self.failing || self.held || (self.halted && !self.stop_pending)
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
            });
        }
    }

    fn killed(&mut self, place: usize) {
        self.kills += 1;
        self.stopped.remove(&place);
        self.start_process(place);
        let target = PROGRAMS[place];
        if target == Target::Sandbox {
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
        if connection_stopped {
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

    async fn status(&mut self) -> Result<contract::Status, Error> {
        self.tick();
        Ok(contract::Status {
            idle: self.jobs.is_empty() && self.away_until.is_none(),
            disk_full: self.full,
            ..contract::Status::default()
        })
    }

    async fn events(&mut self) -> Result<Events, Error> {
        self.tick();
        Ok(Events {
            all: self.events.clone(),
        })
    }

    fn numbers(&mut self) -> String {
        self.tick();
        self.numbers.clone()
    }

    fn edited(&mut self) -> String {
        self.tick();
        self.edited.clone()
    }

    fn prepare(&mut self, task: &Task) -> Result<(), Error> {
        let (old, new) = task.edit();
        if !self.edited.contains(&old) && !self.edited.contains(&new) {
            self.edited.push_str(&old);
        }
        Ok(())
    }

    fn running(&mut self, task: &Task) -> Result<bool, Error> {
        self.tick();
        let present = self.jobs.front();
        Ok(!self.held && present.is_some_and(|job| job.task == *task && job.ends.is_some()))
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
                    self.killed(place);
                }
            }
        }
        Ok(())
    }

    fn is_stopped(&mut self, process: Process) -> bool {
        let armed = |place| match PROGRAMS[place] {
            Target::Core => self.armed.contains("core"),
            Target::Launcher => self.armed.contains("launcher"),
            Target::Brain => self.armed.contains(crate::stop::BRAIN),
            _ => false,
        };
        self.wrong != Wrong::NeverStopsAtAPoint
            && self.processes.get(&process.pid).copied().is_some_and(armed)
    }

    fn is_alive(&mut self, process: Process) -> bool {
        self.tick();
        self.processes.contains_key(&process.pid)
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

    fn usage(&mut self, _processes: &[Process]) -> Result<(u64, u64, u64), Error> {
        self.kills += 1;
        let memory = if self.wrong == Wrong::Leaks {
            1000 + 100 * self.kills
        } else {
            1000
        };
        Ok((memory, 10, 100))
    }

    fn arm(&mut self, name: &str, _point: &str) -> Result<(), Error> {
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
        self.requests.clone()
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
}

fn points(program: Program) -> Result<Vec<String>, Missing> {
    let names: &[&str] = match program {
        Program::Core => &["intent.before"],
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
    work_lost_at_a_kill_is_found,
    restart_no_loss,
    LosesWorkAtAKill,
    "Missing"
);
on_many_bodies!(
    a_run_with_no_kill_fails,
    restart_no_loss,
    HasNoProcessToKill,
    "no kill"
);
on_many_bodies!(
    a_command_run_twice_is_found,
    no_action_twice,
    RunsTwiceAfterAKill,
    "Repeated"
);
on_many_bodies!(
    an_uncertain_end_kept_from_the_brain_is_found,
    no_action_twice,
    HidesAnUncertainEnd,
    "Uncertain"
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
    input_taken_with_a_full_disk_is_found,
    the_disk_is_full,
    TakesInputWithAFullDisk,
    "new input was taken"
);
on_one_body!(a_leak_is_found, a_long_run, Leaks, "memory");
on_one_body!(
    a_process_left_over_is_found,
    a_long_run,
    LeavesAProcess,
    "left over"
);

#[tokio::test(start_paused = true)]
async fn a_point_that_stops_nothing_fails_the_row() {
    let right = restart_at_each_write(|| Ok(Fake::new(Wrong::Nothing)), points).await;
    let wrong = restart_at_each_write(|| Ok(Fake::new(Wrong::NeverStopsAtAPoint)), points).await;

    judged(right, wrong, "a stop at");
}

#[tokio::test(start_paused = true)]
async fn a_list_without_its_points_fails_the_row() {
    let start = || Ok(Fake::new(Wrong::Nothing));

    let empty = restart_at_each_write(start, |_| Ok(Vec::new())).await;
    let short = restart_at_each_write(start, |_| Ok(vec!["intent.before".to_owned()])).await;

    assert!(empty.unwrap_err().to_string().contains("lists no point"));
    assert!(short.unwrap_err().to_string().contains("lacks the point"));
}
