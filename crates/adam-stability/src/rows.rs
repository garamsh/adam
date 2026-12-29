//! The rows of docs/architecture/failure.md, "What has to pass", that run on one PC. Each row also
//! sees to it that its fault took place: a row in which nothing was killed, stopped, held or filled
//! fails.

use std::collections::BTreeSet;
use std::time::Duration;

use adam_contract::body::v1alpha1::event::Data;
use adam_contract::command::v1alpha1::StartEnd;
use adam_contract::command::v1alpha1::start_end::How;
use adam_contract::core::v1alpha1::{End, Outcome};
use adam_contract::plugin::v1alpha1::late_answer;
use futures_util::StreamExt as _;
use prost::Message as _;
use tokio::time::{Instant, sleep, timeout};

use crate::check::{Run, judge, judge_ends};
use crate::fake::ApiFailure;
use crate::fault::Fault;
use crate::needs::Missing;
use crate::script::{HELD_FROM, INPUTS, LONG_EVERY, Task};
use crate::stop::{Program, SUPERVISOR_POINT};
use crate::subject::{Events, Process, Subject, Target};
use crate::{Error, measure, times};

#[cfg(test)]
mod broken;

/// How long a body has to get through what it was given.
const SETTLE: Duration = Duration::from_secs(600);

/// How soon a plugin that hangs is ended.
const PLUGIN_HANGS: Duration = Duration::from_secs(10);

/// How many bodies at a time are stopped at a write each. Most of such a run is waiting.
const AT_ONCE: usize = 4;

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

async fn give(body: &mut impl Subject, task: &Task) -> Row {
    body.prepare(task)?;
    body.say(task).await
}

async fn give_script(body: &mut impl Subject) -> Result<Vec<Task>, Error> {
    let tasks: Vec<Task> = Task::all().collect();
    for task in &tasks {
        give(body, task).await?;
    }
    Ok(tasks)
}

/// Waits for the body to be done and judges all it did for `tasks`.
async fn verdict(body: &mut impl Subject, tasks: &[Task]) -> Row {
    idle(body).await?;
    let events = body.events().await?;
    let run = Run {
        numbers: body.numbers(),
        edited: body.edited(),
        said: events.said(),
        sent: events.sent(),
    };
    let mut failures = judge(&run, tasks);
    failures.extend(judge_ends(&events, &body.exchanges()));
    ensure!(failures.is_empty(), "the run failed: {failures:?}");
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

/// The processes of `target`, which has to have one.
fn running_processes(body: &mut impl Subject, target: Target) -> Result<Vec<Process>, Error> {
    let found = body.processes(target)?;
    ensure!(!found.is_empty(), "{target:?} does not run");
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
        }
    }
    ensure!(done > 0, "no kill of {target:?} fell into the run");
    Ok(done)
}

pub async fn restart_no_loss<S: Subject>(start: impl FnMut() -> Result<S, Error>) -> Row {
    kill_each(start, &TARGETS).await
}

/// The same for the connection of `target` alone, on a body that has it, and then the row of a plugin
/// that hangs.
pub async fn a_connection_dies_and_hangs<S: Subject>(
    mut start: impl FnMut() -> Result<S, Error>,
    target: Target,
) -> Row {
    kill_each(&mut start, &[target]).await?;
    hang(&mut start()?, &[target], PLUGIN_HANGS).await
}

async fn kill_each<S: Subject>(
    mut start: impl FnMut() -> Result<S, Error>,
    targets: &[Target],
) -> Row {
    let mut seed = seed();
    for &target in targets {
        let mut left = times(3, 300);
        while left > 0 {
            let mut body = start()?;
            let tasks = give_script(&mut body).await?;
            let done = killed_run(&mut body, target, left, &mut seed).await?;
            verdict(&mut body, &tasks)
                .await
                .map_err(|error| format!("after {done} kills of {target:?}: {error}"))?;
            left -= done;
        }
    }
    Ok(())
}

/// The command that `stir` cancels, and the one it halts.
fn held(number: u32) -> Task {
    Task {
        number: HELD_FROM + number,
    }
}

/// Ends what `stir` left open. A cancel is for the present task, so it is given only while a command
/// of `stir` runs, and never for one of the script.
async fn settle_stir(body: &mut impl Subject) -> Row {
    for number in 0..2 {
        if body.running(&held(number))? {
            body.cancel("after-the-stop").await?;
        }
    }
    if let Some(halt) = body.status().await?.halt.filter(|halt| halt.halted) {
        body.resume(halt.number).await?;
    }
    Ok(())
}

/// Cancels one command and halts another, so that the points of a cancel and a halt are passed. It
/// gives up on a call that a stopped program does not answer.
async fn stir(body: &mut impl Subject) {
    let patience = Duration::from_secs(5);
    for number in 0..2 {
        let _ = timeout(patience, body.say(&held(number))).await;
        sleep(patience).await;
        if number == 0 {
            let _ = timeout(patience, body.cancel("stir-cancel")).await;
        } else if let Ok(Ok(halt)) = timeout(patience, body.halt()).await {
            let _ = timeout(patience, body.resume(halt)).await;
        }
    }
}

