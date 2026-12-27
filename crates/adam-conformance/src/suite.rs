//! Black-box suites. Each check starts the program under test anew, plays everything around it by the
//! contract, and looks only at what it says and does.

use std::fmt::Display;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::task::JoinSet;

pub mod body;
pub mod mail;
pub mod place;
pub mod rules;

const LONGEST: Duration = Duration::from_secs(60);
const AT_ONCE: usize = 6;

/// Why a check did not pass.
#[derive(Debug)]
pub struct Failure(pub String);

impl<E: Display> From<E> for Failure {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

/// How a check ended.
pub type Outcome = Result<(), Failure>;

/// Ends the check unless this holds.
pub fn ensure(holds: bool, problem: impl Into<String>) -> Outcome {
    if holds {
        Ok(())
    } else {
        Err(Failure(problem.into()))
    }
}

/// The program under test.
#[derive(Clone, Debug, Default)]
pub struct Subject {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub arguments: Vec<String>,
}

type Run = Box<dyn Fn(Subject) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;

/// One rule of a contract, and how it is looked at.
pub struct Check {
    name: String,
    run: Run,
}

impl Check {
    /// A check under a name that says the rule.
    pub fn new<F, T>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn(Subject) -> T + Send + Sync + 'static,
        T: Future<Output = Outcome> + Send + 'static,
    {
        Self {
            name: name.into(),
            run: Box::new(move |subject| Box::pin(run(subject))),
        }
    }
}

/// The checks of a suite, by its name.
pub fn named(name: &str) -> Option<Vec<Check>> {
    match name {
        "core" => Some(rules::checks()),
        _ => None,
    }
}

/// Runs the checks whose name holds `only`, and prints one line for each, with the problem below. Returns how many did not
/// pass, or `None` when there was nothing to run.
pub async fn run(checks: Vec<Check>, subject: &Subject, only: &str) -> Option<usize> {
    let places = Arc::new(Semaphore::new(AT_ONCE));
    let mut running = JoinSet::new();
    for check in checks {
        if !check.name.contains(only) {
            continue;
        }
        let (subject, places) = (subject.clone(), Arc::clone(&places));
        running.spawn(async move {
            let _place = places.acquire_owned().await;
            let ended = tokio::time::timeout(LONGEST, (check.run)(subject)).await;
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
