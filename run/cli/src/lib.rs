//! The command line of Adam. It is the host of a body on a PC: it calls the Body contract.

mod arguments;
mod client;
mod ending;
mod events;
mod folder;
mod render;
mod run;
mod specfile;
mod yaml;

use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use prost_reflect::{DescriptorPool, MessageDescriptor};

use arguments::{Arguments, Flag};
use client::Client;
use folder::Folder;

const USAGE: &str = "adam runs one body on this machine and talks to it.

  adam run <spec.yaml> [--key <name>=<file>]...   run a body until it is stopped
  adam say <body> <text>...                       say something to its brain
  adam events <body> [--after <n>] [--json]       follow what happens, from where it was left
  adam status <body>                              what the body is doing
  adam halt <body> [--reason <text>]              stop all it does
  adam resume <body> <halt number>                end the halt you were shown
  adam forget <body>                              delete the conversation with its brain, for good
  adam stop <body>                                end its processes; run starts it again
  adam version                                    which release this is

run takes each key and secret the spec names from a file. --core, --launcher and --bwrap
name other programs than those that came with adam; --bwrap is the bubblewrap that makes
its boxes. forget leaves the files that the brain made, and say and forget take
--brain <name> where a body has several.
";

/// A message of the contract by its full name, for what reads and writes protobuf's JSON form.
fn descriptor(name: &str) -> Result<MessageDescriptor, Failure> {
    DescriptorPool::decode(adam_contract::DESCRIPTORS)
        .map_err(|why| Failure::new(why.to_string()))?
        .get_message_by_name(name)
        .ok_or_else(|| Failure::new(format!("no description of {name}")))
}

/// How long the command line waits.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// How long a call is sent again to a core that does not answer.
    pub call_wait: Duration,
    /// How long a program has to end once it is asked to.
    pub stop_wait: Duration,
    /// Between two status requests to a running core.
    pub probe: Duration,
    /// Without an answer after which the core is ended.
    pub hang: Duration,
    /// Between two requests to a core that has not answered yet.
    pub start_probe: Duration,
    /// The shortest and the longest wait before a program that ended is started again.
    pub min_delay: Duration,
    pub max_delay: Duration,
    /// How long a program has to run for the wait to begin at the shortest again.
    pub steady: Duration,
    /// Between two looks at the size of the logs.
    pub log_check: Duration,
    /// The bytes a log may have before it is moved aside.
    pub log_limit: u64,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            call_wait: Duration::from_secs(30),
            stop_wait: Duration::from_secs(30),
            probe: Duration::from_secs(5),
            hang: Duration::from_secs(15),
            start_probe: Duration::from_millis(100),
            min_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(5),
            steady: Duration::from_secs(30),
            log_check: Duration::from_secs(5),
            log_limit: 16 << 20,
        }
    }
}

/// The command line with what it takes from the machine.
pub struct App {
    /// What a command prints.
    pub out: Box<dyn Write>,
    /// What is said beside it.
    pub err: Box<dyn Write>,
    /// The person's home folder.
    pub home: PathBuf,
    /// `XDG_STATE_HOME`. Empty or relative: `~/.local/state`.
    pub state_home: PathBuf,
    /// The path of this program. The programs that came with it are in `../libexec/adam/` beside
    /// its folder.
    pub executable: PathBuf,
    /// The path of the system's bubblewrap.
    pub bubblewrap: PathBuf,
    /// The release, as its tag names it.
    pub version: &'static str,
    /// How long it waits.
    pub timing: Timing,
}

/// Why a command did not do what it was asked, as a sentence for a terminal.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Failure(String);

impl Failure {
    /// The sentence may hold words of the core, a model or a plugin.
    fn new(why: impl AsRef<str>) -> Self {
        Self(render::printable(why.as_ref()))
    }

    fn usage() -> Self {
        Self::new("wrong arguments; `adam help` shows the commands")
    }
}

impl From<std::io::Error> for Failure {
    fn from(why: std::io::Error) -> Self {
        Self::new(why.to_string())
    }
}

