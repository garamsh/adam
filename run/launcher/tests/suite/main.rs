//! The suite of `adam.launcher.v1beta2`, against the built program with real boxes. Each check starts
//! the launcher anew, plays the core by the contract and looks only at what the launcher says and does.
//! The test program is also the [probe] that the suite has started as a plugin.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]

mod checks;
mod mail;
mod place;
mod probe;

use std::fmt::Display;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const LONGEST: Duration = Duration::from_secs(60);
const AT_ONCE: usize = 6;

/// Why a check did not pass.
#[derive(Debug)]
struct Failure(String);

impl<E: Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

/// How a check ended.
type Outcome = Result<(), Failure>;

/// Ends the check unless this holds.
fn ensure(holds: bool, problem: impl Into<String>) -> Outcome {
    if holds {
        Ok(())
    } else {
        Err(Failure(problem.into()))
    }
}

type Run = Box<dyn Fn(PathBuf) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send>;

/// One rule of the contract, and how it is looked at. It is given the program under test.
struct Check {
    name: &'static str,
    run: Run,
}

impl Check {
    fn new<F, T>(name: &'static str, run: F) -> Self
    where
        F: Fn(PathBuf) -> T + Send + 'static,
        T: Future<Output = Outcome> + Send + 'static,
    {
        Self {
            name,
            run: Box::new(move |program| Box::pin(run(program))),
        }
    }
}

/// Runs the checks whose name holds `only`, and prints one line for each, with the problem below.
/// Returns how many did not pass, or `None` when there was nothing to run.
async fn run(checks: Vec<Check>, program: PathBuf, only: &str) -> Option<usize> {
    let places = Arc::new(Semaphore::new(AT_ONCE));
    let mut running = JoinSet::new();
    for check in checks {
        if !check.name.contains(only) {
            continue;
        }
        let (check_run, places) = ((check.run)(program.clone()), Arc::clone(&places));
        running.spawn(async move {
            let _place = places.acquire_owned().await;
            let ended = tokio::time::timeout(LONGEST, check_run).await;
            let ended =
                ended.unwrap_or_else(|_| Err(Failure(format!("not over after {LONGEST:?}"))));
            (check.name, ended)
        });
    }
    if running.is_empty() {
        return None;
    }
    let mut failed = 0;
    while let Some(ended) = running.join_next().await {
        match ended {
            Ok((name, Ok(()))) => println!("ok      {name}"),
            Ok((name, Err(Failure(problem)))) => {
                failed += 1;
                println!("FAILED  {name}\n        {problem}");
            }
            Err(error) => {
                failed += 1;
                println!("FAILED  a check broke\n        {error}");
            }
        }
    }
    Some(failed)
}

fn main() -> ExitCode {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().is_some_and(|word| word == probe::WORD) {
        return match probe::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(Failure(problem)) => {
                eprintln!("{problem}");
                ExitCode::FAILURE
            }
        };
    }
    let only = words
        .iter()
        .find(|word| !word.starts_with('-'))
        .map_or("", String::as_str);
    let program = env!("CARGO_BIN_EXE_adam-launcher").into();
    let failed = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a runtime starts")
        .block_on(run(checks::checks(), program, only));
    if failed == Some(0) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
