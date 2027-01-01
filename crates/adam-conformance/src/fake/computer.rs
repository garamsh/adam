//! A fake computer: a connection with a `command` and a `files` device on a folder of this machine.
//!
//! Its settings: `folder`, needed, where commands start; `state`, where the folders of the commands
//! are, `.adam` in `folder` unless it is said; `devices`, a list of `command` and `files`, both unless
//! it is said; `own`, the thing's own identity; `max_output_bytes`. With an endpoint `boxes` in its
//! spec it is a unit of a launcher: `folder` and the folders of `files` come from there.

use std::collections::BTreeMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::command::v1alpha1::{
    Output, Signal as SignalAction, SignalFailure, SignalFailureReason, Start, StartEnd,
    StartFailure, StartFailureReason, StartRunning, Values as CommandValues, start_end,
};
use adam_contract::core::v1alpha1::{
    DeviceLimits, End, EndReason, Identity, Outcome, UnconfirmedStop, process_end::How,
};
use adam_contract::files::v1alpha1::Values as FilesValues;
use adam_contract::launcher::v1alpha1::{
    BoxName, BoxNotStarted, BoxState, GetUnit, LauncherToSandbox, NotStartedCause,
    SandboxToLauncher, box_state::State, launcher_to_sandbox, sandbox_to_launcher,
};
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, AskOpen, DeviceOffer, NotStarted, OpenAnswer,
    OutputPiece, Reach, RegisterUnit, Running, StartInfo, Unknown, action_report::Report,
    core_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::channel::channel;
use adam_sdk::receive::Action;
use adam_sdk::session::{Clock, Event, Outbox, Session, SessionError};
use prost::Message;
use rustix::process::Signal;
use tokio::net::UnixStream;

use crate::boxes::{Boxes, Order, now_ms, write_whole};
use crate::fake::files::{Files, MAX_CONTENT};
use crate::fake::{FakeError, Faults, text_setting, texts_setting};

const TICK: Duration = Duration::from_millis(15);
const KILL_AFTER_MS: u32 = 10_000;
const PIECE: usize = 64 * 1024;
const HEAD: u64 = 16 * 1024;
const TAIL: u64 = 24 * 1024;

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "erases-nothing",
    "guesses-not-started",
    "hides-what-runs",
    "ignores-cancel",
    "ignores-halt",
    "runs-twice",
];

#[derive(Debug, Default)]
struct Following {
    told_running: bool,
    /// Its end was told, and only output is asked for again.
    told_end: bool,
    offset: u64,
}

#[derive(Debug)]
struct Computer {
    boxes: Boxes,
    files: Files,
    max_output_bytes: u64,
    following: BTreeMap<(String, u32), Following>,
    out: Outbox,
    clock: Clock,
    faults: Faults,
}

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: StartInfo, faults: Faults) -> Result<(), FakeError> {
    let boxes = info.endpoints.iter().find(|e| e.name == "boxes");
    let (folder, folders) = match boxes {
        Some(boxes) => unit_folders(&boxes.path).await?,
        None => {
            let folder =
                text_setting(&info, "folder").ok_or(FakeError::Setting("folder", "is needed"))?;
            let folder = PathBuf::from(folder);
            (folder.clone(), vec![(folder, true)])
        }
    };
    let state = text_setting(&info, "state").map_or_else(|| folder.join(".adam"), PathBuf::from);
    let boxes = Boxes::new(state.join("commands"))?;
    let max_output_bytes = text_setting(&info, "max_output_bytes")
        .and_then(|bytes| bytes.parse().ok())
        .unwrap_or(16 * 1024 * 1024);
    let mut computer = Computer {
        files: Files {
            folder,
            folders,
            outputs: boxes.root().to_owned(),
            faults: faults.clone(),
        },
        boxes,
        max_output_bytes,
        following: BTreeMap::new(),
        out: session.outbox(),
        clock: session.clock(),
        faults,
    };
    let unit = registration(&session, &info, &computer, &state)?;
    session.register(unit).await?;

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event {
                Ok(Event::Halt { epoch }) => {
                    if !computer.faults.has("ignores-halt") {
                        computer.halt()?;
                    }
                    let mut unended = Vec::new();
                    if !computer.faults.has("hides-what-runs") {
                        unended = computer.unended()?;
                    }
                    session.halt_done_except(epoch, unended).await?;
                }
                Ok(Event::Release { epoch, .. }) => {
                    computer.release()?;
                    session.halt_done(epoch).await?;
                }
                Ok(Event::Act(action)) => {
                    computer.clock = session.clock();
                    computer.act(action).await?;
                }
                Ok(Event::Message(message)) => computer.message(message).await?,
                // Neither of its kinds takes pieces.
                Ok(_) => {}
                Err(SessionError::CoreLost) => return Ok(()),
                Err(error) => return Err(error.into()),
            },
            _ = tick.tick() => computer.follow().await?,
        }
    }
}

