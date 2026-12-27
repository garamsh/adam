//! The actions of the `command` kind.
//!
//! A command does not run in an `exec`, which the node API ends when nobody reads it. A short
//! `exec` starts a supervisor on the computer, and the supervisor keeps what becomes of the command
//! in a folder of its own, under the state folder.

use std::collections::{HashMap, VecDeque};
use std::time::Duration;

use adam_contract::command::v1alpha1 as kind;
use adam_contract::command::v1alpha1::start_end::How;
use adam_contract::command::v1alpha1::{SignalFailureReason, StartFailureReason};
use bytes::Bytes;

use crate::api::{ApiError, Exec, ExecEvent, ExecStream};
use crate::computer::Computer;
use crate::files::is_key;
use crate::stop::{self, Write};

/// Most bytes kept of one command's output.
pub const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

const MAX_PIECE_BYTES: usize = 64 * 1024;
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
}

/// The output and the end of several commands, as they come, all from one `exec`.
pub struct Follows {
    computer: Computer,
    /// The name and the folder of each followed sending, in the order asked.
    followed: Vec<(String, String)>,
    offsets: Vec<u64>,
    running: Vec<bool>,
    over: Vec<bool>,
    stream: ExecStream,
    said: Vec<u8>,
    /// The piece of output being read: which command's, and how many bytes are still to come.
    piece: Option<(usize, usize)>,
    ready: VecDeque<(usize, Said)>,
}

/// An event, or an end whose head and tail are still to be read.
enum Said {
    Event(Event),
    Status(String),
}

impl std::fmt::Debug for Follows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Follows")
            .field("followed", &self.followed)
            .field("offsets", &self.offsets)
            .finish_non_exhaustive()
    }
}

impl Follows {
    /// The next event and the place of its sending in what was asked for. `None` when every one has
    /// come to its `Ended`, `Never` or `Lost`. After an error, or when a call is dropped before it
    /// ends, follow again from the offsets behind the last output.
    pub async fn next(&mut self) -> Result<Option<(usize, Event)>, Error> {
        loop {
            if let Some((which, said)) = self.ready.pop_front() {
                let event = match said {
                    Said::Event(event) => event,
                    Said::Status(status) => {
                        let folder = &self.followed[which].1;
                        Event::Ended(self.computer.outcome(folder, &status).await?)
                    }
                };
                return Ok(Some((which, event)));
            }
            let event = tokio::time::timeout(SILENCE, self.stream.next())
                .await
                .map_err(|_| ApiError::Unreachable("a follow fell silent".into()))??;
            match event {
                ExecEvent::Stdout(data) => self.read(&data)?,
                ExecEvent::Stderr(_) => {}
                ExecEvent::Exit(_) => {
                    if self.over.iter().all(|over| *over) {
                        return Ok(None);
                    }
                    return Err(ApiError::Unreachable("a follow broke off".into()).into());
                }
            }
        }
    }

    fn read(&mut self, data: &[u8]) -> Result<(), Error> {
        self.said.extend_from_slice(data);
        loop {
            if let Some((which, left)) = self.piece {
                let length = left.min(self.said.len()).min(MAX_PIECE_BYTES);
                if length == 0 {
                    return Ok(());
                }
                let data: Vec<u8> = self.said.drain(..length).collect();
                let offset = self.offsets[which];
                self.offsets[which] += length as u64;
                self.piece = (left > length).then_some((which, left - length));
                let data = data.into();
                let output = Event::Output { offset, data };
                self.ready.push_back((which, Said::Event(output)));
                continue;
            }
            let Some(at) = self.said.iter().position(|b| *b == b'\n') else {
                return Ok(());
            };
            let line: Vec<u8> = self.said.drain(..=at).collect();
            self.line(String::from_utf8_lossy(&line).trim())?;
        }
    }