impl App {
    /// Runs one command.
    ///
    /// # Errors
    ///
    /// When it did not do what it was asked.
    pub async fn run(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let Some((command, arguments)) = arguments.split_first() else {
            write!(self.err, "{USAGE}")?;
            return Err(Failure::usage());
        };
        match command.as_str() {
            "help" | "-h" | "--help" => Ok(write!(self.out, "{USAGE}")?),
            "version" | "--version" if arguments.is_empty() => {
                Ok(writeln!(self.out, "adam {}", self.version)?)
            }
            "version" | "--version" => Err(Failure::usage()),
            "say" => self.say(arguments).await,
            "events" => self.events(arguments).await,
            "status" => self.status(arguments).await,
            "halt" => self.halt(arguments).await,
            "resume" => self.resume(arguments).await,
            "forget" => self.forget(arguments).await,
            "stop" => self.stop(arguments).await,
            "run" => self.run_body(arguments).await,
            other => Err(Failure::new(format!(
                "no command {other:?}: wrong arguments; `adam help` shows the commands"
            ))),
        }
    }

    /// Tells the person something beside the output of a command.
    fn report(&mut self, what: &str) {
        // A terminal that cannot be written changes nothing of the body.
        let _ = writeln!(self.err, "adam: {}", render::printable(what));
    }

    fn parse(
        &mut self,
        command: &str,
        flags: &[Flag<'_>],
        arguments: &[String],
    ) -> Result<Arguments, Failure> {
        arguments::parse(command, flags, arguments, &mut self.err)
    }

    fn folder(&self, name: &str) -> Result<Folder, Failure> {
        Folder::of(&self.home, &self.state_home, name)
    }

    /// A client of a body that runs, or whose core outlived its `adam run`.
    fn core(&self, name: &str) -> Result<Client, Failure> {
        let folder = self.folder(name)?;
        if !folder.running()? && !folder::answers(&folder.body_socket()) {
            return Err(client::not_running(&folder));
        }
        Client::new(&folder, self.timing.call_wait)
    }

    async fn say(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("say", &[arguments::BRAIN], arguments)?;
        let [body, text @ ..] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        if text.is_empty() {
            return Err(Failure::usage());
        }
        let mut core = self.core(body)?;
        let input = core.say(given.value("brain"), &text.join(" ")).await?;
        Ok(writeln!(self.out, "taken as input {input}")?)
    }

    async fn forget(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("forget", &[arguments::BRAIN], arguments)?;
        let [body] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        let mut core = self.core(body)?;
        let left = core.forget(given.value("brain")).await?;
        writeln!(self.out, "{body} has forgotten the conversation")?;
        for unit in left {
            writeln!(
                self.out,
                "{} still keeps what its commands printed, and deletes it once it answers",
                render::printable(&unit)
            )?;
        }
        Ok(())
    }

    async fn status(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("status", &[], arguments)?;
        let [body] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        let status = self.core(body)?.status().await?;
        Ok(write!(self.out, "{}", render::status(body, &status))?)
    }

    async fn halt(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("halt", &[arguments::REASON], arguments)?;
        let [body] = given.rest.as_slice() else {
            return Err(Failure::usage());
        };
        let number = self.core(body)?.halt(given.value("reason")).await?;
        Ok(writeln!(
            self.out,
            "{body} is halted by halt {number}; `adam resume {body} {number}` ends it"
        )?)
    }

    async fn resume(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let given = self.parse("resume", &[], arguments)?;
        let [body, halt] = given.rest.as_slice() else {
            return Err(Failure::new(
                "name the halt, as `adam status` shows it: wrong arguments; `adam help` shows the commands",
            ));
        };
        let number = halt.parse::<u64>().ok().filter(|number| *number != 0);
        let Some(number) = number else {
            return Err(Failure::new(format!(
                "{halt:?} is not the number of a halt"
            )));
        };
        // The one the person named, and never a newer one.
        let line = self.core(body)?.resume(body, number).await?;
        Ok(writeln!(self.out, "{line}")?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // docs/architecture/plugins.md, "Logs".
    #[test]
    fn a_log_has_16_mib_and_is_looked_at_every_5_seconds() {
        let timing = Timing::default();

        assert_eq!(timing.log_limit, 16 * 1024 * 1024);
        assert_eq!(timing.log_check, Duration::from_secs(5));
    }
}
