//! The rows of docs/architecture/failure.md, "What has to pass", that run on one PC. Each row also
//! sees to it that its fault took place: a row in which nothing was killed, stopped, held or filled
//! fails.

use std::collections::BTreeSet;
use std::io::Write as _;
use std::time::Duration;

use adam_contract::body::v1beta1::Status;
use adam_contract::body::v1beta1::event::Data;
use adam_contract::command::v1beta1::StartEnd;
use adam_contract::command::v1beta1::start_end::How;
use adam_contract::core::v1beta1::{End, Outcome};
use adam_contract::plugin::v1beta1::late_answer;
use futures_util::StreamExt as _;
use prost::Message as _;
use tokio::time::{Instant, sleep, timeout};

use crate::check::{Failure, Run, judge, judge_ends};
use crate::fake::ApiFailure;
use crate::fault::Fault;
use crate::model::{Call, Outcome as Told};
use crate::needs::Missing;
use crate::script::{HELD_FROM, INPUTS, LEFT, LONG_EVERY, REFUSED, Task};
use crate::stop::{Program, SUPERVISOR_POINT};
use crate::subject::{Armed, Events, Process, Setup, Subject, Target, Usage};
use crate::{Error, measure, times};

#[cfg(test)]
mod broken;

/// How long a body has to get through what it was given.
const SETTLE: Duration = Duration::from_secs(600);

/// How many kills may follow one another closely. A brain that dies five times at the same record
/// stops, and reports it.
const KILLS_IN_A_ROW: u32 = 4;

/// How long a body is then left for its brain to get further.
const GETS_FURTHER: Duration = Duration::from_secs(10);

/// How soon a plugin that hangs is ended.
const PLUGIN_HANGS: Duration = Duration::from_secs(10);

/// How long a program may take to run, from the start of the body or from its last end on.
const STARTS: Duration = Duration::from_secs(60);

/// How many failures of a run a row names.
const NAMED: usize = 8;

/// How many bodies at a time are stopped at a write each. Most of such a run is waiting.
const AT_ONCE: usize = 8;

/// How long a call to a body is waited for whose programs may stand at a stop point.
const PATIENCE: Duration = Duration::from_secs(2);

/// How long a body may take to answer that it forgot a conversation. It waits for the units that it
/// reaches for some of this.
const FORGETS: Duration = Duration::from_secs(15);

const TARGETS: [Target; 5] = [
    Target::Brain,
    Target::Core,
    Target::Launcher,
    Target::Computer,
    Target::WholeBody,
];

const BEFORE_MARK: &str = "supervisor-start-mark.before";

/// The points the table names beside each write: right after the launcher has started a process, and
/// before and after the start mark of a supervisor.
const LAUNCHER_POINTS: [&str; 4] = [
    "plugin-process.after",
    "box-process.after",
    BEFORE_MARK,
    "supervisor-start-mark.after",
];

/// What a row gives.
pub type Row = Result<(), Error>;

macro_rules! ensure {
    ($holds:expr, $($why:tt)+) => {
        if !$holds {
            return Err(format!($($why)+).into());
        }
    };
}

async fn until<S: Subject>(
    body: &mut S,
    what: &str,
    limit: Duration,
    mut done: impl AsyncFnMut(&mut S) -> Result<bool, Error>,
) -> Result<Duration, Error> {
    let from = Instant::now();
    while !done(body).await? {
        ensure!(from.elapsed() <= limit, "{what}: not within {limit:?}");
        sleep(Duration::from_millis(20)).await;
    }
    Ok(from.elapsed())
}

async fn is_idle(body: &mut impl Subject) -> bool {
    let status = timeout(Duration::from_secs(5), body.status()).await;
    matches!(status, Ok(Ok(status)) if status.idle && status.open_actions.is_empty())
}

async fn idle<S: Subject>(body: &mut S) -> Row {
    until(body, "the body is idle", SETTLE, async |body| {
        Ok(is_idle(body).await)
    })
    .await?;
    Ok(())
}

async fn give(body: &mut impl Subject, tasks: &[Task]) -> Row {
    for task in tasks {
        body.say(task).await?;
    }
    Ok(())
}

async fn give_script(body: &mut impl Subject) -> Result<Vec<Task>, Error> {
    let tasks: Vec<Task> = Task::all().collect();
    give(body, &tasks).await?;
    Ok(tasks)
}

/// Has a body whose row failed say what it did last, since it goes with the row.
pub async fn explained(body: &mut impl Subject, row: Row) -> Row {
    if let Err(error) = &row {
        // The row that holds this body may be ended before it says why.
        println!("a body failed: {error}");
        body.tell().await;
    }
    row
}

/// Which of its events a body has to have kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kept {
    All,
    /// Its core was killed or its disk was full, and either may leave some out.
    WhatItCould,
}

impl Kept {
    /// After a fault on `target`.
    fn after(target: Target) -> Kept {
        match target {
            Target::Core | Target::WholeBody => Kept::WhatItCould,
            _ => Kept::All,
        }
    }
}

/// The events of a body whose core was not killed and whose disk had room, so that none may be missing.
async fn all_events(body: &mut impl Subject) -> Result<Events, Error> {
    let events = body.events().await?;
    ensure!(
        events.gaps.is_empty(),
        "events are missing up to {:?}",
        events.gaps
    );
    Ok(events)
}

/// Waits for the body to be done and judges all it did for `tasks`.
async fn verdict(body: &mut impl Subject, tasks: &[Task], kept: Kept) -> Row {
    idle(body).await?;
    let events = match kept {
        Kept::All => all_events(body).await?,
        Kept::WhatItCould => body.events().await?,
    };
    let run = Run {
        numbers: body.numbers(),
        edited: body.edited(),
        said: events.said(),
        sent: events.sent_with_an_intent()?,
    };
    let mut failures = judge(&run, tasks);
    failures.extend(judge_ends(&events, &body.exchanges()));
    all_well("the run failed", &failures)
}