/// The folder of commands and all folders, from the launcher. The commands still run without it.
async fn unit_folders(boxes: &str) -> Result<(PathBuf, Vec<(PathBuf, bool)>), FakeError> {
    let broken = |problem: String| FakeError::Broken(format!("the launcher: {problem}"));
    let socket = UnixStream::connect(boxes).await?;
    let (mut sender, mut receiver) = channel::<SandboxToLauncher, LauncherToSandbox>(socket);
    let ask = SandboxToLauncher {
        id: 1,
        request: Some(sandbox_to_launcher::Request::GetUnit(GetUnit {})),
    };
    let sent = sender.send(&ask).await;
    sent.map_err(|error| broken(error.to_string()))?;
    let answer = receiver.receive().await;
    let answer = answer.map_err(|error| broken(error.to_string()))?;
    let Some(launcher_to_sandbox::Message::Unit(unit)) = answer.and_then(|a| a.message) else {
        return Err(broken("it did not say what the unit is".to_owned()));
    };
    let folder = PathBuf::from(unit.folder);
    let folders: Vec<_> = unit
        .folders
        .into_iter()
        .map(|folder| (PathBuf::from(folder.target), folder.writable))
        .collect();
    if folders.iter().all(|(known, _)| *known != folder) {
        return Err(broken(
            "the folder of commands is none of its folders".to_owned(),
        ));
    }
    Ok((folder, folders))
}

fn registration(
    session: &Session,
    info: &StartInfo,
    computer: &Computer,
    state: &Path,
) -> Result<RegisterUnit, FakeError> {
    let folder = computer.files.folder.to_string_lossy().into_owned();
    let command = CommandValues {
        os: "linux".to_owned(),
        shell: "/bin/sh".to_owned(),
        folder: folder.clone(),
        user: std::env::var("USER").unwrap_or_default(),
        max_output_bytes: computer.max_output_bytes,
    };
    let files = FilesValues {
        folder,
        max_content_bytes: MAX_CONTENT,
    };
    let mut names = texts_setting(info, "devices");
    if names.is_empty() {
        names = vec!["command".to_owned(), "files".to_owned()];
    }
    let devices = names
        .iter()
        .map(|name| DeviceOffer {
            name: format!("{}.{name}", info.plugin),
            kind: session.kind(&format!("adam.garam.sh/{name}/v1alpha1")),
            values: match name.as_str() {
                "command" => command.encode_to_vec().into(),
                _ => files.encode_to_vec().into(),
            },
            limits: Some(DeviceLimits::default()),
            ..DeviceOffer::default()
        })
        .collect();
    Ok(RegisterUnit {
        unit: info.plugin.clone(),
        identity: Some(Identity {
            own: text_setting(info, "own").unwrap_or_default(),
            mark: mark(state)?.into(),
        }),
        devices,
        reach: Reach::InBox.into(),
    })
}

/// The random part of the identity, made once and kept beside the folders of the commands.
fn mark(state: &Path) -> io::Result<Vec<u8>> {
    let path = state.join("identity");
    if let Ok(mark) = std::fs::read(&path) {
        return Ok(mark);
    }
    let mark = crate::boxes::random_text(32).into_bytes();
    write_whole(&path, &mark)?;
    Ok(mark)
}

fn name(repeat_key: &str, sending: u32) -> BoxName {
    BoxName {
        repeat_key: repeat_key.to_owned(),
        sending,
    }
}

fn end(outcome: Outcome, reason: EndReason, message: &str, detail: Vec<u8>) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        message: message.to_owned(),
        detail: detail.into(),
        ..End::default()
    }
}

impl Computer {
    async fn report(&self, key: &str, sending: u32, report: Report) -> Result<(), SessionError> {
        self.out
            .send(plugin_to_core::Message::ActionReport(ActionReport {
                repeat_key: key.to_owned(),
                sending,
                report: Some(report),
            }))
            .await
    }

