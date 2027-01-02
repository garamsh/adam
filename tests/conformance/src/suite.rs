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

pub mod attach;
pub mod bench;
pub mod body;
pub mod brain;
pub mod command;
pub mod connection;
pub mod core;
pub mod files;
pub mod forget;
pub mod keyboard;
pub mod launcher;
pub mod launcher_v2;
pub mod mail;
pub mod microphone;
pub mod model;
pub mod monitor;
pub mod outputs;
pub mod pending;
pub mod place;
pub mod pointer;
pub mod pools;
pub mod probe;
pub mod probe_v2;
pub mod rules;
pub mod screen;
pub mod seats;
pub mod speaker;
pub mod tools;
pub mod walls;
pub mod whole;
pub mod work;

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

/// In a setting it stands for the URL of the fake model of the check.
pub const MODEL: &str = "{model}";

/// The program under test.
#[derive(Clone, Debug, Default)]
pub struct Subject {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments.
    pub arguments: Vec<String>,
    /// The settings it gets from the spec. `{folder}` stands for the folder of the check, and
    /// [`MODEL`] for the URL of its fake model.
    pub settings: Vec<(String, String)>,
    /// It opens boxes at the launcher: the folder of the check is given as its command box.
    pub command_box: bool,
    /// The program that runs a shell where the folder of the check is, when that is not here.
    pub folder_shell: Option<PathBuf>,
    /// The provider and the name of the one model that a brain is given. None: `anthropic` and
    /// `suite-model`.
    pub model: Option<(String, String)>,
    /// The key that a brain is given for it, never a real one. None: a made-up one.
    pub model_key: Option<String>,
    /// The tool and the arguments of a call that a tool server answers. None: it has the tools of the fake
    /// one.
    pub call: Option<(String, String)>,
}

impl Subject {
    /// It is told where the fake model is.
    pub fn asks_a_model(&self) -> bool {
        self.settings.iter().any(|(_, value)| value.contains(MODEL))
    }
}

type Run = Box<dyn Fn(Subject) -> Pin<Box<dyn Future<Output = Outcome> + Send>> + Send + Sync>;

/// One rule of a contract, and how it is looked at.
pub struct Check {
    name: String,
    run: Run,
    needs_box: bool,
    needs_model: bool,
    needs_fake_tools: bool,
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
            needs_box: false,
            needs_model: false,
            needs_fake_tools: false,
        }
    }

    /// The rule is one of a program that opens boxes at the launcher.
    #[must_use]
    pub fn for_a_box(mut self) -> Self {
        self.needs_box = true;
        self
    }

    /// The rule is one of a brain that asks a model at the address it is given.
    #[must_use]
    pub fn for_a_model(mut self) -> Self {
        self.needs_model = true;
        self
    }

    /// The rule is looked at with a tool of the fake server.
    #[must_use]
    pub fn for_fake_tools(mut self) -> Self {
        self.needs_fake_tools = true;
        self
    }

    fn fits(&self, subject: &Subject) -> bool {
        (!self.needs_box || subject.command_box)
            && (!self.needs_model || subject.asks_a_model())
            && (!self.needs_fake_tools || subject.call.is_none())
    }
}

/// The checks of a suite, by its name.
pub fn named(name: &str) -> Option<Vec<Check>> {
    match name {
        "brain" => Some(brain::checks()),
        "command" => Some(command::checks()),
        "core" => Some(core::checks().into_iter().chain(rules::checks()).collect()),
        "files" => Some(files::checks()),
        "keyboard" => Some(keyboard::checks()),
        "launcher" => Some(launcher::checks()),
        "launcher-v1beta2" => Some(launcher_v2::checks()),
        "microphone" => Some(microphone::checks()),
        "monitor" => Some(monitor::checks()),
        "pointer" => Some(pointer::checks()),
        "speaker" => Some(speaker::checks()),
        "tools" => Some(tools::checks()),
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
        if !check.fits(subject) {
            println!("skipped {}", check.name);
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