    fn line(&mut self, line: &str) -> Result<(), Error> {
        let broken = || Error::from(ApiError::Broken(format!("a follow said {line:?}")));
        match line {
            "." => return Ok(()),
            "changed" => return Err(Error::Changed),
            _ => {}
        }
        let (word, rest) = line.split_once(' ').ok_or_else(broken)?;
        let (name, rest) = rest.split_once(' ').unwrap_or((rest, ""));
        let which = self.followed.iter().position(|(known, _)| known == name);
        let which = which.ok_or_else(broken)?;
        match word {
            "running" => self.started(which),
            "out" => {
                let (offset, length) = rest.split_once(' ').ok_or_else(broken)?;
                if offset.parse() != Ok(self.offsets[which]) {
                    return Err(broken());
                }
                self.started(which);
                self.piece = Some((which, length.parse().map_err(|_| broken())?));
            }
            "end" => self.last(which, Said::Status(rest.to_owned())),
            "never" => self.last(which, Said::Event(Event::Never)),
            "gone" => self.last(which, Said::Event(Event::Lost)),
            _ => return Err(broken()),
        }
        Ok(())
    }

    fn started(&mut self, which: usize) {
        if !self.running[which] {
            self.running[which] = true;
            let output_path = format!("{}/out", self.followed[which].1);
            let running = Event::Running(kind::StartRunning { output_path });
            self.ready.push_back((which, Said::Event(running)));
        }
    }

    fn last(&mut self, which: usize, said: Said) {
        self.over[which] = true;
        self.ready.push_back((which, said));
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
        let mut arguments = vec![
            self.state.as_str(),
            self.mark(),
            folder.as_str(),
            concat!(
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
            include_str!("scripts/mark.sh"),
            include_str!("scripts/start.sh")
        );
        let said = stop::at(Write::Start, self.script(script, &arguments)).await?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            "started" => Ok(Started::Started),
            "exists" => Ok(Started::Repeated),
            "noroom" => Ok(Started::NoRoom),
            _ => Err(ApiError::Broken(format!("a start said {said:?}")).into()),
        }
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
        let mut arguments = vec![self.state.clone(), self.mark().to_owned()];
        let mut followed = Vec::with_capacity(sendings.len());
        for (sending, offset) in sendings {
            let folder = self.command(*sending)?;
            let name = format!("{}.{}", sending.key, sending.number);
            arguments.push(format!("{name} {offset}"));
            followed.push((name, folder));
        }
        let script = concat!(
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/follow.sh")
        );
        let stream = self.api.exec(&Exec::script(script, arguments)).await?;
        Ok(Follows {
            computer: self.clone(),
            offsets: sendings.iter().map(|(_, offset)| *offset).collect(),
            running: vec![false; followed.len()],
            over: vec![false; followed.len()],
            followed,
            stream,
            said: Vec::new(),
            piece: None,
            ready: VecDeque::new(),
        })
    }

    /// The answer for a `start` of which the core heard no end. An answer of
    /// [`Open::NotStarted`] stays true.
    pub async fn ask(&self, sending: Sending<'_>) -> Result<Open, Error> {
        let folder = self.command(sending)?;
        let script = concat!(
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/ask.sh")
        );
        let arguments = [self.state.as_str(), self.mark(), folder.as_str()];
        let said = stop::at(Write::Ask, self.script(script, &arguments)).await?;
        match said.trim() {
            "changed" => Err(Error::Changed),
            "not-started" => Ok(Open::NotStarted),
            "running" => Ok(Open::Running),
            "unknown" => Ok(Open::Unknown),
            other => match other.strip_prefix("end ") {
                Some(status) => Ok(Open::Ended(self.outcome(&folder, status).await?)),
                None => Err(ApiError::Broken(format!("a question said {said:?}")).into()),
            },
        }
    }

    /// The end of a command from its status line, the same however often it is read.
    async fn outcome(&self, folder: &str, status: &str) -> Result<Outcome, ApiError> {
        let broken = || ApiError::Broken(format!("a status {status:?}"));
        let words: Vec<&str> = status.split_whitespace().collect();
        let (how, code, bytes, dropped, stop) = match words[..] {
            ["folder"] => return Ok(Outcome::Failed(StartFailureReason::Folder)),
            ["noroom"] => return Ok(Outcome::Failed(StartFailureReason::NoRoom)),
            [how, code, bytes, dropped, stop] => (how, code, bytes, dropped, stop),
            _ => return Err(broken()),
        };
        let code: i32 = code.parse().map_err(|_| broken())?;
        let how = match how {
            "exit" => How::ExitStatus(code),
            "signal" => How::Signal(code),
            _ => return Err(broken()),
        };
        let bytes: u64 = bytes.parse().map_err(|_| broken())?;
        let script = include_str!("scripts/ends.sh");
        let arguments = [
            folder.to_owned(),
            bytes.to_string(),
            MAX_HEAD_BYTES.to_string(),
            MAX_TAIL_BYTES.to_string(),
        ];
        let ends = self.api.run(&Exec::script(script, arguments)).await?;
        if ends.exit.code != 0 {
            return Err(ApiError::Broken("the output cannot be read".into()));
        }
        Ok(Outcome::Ended {
            end: kind::StartEnd {
                how: Some(how),
                output_path: format!("{folder}/out"),
                output_bytes: bytes,
                head: ends.stdout.into(),
                tail: ends.stderr.into(),
                dropped_bytes: dropped.parse().map_err(|_| broken())?,
            },
            stopped: match stop {
                "cancel" => Some(Stop::Cancel),
                "halt" => Some(Stop::Halt),
                _ => None,
            },
        })
    }