    async fn act(&mut self, action: Action) -> Result<(), FakeError> {
        let (key, sending) = (action.repeat_key.as_str(), action.sending);
        let ended = match action.r#type.as_str() {
            "start" => match self.start(&action)? {
                None => return Ok(()),
                Some(end) => end,
            },
            "signal" => self.signal(&action.arguments)?,
            other => self.files.act(other, &action.arguments),
        };
        Ok(self.report(key, sending, Report::Ended(ended)).await?)
    }

    fn start(&mut self, action: &Action) -> Result<Option<End>, FakeError> {
        let Ok(start) = Start::decode(action.arguments.clone()) else {
            return Ok(Some(end(
                Outcome::Failed,
                EndReason::Invalid,
                "the arguments cannot be read",
                Vec::new(),
            )));
        };
        let sizes = start.environment.iter().map(|(n, v)| n.len() + v.len());
        if sizes.clone().any(|size| size > 131_070) || sizes.sum::<usize>() > 512 * 1024 {
            return Ok(Some(end(
                Outcome::Failed,
                EndReason::Invalid,
                "the environment is too large",
                Vec::new(),
            )));
        }
        let mut environment: std::collections::HashMap<_, _> = std::env::vars().collect();
        environment.extend(start.environment);
        // The supervisor counts by the wall clock, which need not be the body's, so the time that is
        // left goes over.
        let left_ms = u64::try_from((action.expires_ns - self.clock.now_ns()) / 1_000_000);
        let order = Order {
            command: vec!["/bin/sh".to_owned(), "-c".to_owned(), start.script],
            folder: self
                .files
                .folder
                .join(start.folder)
                .to_string_lossy()
                .into_owned(),
            environment,
            max_output_bytes: self.max_output_bytes,
            start_before_ms: now_ms().saturating_add(left_ms.unwrap_or(0)),
        };
        let name = name(&action.repeat_key, action.sending);
        if self.faults.has("runs-twice") {
            self.boxes.erase(&name)?;
        }
        self.boxes.open(&name, &order)?;
        self.following
            .insert((name.repeat_key, name.sending), Following::default());
        Ok(None)
    }

    fn signal(&mut self, arguments: &[u8]) -> Result<End, FakeError> {
        let failed = |reason: SignalFailureReason, message: &str| {
            let reason = reason.into();
            let detail = SignalFailure { reason }.encode_to_vec();
            end(Outcome::Failed, EndReason::Kind, message, detail)
        };
        let Ok(action) = SignalAction::decode(arguments) else {
            return Ok(failed(SignalFailureReason::Unspecified, "unreadable"));
        };
        let Some(signal) = signal_number(&action.signal) else {
            return Ok(failed(SignalFailureReason::UnknownSignal, "no such signal"));
        };
        let running = self.boxes.list()?.into_iter().rev().find_map(|state| {
            let name = state.name?;
            (name.repeat_key == action.start_key && matches!(state.state, Some(State::Running(_))))
                .then_some(name)
        });
        let Some(name) = running else {
            return Ok(failed(
                SignalFailureReason::NotRunning,
                "no command runs under that key",
            ));
        };
        self.boxes.signal(&name, signal, 0, "")?;
        Ok(end(Outcome::Done, EndReason::Unspecified, "", Vec::new()))
    }

    fn stop(&mut self, key: &str, sending: u32, why: &str) -> Result<(), FakeError> {
        let name = name(key, sending);
        if self.boxes.peek(&name)?.is_some() {
            self.boxes
                .signal(&name, Signal::TERM.as_raw(), KILL_AFTER_MS, why)?;
            self.following
                .entry((name.repeat_key, sending))
                .or_default();
        }
        Ok(())
    }

    fn halt(&mut self) -> Result<(), FakeError> {
        for state in self.boxes.list()? {
            if matches!(state.state, Some(State::Running(_) | State::Waiting(_)))
                && let Some(name) = state.name
            {
                self.stop(&name.repeat_key, name.sending, "halt")?;
            }
        }
        Ok(())
    }

    /// The commands that run on after a halt.
    fn unended(&self) -> Result<Vec<UnconfirmedStop>, FakeError> {
        let mut unended = Vec::new();
        for (key, sending) in self.following.keys() {
            let state = self.boxes.peek(&name(key, *sending))?;
            if state.is_some_and(|state| matches!(state.state, Some(State::Running(_)))) {
                unended.push(UnconfirmedStop {
                    repeat_key: key.clone(),
                    reason: "it was told to stop and has not ended".to_owned(),
                });
            }
        }
        Ok(unended)
    }

    fn release(&mut self) -> Result<(), FakeError> {
        for (key, sending) in self.following.keys() {
            self.boxes
                .settle(&name(key, *sending), NotStartedCause::Asked)?;
        }
        Ok(())
    }

    async fn message(&mut self, message: core_to_plugin::Message) -> Result<(), FakeError> {
        use core_to_plugin::Message as M;
        match message {
            M::AskOpen(ask) => self.answer(ask).await?,
            M::CancelSending(cancel) => {
                let why = if cancel.halt { "halt" } else { "cancel" };
                if !self.faults.has("ignores-cancel") {
                    self.stop(&cancel.repeat_key, cancel.sending, why)?;
                }
            }
            M::FollowOutput(follow) => {
                if let Some(state) = self.boxes.peek(&name(&follow.repeat_key, follow.sending))? {
                    // What ended and is not followed any more has been told.
                    let is_over = !matches!(
                        state.state,
                        None | Some(State::Running(_) | State::Waiting(_))
                    );
                    let following = self
                        .following
                        .entry((follow.repeat_key, follow.sending))
                        .or_insert(Following {
                            told_end: is_over,
                            ..Following::default()
                        });
                    following.offset = follow.from_offset;
                    following.told_running = true;
                }
            }
            M::ForgetActions(forget) => {
                for key in &forget.repeat_keys {
                    self.boxes.forget(key)?;
                }
                self.out
                    .send(plugin_to_core::Message::ActionsForgotten(
                        ActionsForgotten {
                            unit: forget.unit,
                            repeat_keys: forget.repeat_keys,
                        },
                    ))
                    .await?;
            }
            M::EraseActions(erase) => {
                if !self.faults.has("erases-nothing") {
                    self.following
                        .retain(|(key, _), _| !key.starts_with(&erase.key_prefix));
                    self.boxes.erase_all(&erase.key_prefix, true)?;
                }
                let erased = ActionsErased {
                    unit: erase.unit,
                    key_prefix: erase.key_prefix,
                };
                self.out
                    .send(plugin_to_core::Message::ActionsErased(erased))
                    .await?;
            }
            _ => {}
        }
        Ok(())
    }

    async fn answer(&mut self, ask: AskOpen) -> Result<(), FakeError> {
        for open in ask.sendings {
            let answer = if open.r#type != "start" {
                Answer::Unknown(Unknown {})
            } else if self.faults.has("guesses-not-started") {
                Answer::NotStarted(NotStarted {})
            } else {
                let name = name(&open.repeat_key, open.sending);
                let state = self.boxes.settle(&name, NotStartedCause::Asked)?;
                match self.ended(&name, &state)? {
                    Some(Report::Ended(end)) if end.outcome() == Outcome::Uncertain => {
                        Answer::Unknown(Unknown {})
                    }
                    Some(Report::Ended(end)) => Answer::Ended(end),
                    Some(_) => Answer::NotStarted(NotStarted {}),
                    None => {
                        self.following.insert(
                            (open.repeat_key.clone(), open.sending),
                            Following {
                                told_running: true,
                                told_end: false,
                                offset: open.output_from,
                            },
                        );
                        Answer::Running(running(&state))
                    }
                }
            };
            self.out
                .send(plugin_to_core::Message::OpenAnswer(OpenAnswer {
                    repeat_key: open.repeat_key,
                    sending: open.sending,
                    answer: Some(answer),
                }))
                .await?;
        }
        Ok(())
    }

    /// What the connection says of a command that does not run, or `None` while it may.
    fn ended(&self, name: &BoxName, state: &BoxState) -> io::Result<Option<Report>> {
        let stopped = |detail: Vec<u8>| {
            let reason = match state.why.as_str() {
                "halt" => EndReason::Halt,
                _ => EndReason::Cancel,
            };
            end(Outcome::Cancelled, reason, "it was stopped", detail)
        };
        Ok(match &state.state {
            None | Some(State::Running(_) | State::Waiting(_)) => None,
            Some(State::NotStarted(not)) => Some(not_started(not, stopped(Vec::new()))),
            Some(State::Ended(ended)) => {
                let how = match ended.how {
                    Some(How::ExitStatus(status)) => start_end::How::ExitStatus(status),
                    Some(How::Signal(signal)) => start_end::How::Signal(signal),
                    Some(How::Lost(_)) | None => {
                        return Ok(Some(Report::Ended(end(
                            Outcome::Uncertain,
                            EndReason::Unknown,
                            "nobody saw the end",
                            Vec::new(),
                        ))));
                    }
                };
                let path = self.boxes.output_path(name);
                let detail = StartEnd {
                    how: Some(how),
                    output_path: state.output_path.clone(),
                    output_bytes: state.output_bytes,
                    head: read_part(&path, 0, HEAD)?.into(),
                    tail: read_part(&path, state.output_bytes.saturating_sub(TAIL), TAIL)?.into(),
                    dropped_bytes: state.dropped_bytes,
                }
                .encode_to_vec();
                Some(Report::Ended(if state.why.is_empty() {
                    end(Outcome::Done, EndReason::Unspecified, "", detail)
                } else {
                    stopped(detail)
                }))
            }
        })
    }

    async fn follow(&mut self) -> Result<(), FakeError> {
        let names: Vec<_> = self.following.keys().cloned().collect();
        for (key, sending) in names {
            let name = name(&key, sending);
            let Some(state) = self.boxes.peek(&name)? else {
                continue;
            };
            let Some(mut following) = self.following.remove(&(key.clone(), sending)) else {
                continue;
            };
            let has_run = matches!(state.state, Some(State::Running(_) | State::Ended(_)));
            if has_run && !following.told_running {
                following.told_running = true;
                self.report(&key, sending, Report::Running(running(&state)))
                    .await?;
            }
            // Pieces until the file has no more, or a few, so that one command does not hold up all.
            // What never ran has no such file.
            for _ in 0..if has_run { 16 } else { 0 } {
                let bytes = read_part(
                    &self.boxes.output_path(&name),
                    following.offset,
                    u64::try_from(PIECE).unwrap_or(0),
                )?;
                if bytes.is_empty() {
                    break;
                }
                let offset = following.offset;
                following.offset += u64::try_from(bytes.len()).unwrap_or(0);
                let data = Output { data: bytes.into() }.encode_to_vec().into();
                let piece = OutputPiece {
                    stream: "output".to_owned(),
                    offset,
                    data,
                    next_offset: following.offset,
                };
                self.report(&key, sending, Report::Output(piece)).await?;
            }
            let more = matches!(state.state, Some(State::Ended(_)))
                && following.offset < state.output_bytes;
            match self.ended(&name, &state)? {
                Some(_) if !more && following.told_end => {}
                Some(report) if !more => self.report(&key, sending, report).await?,
                _ => {
                    self.following.insert((key, sending), following);
                }
            }
        }
        Ok(())
    }
}

