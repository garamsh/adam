//! The actions of the `command` kind.
//!
//! A command does not run in an `exec`, which the node API ends when nobody reads it. A short
//! `exec` starts a supervisor on the computer, and the supervisor keeps what becomes of the command
//! in a folder of its own, under the state folder.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::sync::watch;

use adam_sdk::key::Key;
use adam_sdk::kinds::messages::command as kind;
use adam_sdk::kinds::messages::command::{SignalFailureReason, StartFailureReason};
use bytes::Bytes;

use crate::api::{ApiError, Exec, ExecEvent, ExecStream};
use crate::computer::Computer;
use crate::files::is_key;
use crate::guest::{self, Said, Status, Words};
use crate::stop::{self, Write};

/// Most bytes kept of one command's output.
pub const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

const MAX_HEAD_BYTES: u64 = 16 * 1024;
const MAX_TAIL_BYTES: u64 = 24 * 1024;
const MAX_SCRIPT_BYTES: usize = 131_071;
const MAX_FOLDER_BYTES: usize = 4096;
const MAX_VARIABLES: usize = 256;
const MAX_VARIABLE_BYTES: usize = 131_070;
const MAX_ENVIRONMENT_BYTES: usize = 512 * 1024;

/// A follow says something every 5 s.
const SILENCE: Duration = Duration::from_secs(30);

const SIGNALS: [&str; 28] = [
    "HUP", "INT", "QUIT", "ILL", "TRAP", "ABRT", "BUS", "FPE", "KILL", "USR1", "SEGV", "USR2",
    "PIPE", "ALRM", "TERM", "CHLD", "CONT", "STOP", "TSTP", "TTIN", "TTOU", "URG", "XCPU", "XFSZ",
    "VTALRM", "PROF", "WINCH", "SYS",
];

/// One sending of a `start`.
#[derive(Clone, Copy, Debug)]
pub struct Sending<'a> {
    /// The action's repeat key.
    pub key: &'a str,
    /// The core's number of this sending, from 1.
    pub number: u32,
}

/// What a connection knows of a sending.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Known {
    /// It asked for the start and knows of no run.
    Unrun,
    /// The command ran, or may have, and its group is not known.
    Ran,
    /// The command's group.
    Group(String),
    /// It did not start the command, and found no folder of it: it may run all the same.
    Doubted,
}

/// Why an action on a command has no answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The arguments break the kind's rules; nothing was done.
    #[error("{0}")]
    Invalid(&'static str),
    /// The memory on this computer is not the one that was registered: it was made anew, or
    /// another computer took its place. Nothing was done.
    #[error("another computer is there now")]
    Changed,
    /// The computer gave no answer. What was asked for may have happened.
    #[error(transparent)]
    Api(#[from] ApiError),
}

/// What a `start` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Started {
    /// A supervisor was started. Whether the command runs, [`Computer::follow`] says.
    Started,
    /// This sending had its folder already: nothing was started.
    Repeated,
    /// The computer has no room for the folder: nothing was started.
    NoRoom,
    /// The memory of the core that sent it was dropped: nothing was started.
    Forgotten,
}

/// What became of the commands of a halt, by name. One in neither list did not run any more.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Halted {
    /// Those that got the signal.
    pub told: Vec<String>,
    /// Those that may still run without having been told.
    pub unreached: Vec<String>,
}

/// Why a command is stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// The action was cancelled.
    Cancel,
    /// The body was halted.
    Halt,
}

impl Stop {
    fn word(self) -> &'static str {
        match self {
            Self::Cancel => "cancel",
            Self::Halt => "halt",
        }
    }
}

/// What a cancel found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cancelled {
    /// The command never starts.
    Never,
    /// It was told to end; its end follows.
    Signalled,
    /// It had ended before.
    Ended,
    /// Nothing of it is left to signal, and nobody wrote down its end.
    Unseen,
}

/// How a `start` came to its end.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The command ran and ended.
    Ended {
        /// The end's detail.
        end: kind::StartEnd,
        /// Set when a cancel or a halt had asked it to stop.
        stopped: Option<Stop>,
    },
    /// The command did not start.
    Failed(StartFailureReason),
}

/// The answer for an open `start`.
#[derive(Clone, Debug, PartialEq)]
pub enum Open {
    /// This sending did not start and never will.
    NotStarted,
    /// The command runs.
    Running,
    /// The command came to its end.
    Ended(Outcome),
    /// Nothing tells what became of it.
    Unknown,
}