/// Fails a run for `failures`, of which it names the first.
fn all_well(what: &str, failures: &[Failure]) -> Row {
    let count = failures.len();
    let first: Vec<String> = failures
        .iter()
        .take(NAMED)
        .map(Failure::to_string)
        .collect();
    ensure!(count == 0, "{what} in {count} ways: {}", first.join("; "));
    Ok(())
}

fn random(seed: &mut u64, below: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % below.max(1)
}

fn seed() -> u64 {
    let seed = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(1, |since| since.as_nanos() as u64)
        | 1;
    println!("seed {seed}");
    seed
}

/// The processes of `target`, once it has one.
async fn running_processes<S: Subject>(
    body: &mut S,
    target: Target,
) -> Result<Vec<Process>, Error> {
    let mut found = Vec::new();
    until(body, &format!("{target:?} runs"), STARTS, async |body| {
        found = body.processes(target)?;
        Ok(!found.is_empty())
    })
    .await?;
    Ok(found)
}

async fn kill(body: &mut impl Subject, target: Target, processes: &[Process]) -> Row {
    body.fault(Fault::Kill, processes)?;
    if target == Target::WholeBody {
        body.revive().await?;
    }
    Ok(())
}

/// Kills `target` at random moments while the body has work, at most `kills` times, and gives how
/// often it killed something.
async fn killed_run(
    body: &mut impl Subject,
    target: Target,
    kills: u32,
    seed: &mut u64,
) -> Result<u32, Error> {
    let from = Instant::now();
    let mut done = 0;
    while done < kills && from.elapsed() < SETTLE {
        sleep(Duration::from_millis(100 + random(seed, 3000))).await;
        if is_idle(body).await {
            break;
        }
        let found = body.processes(target)?;
        if !found.is_empty() {
            kill(body, target, &found).await?;
            done += 1;
            if done % KILLS_IN_A_ROW == 0 {
                sleep(GETS_FURTHER).await;
            }
        }
    }
    ensure!(done > 0, "no kill of {target:?} fell into the run");
    Ok(done)
}

/// Kills `target` while the body works, on as many bodies as the kills need, and looks for lost work.
pub async fn restart_no_loss<S: Subject>(
    mut start: impl FnMut() -> Result<S, Error>,
    target: Target,
) -> Row {
    let mut seed = seed();
    let mut left = times(3, 300);
    while left > 0 {
        let mut body = start()?;
        let mut done = 0;
        let row = async {
            let tasks = give_script(&mut body).await?;
            done = killed_run(&mut body, target, left, &mut seed).await?;
            verdict(&mut body, &tasks, Kept::after(target)).await
        };
        let row = row.await;
        explained(&mut body, row)
            .await
            .map_err(|error| format!("after {done} kills of {target:?}: {error}"))?;
        left -= done;
    }
    Ok(())
}

/// The same for the connection of `target` alone, on a body that has it, and then the row of a plugin
/// that hangs.
pub async fn a_connection_dies_and_hangs<S: Subject>(
    mut start: impl FnMut() -> Result<S, Error>,
    target: Target,
) -> Row {
    restart_no_loss(&mut start, target).await?;
    let mut body = start()?;
    let row = hang(&mut body, &[target], PLUGIN_HANGS).await;
    explained(&mut body, row).await
}

/// The command that `stir` cancels, and the one it halts.
fn held(number: u32) -> Task {
    Task {
        number: HELD_FROM + number,
    }
}

/// One stop point.
#[derive(Debug)]
struct At {
    program: Program,
    point: String,
}

/// What brings a body to a stop point.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Occasion {
    /// The start of the body and its work, with a cancel, a halt and a second start of the program.
    Work,
    /// The supervisor of a command is at work.
    Command,
    /// The supervisor refuses a command.
    Refusal,
    /// The launcher makes the folder of the commands.
    MadeFolder,
    /// The disk is full.
    FullDisk,
    /// The box of a running command is lost.
    LostBox,
    /// The connection asks for a command that has not started.
    NotStarted,
    /// The launcher starts long after commands were forgotten.
    Forgotten,
    /// A command ends that nothing waits for.
    LeftCommand,
    /// The log of a plugin is too long.
    LongLog,
    /// The conversation is forgotten after the work.
    Forget,
}

impl At {
    fn setup(&self) -> Setup {
        match self.occasion() {
            Occasion::MadeFolder => Setup::MadeFolder,
            Occasion::FullDisk => Setup::SmallDisk,
            _ => Setup::Plain,
        }
    }

