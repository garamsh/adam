//! What the rows share: a run of the script with faults in it, and its judgement.

use std::ffi::OsStr;
use std::time::{Duration, Instant};

use adam_stability::body::Body;
use adam_stability::check::{Failure, judge};
use adam_stability::fake::FakeModel;
use adam_stability::fault::{self, Fault};
use adam_stability::needs::name_of;
use adam_stability::script::Task;
use adam_stability::{Error, stage};
use rustix::process::Pid;

pub type Test = Result<(), Error>;

/// How long a run of the script may take to become idle after its last input.
pub const SETTLE: Duration = Duration::from_secs(600);

/// A process of a body that a fault is put into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Brain,
    Core,
    Launcher,
    Sandbox,
    WholeBody,
}

/// A body started from new folders.
pub fn start() -> Result<(Body, FakeModel), Error> {
    let (programs, model) = stage()?;
    let body = Body::start(&programs, &model, &[])?;
    Ok((body, model))
}

/// The processes of the body that `target` means.
pub fn processes(body: &Body, target: Target) -> Result<Vec<Pid>, Error> {
    let folder = body.folder();
    let folder: &OsStr = folder.as_os_str();
    let programs = body.programs();
    let core = name_of(&programs.core);
    let brain = name_of(&programs.brain);
    let sandbox = name_of(&programs.sandbox);
    let launcher = fault::processes(name_of(&programs.launcher), folder)?;
    let below = |program| -> Result<Vec<Pid>, Error> {
        let mut found = Vec::new();
        for one in &launcher {
            found.extend(fault::below(*one, Some(program))?);
        }
        Ok(found)
    };
    Ok(match target {
        Target::Core => fault::processes(core, folder)?,
        Target::Brain => below(brain)?,
        Target::Sandbox => below(sandbox)?,
        Target::Launcher => launcher.clone(),
        Target::WholeBody => {
            let command_line = Pid::from_raw(body.command_line().cast_signed());
            let mut all = command_line.into_iter().collect::<Vec<_>>();
            all.extend(fault::processes(core, folder)?);
            all.extend(below(brain)?);
            all.extend(below(sandbox)?);
            all.extend(&launcher);
            all
        }
    })
}

/// Puts `what` into the target, and starts the command line again when that was the whole body.
pub fn hit(body: &mut Body, target: Target, what: Fault) -> Result<bool, Error> {
    let found = processes(body, target)?;
    for pid in &found {
        fault::put(what, *pid)?;
    }
    if target == Target::WholeBody {
        body.run_again()?;
    }
    Ok(!found.is_empty())
}

/// A number below `below` from `seed`, which it moves on. The seed of a run is printed, so that
/// its faults can be put again at the same times.
pub fn random(seed: &mut u64, below: u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed % below.max(1)
}

pub fn seed() -> u64 {
    let seed = std::time::SystemTime::UNIX_EPOCH
        .elapsed()
        .map_or(1, |since| since.as_nanos() as u64)
        | 1;
    println!("seed {seed}");
    seed
}

/// Waits until `done` says so, and fails when it has not within `limit`.
pub async fn until(
    what: &str,
    limit: Duration,
    mut done: impl FnMut() -> Result<bool, Error>,
) -> Result<Duration, Error> {
    let from = Instant::now();
    while !done()? {
        if from.elapsed() > limit {
            return Err(format!("{what}: not within {limit:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(from.elapsed())
}

/// Gives the body the inputs of the whole script, without waiting for their answers.
pub async fn give_script(body: &Body) -> Test {
    for task in Task::all() {
        body.say(&task).await?;
    }
    Ok(())
}

/// Waits for the body to be idle and judges what it left.
pub async fn judged(body: &Body) -> Result<Vec<Failure>, Error> {
    body.idle(SETTLE).await?;
    Ok(judge(&body.left_behind().await?))
}