async fn stop_at<S: Subject>(
    body: &mut S,
    program: Program,
    point: &str,
) -> Result<Vec<Task>, Error> {
    let target = match program {
        Program::Core => Target::Core,
        Program::Launcher => Target::Launcher,
        Program::Brain => Target::Brain,
    };
    if point.starts_with(SUPERVISOR_POINT) {
        body.arm("supervisor", point)?;
        stir(body).await;
        let tasks = give_script(body).await?;
        until(
            body,
            &format!("a supervisor at {point}"),
            SETTLE,
            async |body| Ok(!body.held_supervisors().is_empty()),
        )
        .await?;
        body.disarm("supervisor")?;
        // The launcher and every box end, the held supervisor with them.
        let all = running_processes(body, Target::LauncherAndBoxes)?;
        body.fault(Fault::Kill, &all)?;
        return Ok(tasks);
    }
    let name = program.names()[0];
    body.arm(name, point)?;
    // Started anew, so that the points of its start are passed with the file there.
    let found = running_processes(body, target)?;
    body.fault(Fault::Kill, &found)?;
    stir(body).await;
    for task in Task::all() {
        body.prepare(&task)?;
        if timeout(Duration::from_secs(5), body.say(&task))
            .await
            .is_err()
        {
            break;
        }
    }
    let mut stopped = Vec::new();
    until(body, &format!("a stop at {point}"), SETTLE, async |body| {
        stopped = body.processes(target)?;
        stopped.retain(|one| body.is_stopped(*one));
        Ok(!stopped.is_empty())
    })
    .await?;
    body.disarm(name)?;
    body.fault(Fault::Kill, &stopped)?;
    // A held command that the stop left open is cancelled, and the script is given to its end. A
    // cancel ends the brain's task, so a new input tells it to go on with what it was asked before.
    settle_stir(body).await?;
    body.queue("go-on").await?;
    idle(body).await?;
    give_script(body).await
}