/// What a followed command does.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// The supervisor made the start mark.
    Running(kind::StartRunning),
    /// Output, standard output and standard error as one.
    Output {
        /// Of the first byte in the output file.
        offset: u64,
        /// At most 64 KiB.
        data: Bytes,
    },
    /// The end. Nothing follows.
    Ended(Outcome),
    /// This sending never starts. Nothing follows.
    Never,
    /// No supervisor is left and there is no end: [`Computer::ask`] says what to report.
    Lost,
    /// What the computer says of this command cannot be read, so nothing tells what becomes of it.
    /// Nothing follows.
    Unreadable(String),
}

/// The output and the end of several commands, as they come, all from one `exec`.
pub struct Follows {
    computer: Computer,
    stream: ExecStream,
    words: Words,
}

impl std::fmt::Debug for Follows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Follows").finish_non_exhaustive()
    }
}

impl Follows {
    /// The next event and the place of its sending in what was asked for. `None` when every one has
    /// come to its `Ended`, `Never`, `Lost` or `Unreadable`. After an error, or when a call is
    /// dropped before it ends, follow again from the offsets behind the last output.
    pub async fn next(&mut self) -> Result<Option<(usize, Event)>, Error> {
        loop {
            if let Some((which, said)) = self.words.ready.pop_front() {
                let event = match said {
                    Said::Event(event) => event,
                    Said::Status(status) => {
                        let folder = self.words.folder(which);
                        match self.computer.outcome(folder, &status).await {
                            Ok(outcome) => Event::Ended(outcome),
                            // This command's words, not the follow's.
                            Err(error @ ApiError::Broken(_)) => {
                                Event::Unreadable(error.to_string())
                            }
                            Err(error) => return Err(error.into()),
                        }
                    }
                };
                return Ok(Some((which, event)));
            }
            let event = tokio::time::timeout(SILENCE, self.stream.next())
                .await
                .map_err(|_| ApiError::Unreachable("a follow fell silent".into()))??;
            match event {
                ExecEvent::Stdout(data) => self.words.read(&data)?,
                ExecEvent::Stderr(_) => {}
                ExecEvent::Exit(_) => {
                    if self.words.all_over() {
                        return Ok(None);
                    }
                    return Err(ApiError::Unreachable("a follow broke off".into()).into());
                }
            }
        }
    }
}

/// The output and the end of one command.
#[derive(Debug)]
pub struct Follow(Follows);

impl Follow {
    /// The next event, as [`Follows::next`] gives it. Nothing follows the last one.
    pub async fn next(&mut self) -> Result<Event, Error> {
        match self.0.next().await? {
            Some((_, event)) => Ok(event),
            None => Err(ApiError::Broken("a follow after its end".into()).into()),
        }
    }
}

impl Computer {
    /// What the computer says of itself as a `command` device.
    pub fn values(&self) -> kind::Values {
        kind::Values {
            os: "linux".into(),
            shell: self.shell().into(),
            folder: self.folder().into(),
            user: self.user().into(),
            max_output_bytes: MAX_OUTPUT_BYTES,
        }
    }

    fn commands(&self) -> String {
        format!("{}/commands", self.state)
    }

    fn command(&self, sending: Sending<'_>) -> Result<String, Error> {
        if !is_key(sending.key) || sending.number == 0 {
            return Err(Error::Invalid("the sending names no folder"));
        }
        Ok(format!(
            "{}/{}.{}",
            self.commands(),
            sending.key,
            sending.number
        ))
    }

    /// The file that gets the whole output of this sending.
    pub fn output_path(&self, sending: Sending<'_>) -> Result<String, Error> {
        Ok(format!("{}/out", self.command(sending)?))
    }