    /// The point, unless it can be armed only once the body is there, as the small disk is.
    fn armed_from_the_start(&self) -> Option<Armed<'_>> {
        (self.setup() != Setup::SmallDisk).then_some(Armed {
            name: self.name(),
            point: &self.point,
        })
    }

    fn target(&self) -> Target {
        match self.program {
            Program::Core => Target::Core,
            Program::Launcher => Target::Launcher,
            Program::Brain => Target::Brain,
        }
    }

    /// Which events the body has to have kept after it.
    fn kept(&self) -> Kept {
        match self.occasion() {
            Occasion::FullDisk => Kept::WhatItCould,
            _ => Kept::after(self.target()),
        }
    }

    fn is_of_a_supervisor(&self) -> bool {
        self.point.starts_with(SUPERVISOR_POINT)
    }

    /// The name of the program that stops there.
    fn name(&self) -> &'static str {
        match self.is_of_a_supervisor() {
            true => "supervisor",
            false => self.program.names()[0],
        }
    }

    fn occasion(&self) -> Occasion {
        match self.point.split('.').next().unwrap_or_default() {
            "erase" | "erase-mark" | "erase-events" | "rewrite" | "wiped" | "actions-erased" => {
                Occasion::Forget
            }
            // The launcher forgets a command by a point of the same name.
            "forget" if self.program == Program::Core => Occasion::Forget,
            "supervisor-refusal" => Occasion::Refusal,
            _ if self.is_of_a_supervisor() => Occasion::Command,
            "folder" | "folder-identity" => Occasion::MadeFolder,
            "reserve-release" => Occasion::FullDisk,
            "lost" => Occasion::LostBox,
            "not-started" | "settle" | "settled-name" => Occasion::NotStarted,
            "drop" | "drop-name" => Occasion::Forgotten,
            "ended" => Occasion::LeftCommand,
            "log" => Occasion::LongLog,
            _ => Occasion::Work,
        }
    }

    /// What is given to the body. Only the whole script is so long that it is summed up.
    fn tasks(&self) -> Vec<Task> {
        let few = Task::all().take(LONG_EVERY as usize + 2);
        match self.occasion() {
            _ if self.point.starts_with("summary.") => Task::all().collect(),
            Occasion::LeftCommand => few.chain([LEFT]).collect(),
            _ => few.collect(),
        }
    }

    /// The processes that stand at the point.
    fn stopped(&self, body: &mut impl Subject) -> Result<Vec<Process>, Error> {
        let mut found = body.processes(self.target())?;
        found.retain(|one| body.is_stopped(*one));
        Ok(found)
    }

    fn is_passed(&self, body: &mut impl Subject) -> Result<bool, Error> {
        if self.is_of_a_supervisor() {
            return Ok(!body.held_supervisors().is_empty());
        }
        Ok(!self.stopped(body)?.is_empty())
    }

    /// Does `what` until it is done, the body stands at the point or `limit` is over. Says whether it
    /// stands there.
    async fn or_passed<S: Subject>(
        &self,
        body: &mut S,
        limit: Duration,
        mut what: impl AsyncFnMut(&mut S) -> Result<bool, Error>,
    ) -> Result<bool, Error> {
        let from = Instant::now();
        while !self.is_passed(body)? {
            // A program that stands at the point, or was killed, gives no answer.
            let done = timeout(PATIENCE, what(body)).await;
            if matches!(done, Ok(Ok(true))) || from.elapsed() > limit {
                return self.is_passed(body);
            }
            sleep(Duration::from_millis(20)).await;
        }
        Ok(true)
    }

    /// Kills the program itself, or what is given, and waits until it runs again.
    async fn kill_and_wait<S: Subject>(&self, body: &mut S, target: Target) -> Result<bool, Error> {
        let old = running_processes(body, target).await?;
        body.fault(Fault::Kill, &old)?;
        self.or_passed(body, STARTS, async |body| {
            let now = body.processes(target)?;
            Ok(!now.is_empty() && now.iter().all(|one| !old.contains(one)))
        })
        .await
    }

    /// Gives a held command and waits until it runs.
    async fn hold<S: Subject>(&self, body: &mut S, number: u32) -> Result<bool, Error> {
        let task = held(number);
        let said = self
            .or_passed(body, STARTS, async |body| {
                body.try_say(&task).await?;
                Ok(true)
            })
            .await?;
        Ok(said
            || self
                .or_passed(body, STARTS, async |body| body.running(&task))
                .await?)
    }

    /// Cancels one command and halts another. Says, like each part of it, whether the body stands at
    /// the point by then.
    async fn stir<S: Subject>(&self, body: &mut S) -> Result<bool, Error> {
        if self.hold(body, 0).await? {
            return Ok(true);
        }
        // Its second start has points that the first has not.
        if !self.is_of_a_supervisor() && self.kill_and_wait(body, self.target()).await? {
            return Ok(true);
        }
        let cancelled = self.or_passed(body, STARTS, async |body| {
            body.cancel("stir").await?;
            Ok(!body.running(&held(0))?)
        });
        if cancelled.await? || self.hold(body, 1).await? {
            return Ok(true);
        }
        self.or_passed(body, STARTS, async |body| {
            let number = body.halt().await?;
            body.resume(number).await?;
            Ok(!body.running(&held(1))?)
        })
        .await
    }

    /// Gives the body its tasks, notes in `taken` those it took and waits until it has no more work.
    async fn work<S: Subject>(
        &self,
        body: &mut S,
        taken: &mut BTreeSet<u32>,
    ) -> Result<bool, Error> {
        for task in self.tasks() {
            let said = self.or_passed(body, STARTS, async |body| {
                body.try_say(&task).await?;
                taken.insert(task.number);
                Ok(true)
            });
            if said.await? {
                return Ok(true);
            }
        }
        self.or_passed(body, SETTLE, async |body| Ok(is_idle(body).await))
            .await
    }

    /// Brings the body to the point, unless its start did. Notes in `taken` the numbers of the inputs
    /// that the body took on the way.
    async fn reach<S: Subject>(
        &self,
        body: &mut S,
        taken: &mut BTreeSet<u32>,
    ) -> Result<bool, Error> {
        match self.occasion() {
            Occasion::Work | Occasion::Command | Occasion::MadeFolder => {
                Ok(self.stir(body).await? || self.work(body, taken).await?)
            }
            Occasion::Refusal => {
                body.say(&REFUSED).await?;
                self.or_passed(body, STARTS, async |_| Ok(false)).await
            }
            Occasion::FullDisk => {
                let long = Task { number: LONG_EVERY };
                body.say(&long).await?;
                taken.insert(long.number);
                until(body, "the long command runs", STARTS, async |body| {
                    body.running(&long)
                })
                .await?;
                body.fill_disk()?;
                self.or_passed(body, STARTS, async |body| {
                    let number = body.halt().await?;
                    body.resume(number).await?;
                    Ok(false)
                })
                .await
            }
            Occasion::LostBox => {
                if self.hold(body, 0).await? {
                    return Ok(true);
                }
                let all = running_processes(body, Target::LauncherAndBoxes).await?;
                body.fault(Fault::Kill, &all)?;
                self.or_passed(body, STARTS, async |_| Ok(false)).await
            }
            Occasion::NotStarted => {
                hold_before_start(body).await?;
                taken.insert(FIRST.number);
                Ok(self.kill_and_wait(body, Target::Computer).await?
                    || self.or_passed(body, STARTS, async |_| Ok(false)).await?)
            }
            Occasion::Forgotten => {
                if self.work(body, taken).await? {
                    return Ok(true);
                }
                until(body, "the commands are forgotten", STARTS, async |body| {
                    Ok(body.age_forgotten().is_ok())
                })
                .await?;
                Ok(self.kill_and_wait(body, Target::Launcher).await?
                    || self.or_passed(body, STARTS, async |_| Ok(false)).await?)
            }
            Occasion::LeftCommand => self.work(body, taken).await,
            Occasion::LongLog => {
                running_processes(body, Target::Brain).await?;
                body.lengthen_a_log()?;
                self.or_passed(body, STARTS, async |_| Ok(false)).await
            }
            Occasion::Forget => {
                if self.work(body, taken).await? {
                    return Ok(true);
                }
                holds_all(body, &self.tasks())?;
                self.or_passed(body, STARTS, async |body| {
                    Ok(body.forget().await?.is_empty())
                })
                .await
            }
        }
    }

    /// Kills what stands at the point and sees to it that nothing stops any more.
    async fn go_on<S: Subject>(&self, body: &mut S) -> Row {
        body.disarm(self.name())?;
        let killed = match self.is_of_a_supervisor() {
            // The held supervisor is the first process of a box, and all boxes end.
            true => running_processes(body, Target::LauncherAndBoxes).await?,
            false => self.stopped(body)?,
        };
        body.fault(Fault::Kill, &killed)?;
        for supervisor in body.held_supervisors() {
            body.release(&supervisor)?;
        }
        if self.occasion() == Occasion::FullDisk {
            body.free_disk()?;
        }
        Ok(())
    }
}