/// `points` gives the list of the stop points of a program.
pub async fn restart_at_each_write<S: Subject>(
    mut start: impl FnMut() -> Result<S, Error>,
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
        let body = start();
        async move {
            let run = async {
                let mut body = body?;
                let tasks = stop_at(&mut body, program, &point).await?;
                verdict(&mut body, &tasks).await
            };
            let result: Row = run.await;
            result.map_err(|error| format!("a stop at {point}: {error}"))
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

/// Holds the supervisor of the first command before its start mark, and gives its folder.
async fn hold_before_start<S: Subject>(body: &mut S) -> Result<std::path::PathBuf, Error> {
    body.arm("supervisor", BEFORE_MARK)?;
    give(body, &Task { number: 1 }).await?;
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

    let brain = running_processes(body, Target::Brain)?;
    body.fault(Fault::Kill, &brain)?;
    body.cancel("cancel-1").await?;
    until(
        body,
        "the cancelled action has its end",
        SETTLE,
        async |body| Ok(!ends(&body.events().await?).is_empty()),
    )
    .await?;
    let_go(body, &supervisor).await?;
    idle(body).await?;

    ensure!(body.numbers().is_empty(), "the cancelled command ran");
    let ends = ends(&body.events().await?);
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
    let connection = running_processes(body, Target::Computer)?;
    body.fault(Fault::Kill, &connection)?;
    until(body, "the answer \"not started\"", SETTLE, async |body| {
        Ok(not_started(&body.events().await?))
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
    let tasks = give_script(&mut body).await?;
    verdict(&mut body, &tasks).await?;
    let reference = body.requests();
    let mut seed = seed();

    for target in TARGETS {
        let mut body = start()?;
        let tasks = give_script(&mut body).await?;
        killed_run(&mut body, target, times(1, 20), &mut seed).await?;
        verdict(&mut body, &tasks)
            .await
            .map_err(|error| format!("kills of {target:?}: {error}"))?;
        if !ends(&body.events().await?).contains(&Outcome::Uncertain) {
            ensure!(
                body.requests() == reference,
                "kills of {target:?}: nothing was uncertain, and the model was asked otherwise"
            );
        }
    }
    Ok(())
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
    for target in targets {
        for _ in 0..times(1, 20) {
            let task = extra_long(nth);
            nth += 1;
            give(body, &task).await?;
            tasks.push(task);
            ensure!(
                !is_idle(body).await,
                "there is no work while {target:?} hangs"
            );
            let hung = running_processes(body, *target)?;
            body.fault(Fault::Stop, &hung)?;

            let gone = until(
                body,
                &format!("the hung {target:?} is ended"),
                limit,
                async |body| Ok(hung.iter().all(|one| !body.is_alive(*one))),
            )
            .await?;
            println!("{target:?} was ended after {gone:?}");
            until(
                body,
                "it is started again",
                Duration::from_secs(30),
                async |body| Ok(!body.processes(*target)?.is_empty()),
            )
            .await?;
        }
    }
    verdict(body, &tasks).await
}

pub async fn a_plugin_hangs(body: &mut impl Subject) -> Row {
    hang(body, &[Target::Brain, Target::Computer], PLUGIN_HANGS).await
}

pub async fn the_core_hangs(body: &mut impl Subject) -> Row {
    hang(body, &[Target::Core], Duration::from_secs(30)).await
}

/// The actions sent after the event of the halt `number`.
fn sent_after_halt(events: &Events, number: u64) -> Result<Vec<String>, Error> {
    let halt = events
        .all
        .iter()
        .position(|event| {
            matches!(&event.data, Some(Data::Halt(halt)) if halt.halted && halt.number == number)
        })
        .ok_or("no event tells of the halt")?;
    Ok(events.all[halt..]
        .iter()
        .filter_map(|event| match &event.data {
            Some(Data::ActionSent(sent)) => Some(sent.repeat_key.clone()),
            _ => None,
        })
        .collect())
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
        let found = running_processes(body, Target::Computer)?;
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
            let core = running_processes(body, Target::Core)?;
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

        let events = body.events().await?;
        let (_, end) = events.ends().last().ok_or("the command has no end")?;
        ensure!(
            end.outcome() == Outcome::Done,
            "after a cut of {cut} s the command ended as {:?}",
            end.outcome()
        );
        ran_once(body, &events, &task).map_err(|error| format!("a cut of {cut} s: {error}"))?;
        holds_the_output(end, &task).map_err(|error| format!("a cut of {cut} s: {error}"))?;
    }
    let failures = judge_ends(&body.events().await?, &body.exchanges());
    ensure!(failures.is_empty(), "an end is lost: {failures:?}");
    Ok(())
}

/// Cuts the link for so long that the running command ends `uncertain`.
async fn cut_until_uncertain<S: Subject>(body: &mut S, away: Duration) -> Row {
    let before = body.events().await?.ends().count();
    body.cut(true)?;
    until(
        body,
        "the command is uncertain",
        away + NOTICE,
        async |body| Ok(body.events().await?.ends().count() > before),
    )
    .await?;
    let events = body.events().await?;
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

    let events = body.events().await?;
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
        let task = start_lasting(body, 600 + u32::from(uncertain)).await?;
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
        let before = body.events().await?.sent().len();
        let failed = body.failed_requests();
        give(body, &task).await?;
        tasks.push(task.clone());
        sleep(times(Duration::from_secs(5), Duration::from_secs(60))).await;
        ensure!(
            body.failed_requests() > failed,
            "the model was not asked under {failure:?}"
        );
        ensure!(
            body.events().await?.sent().len() == before,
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
    Ok(())
}

pub async fn the_disk_is_full(body: &mut impl Subject) -> Row {
    let (first, long, last) = (
        Task { number: 1 },
        Task { number: LONG_EVERY },
        Task { number: 2 },
    );
    give(body, &first).await?;
    give(body, &long).await?;
    body.prepare(&last)?;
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
    body.resume(number).await?;
    body.free_disk()?;

    idle(body).await?;
    body.say(&last).await?;
    idle(body).await?;
    let numbers = body.numbers();
    for task in [&first, &long, &last] {
        let line = task.number.to_string();
        ensure!(numbers.lines().any(|one| one == line), "{line} is lost");
    }
    let failures = judge_ends(&body.events().await?, &body.exchanges());
    ensure!(failures.is_empty(), "an end is lost: {failures:?}");
    Ok(())
}

pub async fn a_long_run(body: &mut impl Subject) -> Row {
    let length = times(Duration::from_secs(120), Duration::from_secs(72 * 3600));
    let between_restarts = times(Duration::from_secs(30), Duration::from_secs(3600));
    let from = Instant::now();
    let mut restarted = Instant::now();
    let (mut memory, mut files, mut disk) = (Vec::new(), Vec::new(), Vec::new());
    let mut seen = BTreeSet::new();
    let mut number = 0;
    while from.elapsed() < length {
        // A key that was used is the same input, so the script goes on with new numbers.
        number += 1;
        let task = Task { number };
        give(body, &task).await?;
        idle(body).await?;
        let line = number.to_string();
        ensure!(
            body.numbers().lines().any(|one| one == line),
            "input {number} made no work"
        );
        let mut all = running_processes(body, Target::WholeBody)?;
        all.extend(body.processes(Target::LauncherAndBoxes)?);
        seen.extend(all.iter().copied());
        all.sort();
        all.dedup();
        let (kib, open, bytes) = body.usage(&all)?;
        memory.push(kib);
        files.push(open);
        disk.push(bytes);
        // The pace of a person or a bot; without it a fast body gives more inputs than any run has.
        sleep(Duration::from_secs(1)).await;
        if restarted.elapsed() > between_restarts {
            body.restart().await?;
            restarted = Instant::now();
        }
    }
    ensure!(measure::levels_off(&memory), "memory: {memory:?}");
    ensure!(measure::levels_off(&files), "open files: {files:?}");
    ensure!(measure::levels_off(&disk), "disk: {disk:?}");

    body.end()?;
    sleep(Duration::from_secs(10)).await;
    let left: Vec<Process> = seen.into_iter().filter(|one| body.is_alive(*one)).collect();
    ensure!(left.is_empty(), "left over: {left:?}");
    Ok(())
}