    /// The action `start`. It answers when the supervisor is started, not when the command ends.
    pub async fn start(&self, sending: Sending<'_>, start: &kind::Start) -> Result<Started, Error> {
        let folder = self.command(sending)?;
        if start.script.is_empty() || start.script.len() > MAX_SCRIPT_BYTES {
            return Err(Error::Invalid("the script is empty or too long"));
        }
        if start.script.contains('\0') {
            return Err(Error::Invalid("the script holds a NUL"));
        }
        let working = self.working_folder(&start.folder)?;
        let variables = variables(&start.environment)?;
        let max = MAX_OUTPUT_BYTES.to_string();
        let core_mark = self.expected().clone();
        let mut arguments = vec![
            self.state.as_str(),
            self.mark(),
            &core_mark,
            folder.as_str(),
            concat!(
                include_str!("scripts/files.sh"),
                include_str!("scripts/alive.sh"),
                include_str!("scripts/supervisor.sh")
            ),
            &working,
            &max,
            self.shell(),
            &start.script,
        ];
        arguments.extend(variables.iter().map(String::as_str));
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/start.sh")
        );
        let name = name(sending);
        // Dropped with the answer, which is when a stop that came before it looks again.
        let (_answering, answered) = watch::channel(());
        {
            // A stop never finds the one without the other.
            let mut starting = self.starting();
            starting.insert(name.clone(), answered);
            self.known().entry(name.clone()).or_insert(Known::Unrun);
        }
        let said = stop::at(Write::Start, self.script(script, &arguments)).await;
        // Where the answer is lost or says nothing, the command may run.
        if let Err(error) = &said
            && !matches!(error, ApiError::Problem { status, .. } if *status < 500)
        {
            self.learn(&name, None);
        }
        let said = said?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            "exists" => {
                self.learn(&name, None);
                Ok(Started::Repeated)
            }
            "noroom" => Ok(Started::NoRoom),
            "forgotten" => {
                self.known().remove(&name);
                Ok(Started::Forgotten)
            }
            other => match other.strip_prefix("started") {
                Some(group) => {
                    self.learn(&name, guest::group(group));
                    Ok(Started::Started)
                }
                None => {
                    Err(ApiError::Broken(format!("a start said {:?}", guest::clip(&said))).into())
                }
            },
        }
    }

    fn starting(&self) -> MutexGuard<'_, HashMap<String, watch::Receiver<()>>> {
        self.starting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn known(&self) -> MutexGuard<'_, HashMap<String, Known>> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes note that a sending ran. The group first learned stays: a command can write its file
    /// after that.
    fn learn(&self, name: &str, group: Option<String>) {
        let mut known = self.known();
        if !matches!(known.get(name), Some(Known::Group(_))) {
            let learned = group.map_or(Known::Ran, Known::Group);
            known.insert(name.to_owned(), learned);
        }
    }

    /// Ends all that runs of the commands and removes all that is kept of them and of the
    /// writes, which is the memory of one core. The core's mark goes first, so that a clean that
    /// is cut short is done again. Gives what is left, where something may still run.
    pub async fn forsake(&self) -> Result<Option<String>, Error> {
        let said = self.erase_kept("").await?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            "erased" => {
                self.known().clear();
                Ok(None)
            }
            said => match said.strip_prefix("left") {
                Some(left) => Ok(Some(guest::clip(left.trim()))),
                None => Err(ApiError::Broken(format!("a clean said {said:?}")).into()),
            },
        }
    }

    /// Runs the script that ends and removes what is kept under `prefix`, with the groups that are
    /// known of.
    async fn erase_kept(&self, prefix: &str) -> Result<String, Error> {
        let groups: Vec<String> = self
            .known()
            .iter()
            .filter_map(|(name, known)| match known {
                Known::Group(group) if name.starts_with(prefix) => Some(format!("{name} {group}")),
                _ => None,
            })
            .collect();
        let mut arguments = vec![self.state.as_str(), self.mark(), prefix];
        arguments.extend(groups.iter().map(String::as_str));
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/erase.sh")
        );
        Ok(stop::at(Write::Erase, self.script(script, &arguments)).await?)
    }

    /// Takes over what `before` knew of the commands: another mark says nothing of the processes.
    pub(crate) fn keep_known(&mut self, before: &Computer) {
        self.known = Arc::clone(&before.known);
        self.starting = Arc::clone(&before.starting);
    }

    fn working_folder(&self, folder: &str) -> Result<String, Error> {
        if folder.len() > MAX_FOLDER_BYTES || folder.contains('\0') {
            return Err(Error::Invalid("the folder is too long or holds a NUL"));
        }
        Ok(match folder {
            "" => self.folder().to_owned(),
            absolute if absolute.starts_with('/') => absolute.to_owned(),
            relative => format!("{}/{relative}", self.folder().trim_end_matches('/')),
        })
    }

    /// Follows a command from `offset` of its output.
    pub async fn follow(&self, sending: Sending<'_>, offset: u64) -> Result<Follow, Error> {
        Ok(Follow(self.follow_all(&[(sending, offset)]).await?))
    }

    /// Follows several commands, each from an offset of its output, in one `exec`.
    pub async fn follow_all(&self, sendings: &[(Sending<'_>, u64)]) -> Result<Follows, Error> {
        let most = MAX_OUTPUT_BYTES.to_string();
        let mut arguments = vec![self.state.clone(), self.mark().to_owned(), most];
        let mut followed = Vec::with_capacity(sendings.len());
        for (sending, offset) in sendings {
            let folder = self.command(*sending)?;
            let name = format!("{}.{}", sending.key, sending.number);
            arguments.push(format!("{name} {offset}"));
            followed.push((name, folder, *offset));
        }
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/follow.sh")
        );
        let stream = self.api.exec(&Exec::script(script, arguments)).await?;
        Ok(Follows {
            computer: self.clone(),
            stream,
            words: Words::new(followed),
        })
    }

    /// The answer for a `start` of which the core heard no end. An answer of
    /// [`Open::NotStarted`] stays true.
    pub async fn ask(&self, sending: Sending<'_>) -> Result<Open, Error> {
        let folder = self.command(sending)?;
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/ask.sh")
        );
        let arguments = [self.state.as_str(), self.mark(), folder.as_str()];
        let said = stop::at(Write::Ask, self.script(script, &arguments)).await?;
        let name = name(sending);
        match said.trim() {
            "changed" => Err(Error::Changed),
            "not-started" => Ok(Open::NotStarted),
            "not-started absent" => {
                self.known().entry(name).or_insert(Known::Doubted);
                Ok(Open::NotStarted)
            }
            "unknown" => Ok(Open::Unknown),
            other => {
                if let Some(group) = other.strip_prefix("running") {
                    self.learn(&name, guest::group(group));
                    Ok(Open::Running)
                } else if let Some(status) = other.strip_prefix("end ") {
                    self.learn(&name, None);
                    Ok(Open::Ended(self.outcome(&folder, status).await?))
                } else {
                    let said = guest::clip(&said);
                    Err(ApiError::Broken(format!("a question said {said:?}")).into())
                }
            }
        }
    }

    /// The end of a command from its status line, the same however often it is read.
    async fn outcome(&self, folder: &str, status: &str) -> Result<Outcome, ApiError> {
        let (how, bytes, dropped, stopped) = match guest::status(status)? {
            Status::Folder => return Ok(Outcome::Failed(StartFailureReason::Folder)),
            Status::NoRoom => return Ok(Outcome::Failed(StartFailureReason::NoRoom)),
            Status::Ran {
                how,
                bytes,
                dropped,
                stopped,
            } => (how, bytes, dropped, stopped),
        };
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/ends.sh")
        );
        let arguments = [
            folder.to_owned(),
            bytes.to_string(),
            MAX_HEAD_BYTES.to_string(),
            MAX_TAIL_BYTES.to_string(),
        ];
        let ends = self.api.run(&Exec::script(script, arguments)).await?;
        let long =
            ends.stdout.len() as u64 > MAX_HEAD_BYTES || ends.stderr.len() as u64 > MAX_TAIL_BYTES;
        if ends.exit.code != 0 || long {
            return Err(ApiError::Broken("the output cannot be read".into()));
        }
        Ok(Outcome::Ended {
            end: kind::StartEnd {
                how: Some(how),
                output_path: format!("{folder}/out"),
                output_bytes: bytes,
                head: ends.stdout,
                tail: ends.stderr,
                dropped_bytes: dropped,
            },
            stopped,
        })
    }

    /// Tells one sending to end: `SIGTERM` to its group, and `SIGKILL` 10 s later. One that has
    /// not started never does.
    pub async fn cancel(&self, sending: Sending<'_>, why: Stop) -> Result<Cancelled, Error> {
        self.command(sending)?;
        let said = self.stop_all(why, vec![Some(name(sending))]).await?;
        if said.lines().any(|line| line == "changed") {
            return Err(Error::Changed);
        }
        match said.split_whitespace().next().unwrap_or_default() {
            "never" => Ok(Cancelled::Never),
            "signalled" => Ok(Cancelled::Signalled),
            "ended" => Ok(Cancelled::Ended),
            "unseen" | "stuck" | "lost" => Ok(Cancelled::Unseen),
            _ => Err(ApiError::Broken(format!("a cancel said {:?}", guest::clip(&said))).into()),
        }
    }

    /// Stops these sendings, all in one `exec`, those that run before those that ended and may have
    /// left processes. The caller names them: every command of its body, and none of another body's
    /// on the same computer.
    pub async fn halt(
        &self,
        running: &[Sending<'_>],
        ended: &[Sending<'_>],
    ) -> Result<Halted, Error> {
        let mut names = Vec::with_capacity(running.len() + ended.len());
        let mut items = Vec::with_capacity(names.capacity() + 1);
        for (place, sending) in running.iter().chain(ended).enumerate() {
            self.command(*sending)?;
            if place == running.len() {
                items.push(None);
            }
            let name = name(*sending);
            items.push(Some(name.clone()));
            names.push(name);
        }
        if names.is_empty() {
            return Ok(Halted::default());
        }
        let said = self.stop_all(Stop::Halt, items).await?;
        let told: HashMap<&str, &str> = said
            .lines()
            .filter_map(|line| line.split_once(' '))
            .map(|(word, name)| (name, word))
            .collect();
        let known = self.known();
        let mut halted = Halted::default();
        for name in names {
            match told.get(name.as_str()) {
                Some(&"signalled") => halted.told.push(name),
                Some(&("never" | "ended" | "unseen"))
                    if known.get(&name) != Some(&Known::Doubted) => {}
                _ => halted.unreached.push(name),
            }
        }
        if halted.unreached.is_empty() && said.lines().any(|line| line == "changed") {
            return Err(Error::Changed);
        }
        Ok(halted)
    }

    /// Stops the sendings of `names`, those after a `None` only when the ones before are done, and
    /// gives what the script said of them. One whose `start` is not answered yet may run in a group
    /// that is not known here: it is not reported before the answer, and is stopped again by the
    /// group that the answer names.
    async fn stop_all(&self, why: Stop, names: Vec<Option<String>>) -> Result<String, Error> {
        let mut unanswered = Vec::new();
        let items = {
            let starting = self.starting();
            let mut items = Vec::with_capacity(names.len());
            for name in &names {
                let Some(name) = name else {
                    items.push("/".to_owned());
                    continue;
                };
                items.push(self.item(name));
                if let Some(answered) = starting.get(name)
                    && answered.has_changed().is_ok()
                {
                    unanswered.push((name.clone(), answered.clone()));
                }
            }
            items
        };
        let said = self.stop(why, items).await?;
        let mut again = Vec::new();
        for (name, mut answered) in unanswered {
            let signalled = format!("signalled {name}");
            if said.lines().any(|line| line == signalled) {
                continue;
            }
            // Fails when the start is done with its answer, which is all that is waited for.
            while answered.changed().await.is_ok() {}
            if matches!(self.known().get(&name), Some(Known::Group(_))) {
                again.push(name);
            }
        }
        if again.is_empty() {
            self.keep_stops().await?;
            return Ok(said);
        }
        let items = again.iter().map(|name| self.item(name)).collect();
        let second = self.stop(why, items).await?;
        self.keep_stops().await?;
        let of_again = |line: &&str| {
            let name = line.split_once(' ').map(|(_, name)| name);
            name.is_some_and(|name| again.iter().any(|other| other == name))
        };
        let lines = said.lines().filter(|line| !of_again(line));
        Ok(lines.chain(second.lines()).collect::<Vec<_>>().join("\n"))
    }

    /// Puts on the disk what a stop wrote, before it is answered. It takes no place of a stop, so
    /// that a disk that is slow holds up no signal.
    async fn keep_stops(&self) -> Result<(), Error> {
        let script = "sync -f \"$1\" 2>/dev/null || sync";
        self.script(script, &[&self.state]).await?;
        Ok(())
    }

    /// How `stop` is told of a sending.
    fn item(&self, name: &str) -> String {
        match self.known().get(name) {
            Some(Known::Unrun) => format!("{name} unrun"),
            Some(Known::Group(group)) => format!("{name} group {group}"),
            Some(Known::Ran | Known::Doubted) | None => format!("{name} any"),
        }
    }

    async fn stop(&self, why: Stop, items: Vec<String>) -> Result<String, Error> {
        let mut arguments = vec![why.word(), self.state.as_str(), self.mark()];
        arguments.extend(items.iter().map(String::as_str));
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/stop.sh")
        );
        Ok(stop::at(Write::Stop, self.urgent(script, &arguments)).await?)
    }

    /// The action `signal`. The inner result is the action's end.
    pub async fn signal(
        &self,
        sending: Sending<'_>,
        signal: &kind::Signal,
    ) -> Result<Result<(), SignalFailureReason>, Error> {
        let own = self.command(sending)?;
        // The name of the `start` that it is for.
        let start = Key::numbered(signal.origin, signal.number).to_string();
        if !is_key(&start) {
            return Ok(Err(SignalFailureReason::NotRunning));
        }
        if !SIGNALS.contains(&signal.signal.as_str()) {
            return Ok(Err(SignalFailureReason::UnknownSignal));
        }
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/signal.sh")
        );
        let arguments = [
            self.state.as_str(),
            self.mark(),
            &start,
            &signal.signal,
            &own,
        ];
        let said = self.script(script, &arguments).await?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            "sent" => Ok(Ok(())),
            "taken" => Err(ApiError::Broken("this signal may have been sent before".into()).into()),
            "not-running" => Ok(Err(SignalFailureReason::NotRunning)),
            _ => Err(ApiError::Broken(format!("a signal said {:?}", guest::clip(&said))).into()),
        }
    }

    /// The core let go of the ends under these keys: their outputs and folders are removed in time.
    pub async fn forget_commands(&self, keys: &[&str]) -> Result<Vec<String>, Error> {
        if !keys.iter().all(|key| is_key(key)) {
            return Err(Error::Invalid("a repeat key is not one"));
        }
        let groups: Vec<String> = self
            .known()
            .iter()
            .filter_map(|(name, known)| match known {
                Known::Group(group) if keys.contains(&key_of(name)) => {
                    Some(format!("{name} {group}"))
                }
                _ => None,
            })
            .collect();
        let mut arguments = vec![self.state.as_str(), self.mark()];
        arguments.extend(keys);
        arguments.push("/");
        arguments.extend(groups.iter().map(String::as_str));
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/forget.sh")
        );
        let forgotten = self.script(script, &arguments);
        let said = stop::at(Write::Forget, forgotten).await?;
        if said.trim() == "changed" {
            return Err(Error::Changed);
        }
        let left = said.lines().filter_map(|line| line.strip_prefix("left "));
        let left: HashSet<&str> = left.filter(|key| is_key(key)).collect();
        self.known().retain(|name, _| {
            let key = key_of(name);
            !keys.contains(&key) || left.contains(key)
        });
        Ok(left.into_iter().map(str::to_owned).collect())
    }

    /// Ends and removes all there is of the actions whose key begins with `prefix`, and keeps a `start` of
    /// one that comes later from running. Returns whether nothing is left.
    pub async fn erase(&self, prefix: &str) -> Result<bool, Error> {
        if !is_key(prefix) {
            return Err(Error::Invalid("a key prefix is not one"));
        }
        let said = self.erase_kept(prefix).await?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            said if said.starts_with("left") => Ok(false),
            "erased" => {
                self.known().retain(|name, _| !name.starts_with(prefix));
                Ok(true)
            }
            _ => Err(ApiError::Broken(format!("an erase said {:?}", guest::clip(&said))).into()),
        }
    }
}

/// The name of a sending's folder.
pub(crate) fn name(sending: Sending<'_>) -> String {
    format!("{}.{}", sending.key, sending.number)
}

fn key_of(name: &str) -> &str {
    name.rsplit_once('.').map_or(name, |(key, _)| key)
}

/// The environment as `name=value` arguments of `env`.
fn variables(environment: &BTreeMap<String, String>) -> Result<Vec<String>, Error> {
    if environment.len() > MAX_VARIABLES {
        return Err(Error::Invalid("the environment has too many names"));
    }
    let mut total = 0;
    environment
        .iter()
        .map(|(name, value)| {
            let bytes = name.len() + value.len();
            total += bytes;
            if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
                return Err(Error::Invalid("a name or a value of the environment"));
            }
            if bytes > MAX_VARIABLE_BYTES || total > MAX_ENVIRONMENT_BYTES {
                return Err(Error::Invalid("the environment is too large"));
            }
            Ok(format!("{name}={value}"))
        })
        .collect()
}