    /// Tells one sending to end: `SIGTERM` to its group, and `SIGKILL` 10 s later. One that has
    /// not started never does.
    pub async fn cancel(&self, sending: Sending<'_>, why: Stop) -> Result<Cancelled, Error> {
        self.command(sending)?;
        let name = format!("{}.{}", sending.key, sending.number);
        let said = self.stop(why, &[name]).await?;
        match said.trim() {
            "never" => Ok(Cancelled::Never),
            "signalled" => Ok(Cancelled::Signalled),
            "ended" => Ok(Cancelled::Ended),
            "unseen" => Ok(Cancelled::Unseen),
            _ => Err(ApiError::Broken(format!("a cancel said {said:?}")).into()),
        }
    }

    /// Stops these sendings, all in one `exec`. The caller names them: every command that runs
    /// for its body, and none of another body's on the same computer.
    pub async fn halt(&self, sendings: &[Sending<'_>]) -> Result<(), Error> {
        let mut names = Vec::with_capacity(sendings.len());
        for sending in sendings {
            self.command(*sending)?;
            names.push(format!("{}.{}", sending.key, sending.number));
        }
        if !names.is_empty() {
            self.stop(Stop::Halt, &names).await?;
        }
        Ok(())
    }

    async fn stop(&self, why: Stop, names: &[String]) -> Result<String, Error> {
        let mut arguments = vec![why.word(), self.state.as_str(), self.mark()];
        arguments.extend(names.iter().map(String::as_str));
        let script = concat!(
            include_str!("scripts/mark.sh"),
            include_str!("scripts/alive.sh"),
            include_str!("scripts/stop.sh")
        );
        let said = stop::at(Write::Stop, self.urgent(script, &arguments)).await?;
        if said.trim() == "changed" {
            return Err(Error::Changed);
        }
        Ok(said)
    }

    /// The action `signal`. The inner result is the action's end.
    pub async fn signal(
        &self,
        signal: &kind::Signal,
    ) -> Result<Result<(), SignalFailureReason>, Error> {
        if !is_key(&signal.start_key) {
            return Ok(Err(SignalFailureReason::NotRunning));
        }
        if !SIGNALS.contains(&signal.signal.as_str()) {
            return Ok(Err(SignalFailureReason::UnknownSignal));
        }
        let script = concat!(
            include_str!("scripts/alive.sh"),
            include_str!("scripts/signal.sh")
        );
        let root = self.commands();
        let said = self
            .script(script, &[&root, &signal.start_key, &signal.signal])
            .await?;
        match said.trim() {
            "sent" => Ok(Ok(())),
            "not-running" => Ok(Err(SignalFailureReason::NotRunning)),
            _ => Err(ApiError::Broken(format!("a signal said {said:?}")).into()),
        }
    }

    /// The core let go of the ends under these keys: their outputs and folders are removed in time.
    pub async fn forget_commands(&self, keys: &[&str]) -> Result<(), Error> {
        if !keys.iter().all(|key| is_key(key)) {
            return Err(Error::Invalid("a repeat key is not one"));
        }
        let root = self.commands();
        let mut arguments = vec![root.as_str()];
        arguments.extend(keys);
        let forgotten = self.script(include_str!("scripts/forget.sh"), &arguments);
        stop::at(Write::Forget, forgotten).await?;
        Ok(())
    }
}

/// The environment as `name=value` arguments of `env`.
fn variables(environment: &HashMap<String, String>) -> Result<Vec<String>, Error> {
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