/// Ends the held commands that a stop left to the body, and waits until it has no more work. A cancel
/// lets a command go on that no call waits for any more, so a halt ends them. It ends the brain's task
/// too, so a new input tells the brain to go on with what else it was asked.
async fn settle_stir<S: Subject>(body: &mut S) -> Row {
    let mut asked = 0;
    until(
        body,
        "the body is idle after the stop",
        SETTLE,
        async |body| {
            let status = timeout(PATIENCE, body.status()).await;
            let Ok(Ok(status)) = status else {
                return Ok(false);
            };
            if let Some(halt) = status.halt.filter(|halt| halt.halted) {
                body.resume(halt.number).await?;
            }
            for number in 0..2 {
                if body.running(&held(number))? {
                    asked += 1;
                    let halt = body.halt().await?;
                    until(body, "the halted command ends", STARTS, async |body| {
                        Ok(!body.running(&held(number))?)
                    })
                    .await?;
                    body.resume(halt).await?;
                    body.queue(&format!("go-on-{asked}")).await?;
                }
            }
            if asked == 0 {
                asked += 1;
                body.queue("go-on").await?;
            }
            Ok(is_idle(body).await)
        },
    )
    .await?;
    Ok(())
}

/// Sees to it that there is something to forget: a file of the body tells of each of `tasks`.
fn holds_all(body: &mut impl Subject, tasks: &[Task]) -> Row {
    let told: BTreeSet<u32> = body
        .told_of(tasks)?
        .iter()
        .map(|(task, _)| task.number)
        .collect();
    let untold = tasks.iter().find(|task| !told.contains(&task.number));
    ensure!(
        untold.is_none(),
        "no file told of {untold:?} before it was forgotten"
    );
    Ok(())
}

/// Asks for the conversation of `tasks` to be forgotten until nothing of it is left, as a host does
/// that got no answer, and judges the body by its files and by the conversation after it.
async fn nothing_is_left<S: Subject>(body: &mut S, mut tasks: Vec<Task>) -> Row {
    until(
        body,
        "the conversation is forgotten",
        SETTLE,
        async |body| {
            let left = timeout(FORGETS, body.forget()).await;
            Ok(matches!(left, Ok(Ok(left)) if left.is_empty()))
        },
    )
    .await?;
    let told = body.told_of(&tasks)?;
    ensure!(
        told.is_empty(),
        "a file still tells of a forgotten input: {told:?}"
    );

    let before = body.requests().len();
    let next = Task {
        number: tasks.len() as u32 + 1,
    };
    body.say(&next).await?;
    idle(body).await?;
    let requests = body.requests();
    let later = requests.get(before..).unwrap_or_default();
    ensure!(
        !later.is_empty(),
        "the model was asked nothing after the forgetting"
    );
    let known = tasks
        .iter()
        .find(|task| later.iter().any(|one| one.contains(&task.command())));
    ensure!(
        known.is_none(),
        "the next conversation knows of {known:?}, which was forgotten"
    );

    let events = body.events().await?;
    let run = Run {
        numbers: body.numbers(),
        edited: body.edited(),
        said: events.said(),
        sent: events.sent_with_an_intent()?,
    };
    tasks.push(next.clone());
    let mut failures = judge(&run, &tasks);
    // The answers to the forgotten inputs are gone with them.
    failures.retain(|one| !matches!(one, Failure::Answers(number, 0) if *number != next.number));
    all_well(
        "what the forgotten conversation did is not as it was",
        &failures,
    )
}

/// Kills `target` while its body forgets a conversation, a random moment after it was asked to.
pub async fn a_forgetting_goes_on<S: Subject>(mut start: impl FnMut() -> Result<S, Error>) -> Row {
    let mut seed = seed();
    for target in TARGETS {
        for _ in 0..times(1, 50) {
            let mut body = start()?;
            let moment = Duration::from_millis(random(&mut seed, 400));
            let row = async {
                let tasks: Vec<Task> = Task::all().take(3).collect();
                give(&mut body, &tasks).await?;
                idle(&mut body).await?;
                holds_all(&mut body, &tasks)?;
                let found = running_processes(&mut body, target).await?;
                // The answer may come before the moment, and then the kill follows a forgetting.
                let _ = timeout(moment, body.forget()).await;
                kill(&mut body, target, &found).await?;
                nothing_is_left(&mut body, tasks).await
            };
            let row = row.await;
            explained(&mut body, row).await.map_err(|error| {
                format!("{target:?} was killed {moment:?} after the call: {error}")
            })?;
        }
    }
    Ok(())
}