fn running(state: &BoxState) -> Running {
    let detail = StartRunning {
        output_path: state.output_path.clone(),
    };
    Running {
        detail: detail.encode_to_vec().into(),
    }
}

fn not_started(not: &BoxNotStarted, stopped: End) -> Report {
    let failed = |reason: StartFailureReason| {
        let reason = reason.into();
        let detail = StartFailure { reason }.encode_to_vec();
        end(Outcome::Failed, EndReason::Kind, &not.reason, detail)
    };
    Report::Ended(match not.cause() {
        NotStartedCause::Asked => return Report::NotStarted(NotStarted {}),
        NotStartedCause::Cancelled => stopped,
        NotStartedCause::Expired => end(
            Outcome::Expired,
            EndReason::Unspecified,
            "the time to start is over",
            Vec::new(),
        ),
        NotStartedCause::Folder => failed(StartFailureReason::Folder),
        NotStartedCause::NoRoom => failed(StartFailureReason::NoRoom),
        NotStartedCause::Unspecified => failed(StartFailureReason::Unspecified),
    })
}

fn read_part(path: &Path, offset: u64, most: u64) -> io::Result<Vec<u8>> {
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn signal_number(name: &str) -> Option<i32> {
    let signal = match name {
        "HUP" => Signal::HUP,
        "INT" => Signal::INT,
        "QUIT" => Signal::QUIT,
        "KILL" => Signal::KILL,
        "USR1" => Signal::USR1,
        "USR2" => Signal::USR2,
        "TERM" => Signal::TERM,
        "STOP" => Signal::STOP,
        "CONT" => Signal::CONT,
        "WINCH" => Signal::WINCH,
        _ => return None,
    };
    Some(signal.as_raw())
}