async fn stop_at<S: Subject>(mut body: S, at: &At) -> Row {
    let row = async {
        if at.armed_from_the_start().is_none() {
            body.arm(at.name(), &at.point)?;
        }
        let mut taken = BTreeSet::new();
        ensure!(
            at.reach(&mut body, &mut taken).await?,
            "it was never passed"
        );
        at.go_on(&mut body).await?;
        let tasks = at.tasks();
        if at.occasion() == Occasion::Forget {
            return nothing_is_left(&mut body, tasks).await;
        }
        // An input that the body took before the stop is its own to keep.
        for task in tasks.iter().filter(|task| !taken.contains(&task.number)) {
            body.say(task).await?;
        }
        settle_stir(&mut body).await?;
        verdict(&mut body, &tasks, at.kept()).await
    };
    let row = row.await;
    explained(&mut body, row).await
}

/// `points` gives the list of the stop points of a program.
pub async fn restart_at_each_write<S: Subject>(
    mut start: impl FnMut(Setup, Option<Armed<'_>>) -> Result<S, Error>,
    points: impl Fn(Program) -> Result<Vec<String>, Missing>,
) -> Row {
    let mut all = Vec::new();
    let mut missing = Vec::new();
    for program in [Program::Core, Program::Launcher, Program::Brain] {
        match points(program) {
            Ok(names) => {
                ensure!(!names.is_empty(), "{} lists no point", program.list_file());
                if program == Program::Launcher {
                    for needed in LAUNCHER_POINTS {
                        ensure!(
                            names.iter().any(|name| name == needed),
                            "{} lacks the point {needed}",
                            program.list_file()
                        );
                    }
                }
                all.extend(names.into_iter().map(|name| (program, name)));
            }
            Err(one) => missing.extend(one.0),
        }
    }
    if !missing.is_empty() {
        return Err(Missing(missing).into());
    }
    // The connection has no writes of its own beside the launcher's and its supervisor's.
    let count = all.len();
    let runs = all.into_iter().map(|(program, point)| {
        let at = At { program, point };
        let body = start(at.setup(), at.armed_from_the_start());
        async move {
            let row = match body {
                Ok(body) => stop_at(body, &at).await,
                Err(error) => Err(error),
            };
            row.map_err(|error| format!("a stop at {}: {error}", at.point))
        }
    });
    let failures: Vec<String> = futures_util::stream::iter(runs)
        .buffer_unordered(AT_ONCE)
        .filter_map(async |result| result.err())
        .collect()
        .await;
    ensure!(
        failures.is_empty(),
        "{} of {count} points failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
    Ok(())
}

/// The task whose command `hold_before_start` holds.
const FIRST: Task = Task { number: 1 };

/// Holds the supervisor of the first command before its start mark, and gives its folder.
async fn hold_before_start<S: Subject>(body: &mut S) -> Result<std::path::PathBuf, Error> {
    body.arm("supervisor", BEFORE_MARK)?;
    body.say(&FIRST).await?;
    until(
        body,
        "the supervisor is held",
        Duration::from_secs(60),
        async |body| Ok(!body.held_supervisors().is_empty()),
    )
    .await?;
    body.disarm("supervisor")?;
    let held = body.held_supervisors().into_iter().next();
    Ok(held.ok_or("the held supervisor is gone")?)
}

/// Lets the held supervisor go and waits for its end.
async fn let_go<S: Subject>(body: &mut S, supervisor: &std::path::Path) -> Row {
    body.release(supervisor)?;
    until(
        body,
        "the supervisor that was held ends",
        Duration::from_secs(60),
        async |body| Ok(!body.supervisor_lives(supervisor)),
    )
    .await?;
    Ok(())
}

fn ends(events: &Events) -> Vec<Outcome> {
    events.ends().map(|(_, end)| end.outcome()).collect()
}

pub async fn a_cancel_before_the_start(body: &mut impl Subject) -> Row {
    let supervisor = hold_before_start(body).await?;

    let brain = running_processes(body, Target::Brain).await?;
    body.fault(Fault::Kill, &brain)?;
    body.cancel("cancel-1").await?;
    // An action that did not start is closed without an event of an end.
    until(
        body,
        "the cancelled action is closed",
        SETTLE,
        async |body| Ok(is_idle(body).await),
    )
    .await?;
    let_go(body, &supervisor).await?;
    idle(body).await?;

    ensure!(body.numbers().is_empty(), "the cancelled command ran");
    let ends = ends(&all_events(body).await?);
    ensure!(
        ends.iter()
            .all(|end| matches!(end, Outcome::Cancelled | Outcome::Unspecified)),
        "the cancelled action ended as {ends:?}"
    );
    Ok(())
}

/// Whether the connection has answered that the command did not start: the action was closed as
/// never sent, or sent once more.
fn not_started(events: &Events) -> bool {
    ends(events).contains(&Outcome::Unspecified)
        || events.sent().iter().any(|(_, sending)| *sending > 1)
}

pub async fn a_slow_start(body: &mut impl Subject) -> Row {
    let supervisor = hold_before_start(body).await?;

    // The core asks the connection that was started anew for its open actions.
    let connection = running_processes(body, Target::Computer).await?;
    body.fault(Fault::Kill, &connection)?;
    until(body, "the answer \"not started\"", SETTLE, async |body| {
        Ok(not_started(&all_events(body).await?))
    })
    .await?;
    let_go(body, &supervisor).await?;
    idle(body).await?;

    let numbers = body.numbers();
    ensure!(
        numbers == "1\n",
        "the command runs once, and the file is {numbers:?}"
    );
    Ok(())
}

pub async fn no_action_twice<S: Subject>(mut start: impl FnMut() -> Result<S, Error>) -> Row {
    let mut body = start()?;
    let row = async {
        let tasks = give_script(&mut body).await?;
        verdict(&mut body, &tasks, Kept::All).await
    };
    let row = row.await;
    explained(&mut body, row).await?;
    let reference = body.requests();
    let mut seed = seed();

    for target in TARGETS {
        let mut body = start()?;
        let row = async {
            let tasks = give_script(&mut body).await?;
            killed_run(&mut body, target, times(1, 20), &mut seed).await?;
            verdict(&mut body, &tasks, Kept::after(target)).await?;
            let uncertain = ends(&body.events().await?).contains(&Outcome::Uncertain);
            ensure!(
                uncertain || lost_a_command(&body.exchanges()) || body.requests() == reference,
                "nothing was uncertain or lost, and the model was asked otherwise"
            );
            Ok(())
        };
        let row = row.await;
        explained(&mut body, row)
            .await
            .map_err(|error| format!("kills of {target:?}: {error}"))?;
    }
    Ok(())
}

/// Whether a command that was called still running turned out not started. The brain tells the model
/// of it, which a run without a kill never does.
fn lost_a_command(exchanges: &[(Call, Option<Told>)]) -> bool {
    exchanges.iter().any(|(_, told)| {
        matches!(told, Some(Told::Ended(said)) if said.ends_with("not started after all."))
    })
}

/// The nth task after the script whose command outlasts `run`.
fn extra_long(nth: u32) -> Task {
    Task {
        number: INPUTS + LONG_EVERY * (nth + 1),
    }
}

/// Stops the processes of each target in turn while the body has work, and waits for others.
async fn hang<S: Subject>(body: &mut S, targets: &[Target], limit: Duration) -> Row {
    let mut tasks = give_script(body).await?;
    let mut nth = 0;
    let kept = targets.iter().map(|target| Kept::after(*target)).max();
    for target in targets {
        for _ in 0..times(1, 20) {
            let task = extra_long(nth);
            nth += 1;
            body.say(&task).await?;
            tasks.push(task);
            ensure!(
                !is_idle(body).await,
                "there is no work while {target:?} hangs"
            );
            // One that has not said hello has longer than one that runs.
            until(body, "every plugin runs", STARTS, async |body| {
                let status = timeout(Duration::from_secs(5), body.status()).await;
                let running = |status: &Status| status.plugins.iter().all(|one| one.running);
                Ok(matches!(status, Ok(Ok(status)) if running(&status)))
            })
            .await?;
            let hung = running_processes(body, *target).await?;
            let mut others = Vec::new();
            for other in [Target::Brain, Target::Computer] {
                if other != *target && *target != Target::Core {
                    others.extend(running_processes(body, other).await?);
                }
            }
            body.fault(Fault::Stop, &hung)?;

            let gone = until(
                body,
                &format!("the hung {target:?} is ended"),
                limit,
                async |body| Ok(hung.iter().all(|one| !body.is_alive(*one))),
            )
            .await?;
            println!("{target:?} was ended after {gone:?}");
            ensure!(
                others.iter().all(|one| body.is_alive(*one)),
                "another plugin was ended while {target:?} hung"
            );
            // One that keeps ending waits up to 30 s before its next start.
            until(body, "it is started again", STARTS, async |body| {
                Ok(!body.processes(*target)?.is_empty())
            })
            .await?;
        }
    }
    verdict(body, &tasks, kept.unwrap_or(Kept::All)).await
}

pub async fn a_plugin_hangs(body: &mut impl Subject) -> Row {
    hang(body, &[Target::Brain, Target::Computer], PLUGIN_HANGS).await
}

pub async fn the_core_hangs(body: &mut impl Subject) -> Row {
    hang(body, &[Target::Core], Duration::from_secs(30)).await
}

/// The actions sent after the event of the halt `number`. What the body says is none of them.
fn sent_after_halt(events: &Events, number: u64) -> Result<Vec<String>, Error> {
    let halt = events
        .all
        .iter()
        .position(|event| {
            matches!(&event.data, Some(Data::Halt(halt)) if halt.halted && halt.number == number)
        })
        .ok_or("no event tells of the halt")?;
    Ok(events.sent_from(halt))
}

/// What happens to the unit between a halt and its `resume`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Between {
    Nothing,
    CoreKilled,
    /// The connection is killed before it can signal, and `resume` comes before it is back.
    ConnectionKilled,
}

async fn halt_once<S: Subject>(body: &mut S, task: &Task, round: u32, between: Between) -> Row {
    body.say(task).await?;
    until(
        body,
        "the command runs",
        Duration::from_secs(60),
        async |body| body.running(task),
    )
    .await?;
    for number in 0..1000 {
        body.queue(&format!("queued-{round}-{number}")).await?;
    }
    ensure!(body.running(task)?, "the command ended before the halt");

    let connection = if between == Between::ConnectionKilled {
        let found = running_processes(body, Target::Computer).await?;
        body.fault(Fault::Stop, &found)?;
        found
    } else {
        Vec::new()
    };
    let number = body.halt().await?;
    if between == Between::ConnectionKilled {
        ensure!(
            body.running(task)?,
            "the signal came before the connection was killed"
        );
        body.fault(Fault::Kill, &connection)?;
        body.resume(number).await?;
        ensure!(
            body.running(task)?,
            "the connection was back before the resume"
        );
        until(
            body,
            "the command is stopped after the resume",
            Duration::from_secs(60),
            async |body| Ok(!body.running(task)?),
        )
        .await?;
    } else {
        let limit = Duration::from_secs(1);
        let took = until(
            body,
            "the command's group is signalled",
            limit,
            async |body| Ok(!body.running(task)?),
        )
        .await?;
        println!("round {round}: signalled within {took:?}");
        if between == Between::CoreKilled {
            let core = running_processes(body, Target::Core).await?;
            body.fault(Fault::Kill, &core)?;
        }
        sleep(Duration::from_secs(5)).await;
        let sent = sent_after_halt(&body.events().await?, number)?;
        ensure!(sent.is_empty(), "started while halted: {sent:?}");
        body.resume(number).await?;
    }
    idle(body).await?;

    let sent = sent_after_halt(&body.events().await?, number)?;
    ensure!(
        sent.is_empty(),
        "started of the halted task after it: {sent:?}"
    );
    let line = task.number.to_string();
    ensure!(
        !body.numbers().lines().any(|one| one == line),
        "the halted command ran to its end"
    );
    Ok(())
}

pub async fn halt(body: &mut impl Subject) -> Row {
    let halts = times(2, 100);
    let cuts = times(1, 20);
    for round in 0..halts + cuts {
        let between = match round {
            _ if round >= halts => Between::ConnectionKilled,
            _ if round % 2 == 1 => Between::CoreKilled,
            _ => Between::Nothing,
        };
        let task = Task {
            number: HELD_FROM + round,
        };
        halt_once(body, &task, round, between)
            .await
            .map_err(|error| format!("round {round}, {between:?}: {error}"))?;
    }
    Ok(())
}

/// How long the connection may take to see that a link is cut, or joined again: it asks a silent
/// follow three times, 15 s each, before it calls the computer away.
const NOTICE: Duration = Duration::from_secs(120);

/// Gives an input whose command goes on for `seconds` and waits until it runs.
async fn start_lasting<S: Subject>(body: &mut S, seconds: u32) -> Result<Task, Error> {
    let task = Task::lasting(seconds);
    body.say(&task).await?;
    until(
        body,
        "the command runs",
        Duration::from_secs(60),
        async |body| body.running(&task),
    )
    .await?;
    // Some of its output comes before the cut.
    sleep(Duration::from_secs(3)).await;
    Ok(task)
}

/// Ensures that the command of `task` was sent once and ran to its end once.
fn ran_once(body: &mut impl Subject, events: &Events, task: &Task) -> Row {
    let command = task.command();
    let sent = events.data().filter(|data| {
        let Data::ActionSent(sent) = data else {
            return false;
        };
        let content = sent.content.as_ref();
        content
            .is_some_and(|content| String::from_utf8_lossy(&content.arguments).contains(&command))
    });
    let sent = sent.count();
    ensure!(sent == 1, "the command was sent {sent} times");
    let line = task.number.to_string();
    let ran = body.numbers().lines().filter(|one| **one == line).count();
    ensure!(ran == 1, "the command ran to its end {ran} times");
    Ok(())
}

/// Ensures that the end of a command holds all it printed.
fn holds_the_output(end: &End, task: &Task) -> Row {
    let end = StartEnd::decode(end.detail.clone())?;
    let whole = task.output();
    ensure!(
        end.how == Some(How::ExitStatus(0)),
        "the command ended otherwise: {:?}",
        end.how
    );
    ensure!(
        end.output_bytes == whole.len() as u64
            && whole.as_bytes().starts_with(&end.head)
            && whole.as_bytes().ends_with(&end.tail)
            && end.dropped_bytes == 0,
        "output is lost: {} bytes of {}, the last of them {:?}",
        end.output_bytes,
        whole.len(),
        String::from_utf8_lossy(&end.tail).lines().last()
    );
    Ok(())
}

pub async fn the_network_is_cut(body: &mut impl Subject) -> Row {
    let cuts: &[u32] = times(&[5, 60], &[5, 60, 600]);
    for cut in cuts {
        let task = start_lasting(body, cut + 15).await?;
        body.cut(true)?;
        sleep(Duration::from_secs((*cut).into())).await;
        ensure!(
            body.running(&task)?,
            "the command stopped with a cut of {cut} s"
        );
        body.cut(false)?;
        idle(body).await?;

        let events = all_events(body).await?;
        let (_, end) = events.ends().last().ok_or("the command has no end")?;
        ensure!(
            end.outcome() == Outcome::Done,
            "after a cut of {cut} s the command ended as {:?}",
            end.outcome()
        );
        ran_once(body, &events, &task).map_err(|error| format!("a cut of {cut} s: {error}"))?;
        holds_the_output(end, &task).map_err(|error| format!("a cut of {cut} s: {error}"))?;
    }
    let failures = judge_ends(&all_events(body).await?, &body.exchanges());
    all_well("an end is lost", &failures)
}

/// Cuts the link for so long that the running command ends `uncertain`.
async fn cut_until_uncertain<S: Subject>(body: &mut S, away: Duration) -> Row {
    let before = all_events(body).await?.ends().count();
    body.cut(true)?;
    until(
        body,
        "the command is uncertain",
        away + NOTICE,
        async |body| Ok(all_events(body).await?.ends().count() > before),
    )
    .await?;
    let events = all_events(body).await?;
    let outcome = events.ends().last().map(|(_, end)| end.outcome());
    ensure!(
        outcome == Some(Outcome::Uncertain),
        "the command ended as {outcome:?} while nothing was heard of it"
    );
    Ok(())
}

/// `away` is the time after which the body calls the command of a computer that is away uncertain.
pub async fn a_long_cut(body: &mut impl Subject, away: Duration) -> Row {
    let task = start_lasting(body, times(240, 30 * 60)).await?;
    let from = Instant::now();
    cut_until_uncertain(body, away).await?;
    sleep(times(Duration::ZERO, Duration::from_secs(20 * 60)).saturating_sub(from.elapsed())).await;
    ensure!(body.running(&task)?, "the command stopped with the cut");
    body.cut(false)?;

    until(
        body,
        "the brain is told that the command runs",
        NOTICE,
        async |body| {
            let told = body.learned();
            Ok(told.iter().any(|text| text.ends_with("is running.")))
        },
    )
    .await?;
    ensure!(
        body.running(&task)?,
        "the command ended before the word that it runs"
    );
    until(body, "the brain is told of the end", SETTLE, async |body| {
        let told = body.learned();
        Ok(told
            .iter()
            .any(|text| text.contains("it is now known: exit status 0")))
    })
    .await?;
    idle(body).await?;

    let events = all_events(body).await?;
    ran_once(body, &events, &task)?;
    let end = events.learned().find_map(|late| match &late.answer {
        Some(late_answer::Answer::Ended(end)) => Some(end),
        _ => None,
    });
    holds_the_output(end.ok_or("no event tells of the end")?, &task)
}

/// Halts the body while the link is cut and joins the link after the `resume`.
pub async fn a_halt_over_a_cut_link(body: &mut impl Subject, away: Duration) -> Row {
    for uncertain in [false, true] {
        // Longer than the cut, so that only the halt can end it.
        let task = start_lasting(body, times(600, 30 * 60) + u32::from(uncertain)).await?;
        if uncertain {
            cut_until_uncertain(body, away).await?;
        } else {
            body.cut(true)?;
        }
        let number = body.halt().await?;
        body.resume(number).await?;
        ensure!(
            body.running(&task)?,
            "the command was stopped over a cut link"
        );
        body.cut(false)?;
        until(
            body,
            "the command is stopped after the link is joined",
            NOTICE,
            async |body| Ok(!body.running(&task)?),
        )
        .await?;
        idle(body).await?;

        let sent = sent_after_halt(&all_events(body).await?, number)?;
        ensure!(
            sent.is_empty(),
            "started of the halted task after it: {sent:?}"
        );
        let line = task.number.to_string();
        ensure!(
            !body.numbers().lines().any(|one| one == line),
            "the halted command ran to its end"
        );
    }
    Ok(())
}

pub async fn the_models_api_fails(body: &mut impl Subject) -> Row {
    let failures = [
        ApiFailure::Status(429),
        ApiFailure::Status(500),
        ApiFailure::Status(529),
        ApiFailure::CutStream,
        ApiFailure::Silence,
    ];
    let mut tasks = Vec::new();
    for (number, failure) in (1..).zip(failures) {
        let task = Task { number };
        body.fail(Some(failure));
        let before = all_events(body).await?.sent().len();
        let failed = body.failed_requests();
        body.say(&task).await?;
        tasks.push(task.clone());
        sleep(times(Duration::from_secs(5), Duration::from_secs(60))).await;
        ensure!(
            body.failed_requests() > failed,
            "the model was not asked under {failure:?}"
        );
        ensure!(
            all_events(body).await?.sent().len() == before,
            "an action was sent while the API gave {failure:?}"
        );

        body.fail(None);
        idle(body).await?;
        let line = task.number.to_string();
        ensure!(
            body.numbers().lines().any(|one| one == line),
            "the work did not go on after {failure:?}"
        );
    }
    verdict(body, &tasks, Kept::All).await
}

pub async fn the_disk_is_full(body: &mut impl Subject) -> Row {
    let (first, long, last) = (
        Task { number: 1 },
        Task { number: LONG_EVERY },
        Task { number: 2 },
    );
    body.say(&first).await?;
    body.say(&long).await?;
    until(
        body,
        "the long command runs",
        Duration::from_secs(60),
        async |body| body.running(&long),
    )
    .await?;

    body.fill_disk()?;
    ensure!(body.try_say(&last).await.is_err(), "new input was taken");
    ensure!(
        body.status().await?.disk_full,
        "the status does not say that the disk is full"
    );
    ensure!(
        body.running(&long)?,
        "no command ran while the disk was full"
    );
    until(
        body,
        "the command ends while the disk is full",
        Duration::from_secs(60),
        async |body| Ok(!body.running(&long)?),
    )
    .await?;
    let number = body.halt().await?;
    body.free_disk()?;
    // A resume is a new write, and the core has none taken before it has its room back.
    until(
        body,
        "the resume is taken",
        Duration::from_secs(30),
        async |body| Ok(body.resume(number).await.is_ok()),
    )
    .await?;

    idle(body).await?;
    body.say(&last).await?;
    verdict(body, &[first, last, long], Kept::WhatItCould).await
}

/// One thing the long run measures, and what it is called.
type Measured = (&'static str, fn(&Usage) -> u64);

/// For how long the body of the long run keeps what it keeps of finished commands and calls, which has
/// no end of its own. The row is several times as long, and fails when none of it is deleted.
pub fn kept_for() -> Duration {
    times(Duration::from_secs(15), Duration::from_secs(30 * 60))
}

/// Runs the script for eight times `kept_for` with the full numbers, while the body is stopped and
/// started again. Memory and open files show in the time between two starts all they would in any
/// longer one. What adds up is the disk, and it does so for the time things are kept.
pub async fn a_long_run(body: &mut impl Subject) -> Row {
    let length = times(Duration::from_secs(120), Duration::from_secs(4 * 3600));
    let between_restarts = times(Duration::from_secs(30), Duration::from_secs(3600));
    let from = Instant::now();
    let mut restarted = Instant::now();
    let mut samples: Vec<Usage> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut number = 0;
    while from.elapsed() < length {
        // A key that was used is the same input, so the script goes on with new numbers.
        number += 1;
        let task = Task { number };
        body.say(&task).await?;
        idle(body).await?;
        let line = number.to_string();
        ensure!(
            body.numbers().lines().any(|one| one == line),
            "input {number} made no work"
        );
        let mut all = running_processes(body, Target::WholeBody).await?;
        all.extend(body.processes(Target::LauncherAndBoxes)?);
        seen.extend(all.iter().copied());
        all.sort();
        all.dedup();
        samples.push(body.usage(&all)?);
        // The pace of a person or a bot; without it a fast body gives more inputs than any run has.
        sleep(Duration::from_secs(1)).await;
        if restarted.elapsed() > between_restarts {
            body.restart().await?;
            restarted = Instant::now();
        }
    }
    let measured: [Measured; 5] = [
        ("memory", |one| one.memory),
        ("open files", |one| one.files),
        ("disk", |one| one.disk),
        ("kept of commands", |one| one.commands),
        ("the journal", |one| one.journal),
    ];
    for (what, of) in measured {
        let values: Vec<u64> = samples.iter().map(of).collect();
        // Past the capture of the test, since a run of hours that passed has to say what it saw.
        writeln!(
            std::io::stderr(),
            "{what}, second and last quarter: {:?} of {} samples",
            measure::quarters(&values),
            values.len()
        )?;
        ensure!(measure::levels_off(&values), "{what}: {values:?}");
    }

    // The last restart may have been just now, and a body that does not run yet cannot be stopped.
    idle(body).await?;
    body.end()?;
    // The launcher gives its boxes 15 s to end in order.
    let limit = Instant::now() + Duration::from_secs(30);
    let mut left: Vec<Process> = seen.into_iter().collect();
    while !left.is_empty() && Instant::now() < limit {
        sleep(Duration::from_millis(200)).await;
        left.retain(|one| body.is_alive(*one));
    }
    let left: Vec<String> = left.into_iter().map(|one| body.describe(one)).collect();
    ensure!(left.is_empty(), "left over: {left:?}");
    Ok(())
}
