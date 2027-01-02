//! One command: a sending of `start`, from its box to its end. The launcher supervises what runs
//! and alone says how it ended; this follows what it says and sends what the command prints.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::FileExt as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use adam_sdk::connection::{Reporter, Sending};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::Key;
use adam_sdk::kinds::messages::command::{
    Start, StartEnd, StartFailure, StartFailureReason, StartRunning, start_end::How,
};
use adam_sdk::session::SessionError;
use bytes::Bytes;
use prost::Message as _;
use tokio::sync::{Notify, oneshot};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep};

use crate::boxes::Boxes;

pub(crate) const SHELL: &str = "/bin/sh";
/// The most bytes kept of one command's output.
pub(crate) const MAX_OUTPUT: u64 = 64 << 20;
/// The most bytes of a variable's name with its value, and of all of them.
const MAX_VARIABLE: usize = 131_070;
const MAX_ENVIRONMENT: usize = 512 << 10;
/// How long a command has after `SIGTERM`.
const KILL_AFTER_MS: u32 = 10_000;
const MAX_PIECE: usize = 64 << 10;
const MAX_HEAD: u64 = 16 << 10;
const MAX_TAIL: u64 = 24 << 10;
/// A command that writes is looked at after the short time, one that is silent less and less often.
const SHORT_LOOK: Duration = Duration::from_millis(10);
const LONG_LOOK: Duration = Duration::from_millis(250);

/// The name of the box of one sending.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct Name {
    pub(crate) key: String,
    pub(crate) number: u32,
}

impl Name {
    pub(crate) fn of(sending: &Sending) -> Self {
        Self {
            key: sending.key().to_string(),
            number: sending.number(),
        }
    }

    pub(crate) fn of_box(name: Option<&wire::BoxName>) -> Self {
        let name = name.cloned().unwrap_or_default();
        Self {
            key: name.repeat_key,
            number: name.sending,
        }
    }

    pub(crate) fn wire(&self) -> Option<wire::BoxName> {
        Some(wire::BoxName {
            repeat_key: self.key.clone(),
            sending: self.number,
        })
    }
}

/// Why an action has to stop, or not begin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stopping {
    Cancel,
    Halt,
    /// Who sent it is gone: what has not begun is told as not started.
    Release,
    /// Nobody waits for it any more.
    Silently,
}

impl Stopping {
    /// What the launcher keeps as why a command was stopped.
    fn word(self) -> &'static str {
        match self {
            Self::Halt => "halt",
            _ => "cancel",
        }
    }
}

/// A command whose end the core has not got yet.
#[derive(Debug)]
pub(crate) struct Command {
    pub(crate) key: Key,
    pub(crate) state: Option<wire::BoxState>,
    pub(crate) stop: Option<Stopping>,
    /// The launcher took the signal for it.
    pub(crate) told: bool,
    /// The core knows that it runs.
    pub(crate) told_running: bool,
    /// Where the output is to be sent from, `None` when it goes on where it is.
    pub(crate) from: Option<u64>,
    /// Something of the above changed.
    pub(crate) news: Arc<Notify>,
    pub(crate) task: Option<AbortHandle>,
}

impl Command {
    pub(crate) fn new(key: Key) -> Self {
        Self {
            key,
            state: None,
            stop: None,
            told: false,
            told_running: false,
            from: None,
            news: Arc::default(),
            task: None,
        }
    }

    /// Lets go of it: nothing more is said of it.
    pub(crate) fn drop_task(&self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

/// The order of the states a box goes through.
pub(crate) fn rank(state: Option<&wire::BoxState>) -> u8 {
    use wire::box_state::State;
    match state.and_then(|state| state.state.as_ref()) {
        Some(State::Waiting(_)) => 1,
        Some(State::Running(_)) => 2,
        Some(State::Ended(_) | State::NotStarted(_)) => 3,
        None => 0,
    }
}

pub(crate) type Commands = Arc<Mutex<HashMap<Name, Command>>>;

pub(crate) fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the task of one command works with.
#[derive(Clone)]
pub(crate) struct Runner {
    pub(crate) commands: Commands,
    pub(crate) boxes: Boxes,
    pub(crate) reporter: Reporter,
}

/// What the launcher is asked to open, and until when it may start.
pub(crate) struct Open {
    pub(crate) request: wire::OpenBox,
    pub(crate) before: Instant,
}

/// The request that opens the box of a script, or why there can be none.
pub(crate) fn opening(name: &Name, start: Start, folder: &str) -> Result<wire::OpenBox, String> {
    if start.script.contains('\0') || start.folder.contains('\0') {
        return Err("a script and a folder have no zero byte".to_owned());
    }
    let mut total = 0;
    for (name, value) in &start.environment {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(format!(
                "{name:?} is not a name and a value for an environment"
            ));
        }
        let length = name.len() + value.len();
        if length > MAX_VARIABLE {
            return Err(format!(
                "{name:?} has more than {MAX_VARIABLE} bytes with its value"
            ));
        }
        total += length;
    }
    if total > MAX_ENVIRONMENT {
        return Err(format!(
            "the environment has {total} bytes, and at most {MAX_ENVIRONMENT} are taken"
        ));
    }
    let folder = match start.folder.as_str() {
        "" => folder.to_owned(),
        below if !below.starts_with('/') => format!("{}/{below}", folder.trim_end_matches('/')),
        whole => whole.to_owned(),
    };
    Ok(wire::OpenBox {
        name: name.wire(),
        command: vec![SHELL.to_owned(), "-c".to_owned(), start.script],
        folder,
        environment: start.environment.into_iter().collect(),
        max_output_bytes: MAX_OUTPUT,
        start_within: None,
    })
}

/// The request that stops a command's process group.
pub(crate) fn stop_request(name: &Name, why: Stopping) -> wire::sandbox_to_launcher::Request {
    wire::sandbox_to_launcher::Request::SignalBox(wire::SignalBox {
        name: name.wire(),
        signal: libc::SIGTERM,
        kill_after_ms: KILL_AFTER_MS,
        why: why.word().to_owned(),
    })
}

pub(crate) fn look_request(name: &Name) -> wire::sandbox_to_launcher::Request {
    wire::sandbox_to_launcher::Request::LookAtBox(wire::LookAtBox { name: name.wire() })
}

/// Tells that an action never started, or that it ended when it was said before to go on, as one
/// that was asked about and had not begun: after that it cannot be said that it never started.
pub(crate) async fn not_begun(
    reporter: &Reporter,
    sending: &Sending,
    why: Why,
    text: String,
) -> Result<(), SessionError> {
    match reporter.not_started(sending, why, text.clone()).await {
        Err(SessionError::Misuse(_)) => {
            let end = match why {
                Why::Invalid => End::new(Outcome::Failed, Why::Unspecified, text),
                _ => End::new(
                    Outcome::Stopped,
                    Why::Stopped,
                    "it was let go before it began",
                ),
            };
            reporter.ended(sending, end).await
        }
        told => told,
    }
}

/// The detail of a `start` that runs.
pub(crate) fn running(state: &wire::BoxState) -> Bytes {
    let running = StartRunning {
        output_path: state.output_path.clone(),
    };
    running.encode_to_vec().into()
}

fn failed_start(reason: StartFailureReason, message: impl Into<String>) -> End {
    let mut end = End::new(Outcome::Failed, Why::Kind, message);
    let failure = StartFailure {
        reason: reason.into(),
    };
    end.detail = failure.encode_to_vec().into();
    end
}

/// The first and the last bytes of the output.
fn ends(path: &str, size: u64) -> std::io::Result<(Vec<u8>, Vec<u8>)> {
    let file = File::open(path)?;
    let read = |at: u64, length: u64| -> std::io::Result<Vec<u8>> {
        let mut bytes = vec![0; usize::try_from(length).unwrap_or(0)];
        file.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    };
    let (head, tail) = (size.min(MAX_HEAD), size.min(MAX_TAIL));
    Ok((read(0, head)?, read(size - tail, tail)?))
}

/// How a command ended or why it did not start. `None`: it did not start and may be sent again.
fn end_of(state: &wire::BoxState) -> Option<End> {
    use wire::NotStartedCause as Cause;
    use wire::box_state::State;
    let ended = match &state.state {
        Some(State::NotStarted(not)) => {
            let reason = not.reason.clone();
            return match not.cause() {
                Cause::Asked | Cause::Expired => None,
                Cause::Cancelled => Some(stopped(&state.why, reason)),
                Cause::Folder => Some(failed_start(StartFailureReason::Folder, reason)),
                Cause::NoRoom => Some(failed_start(StartFailureReason::NoRoom, reason)),
                Cause::Unspecified => Some(failed_start(StartFailureReason::Unspecified, reason)),
            };
        }
        Some(State::Ended(ended)) => ended.how,
        _ => None,
    };
    let how = match ended {
        Some(core_wire::process_end::How::ExitStatus(status)) => How::ExitStatus(status),
        Some(core_wire::process_end::How::Signal(signal)) => How::Signal(signal),
        Some(core_wire::process_end::How::Lost(_)) | None => {
            let message = "the command started, and nobody saw how it ended";
            return Some(End::new(Outcome::Unknown, Why::Unspecified, message));
        }
    };
    // An output that cannot be read leaves the end without its first and last bytes.
    let (head, tail) = ends(&state.output_path, state.output_bytes).unwrap_or_default();
    let detail = StartEnd {
        how: Some(how),
        output_path: state.output_path.clone(),
        output_bytes: state.output_bytes,
        head,
        tail,
        dropped_bytes: state.dropped_bytes,
    };
    let mut end = match state.why.as_str() {
        "" => End::done(Bytes::new()),
        why => stopped(why, "the command was stopped".to_owned()),
    };
    end.detail = detail.encode_to_vec().into();
    Some(end)
}

fn stopped(why: &str, message: String) -> End {
    let why = match why {
        "halt" => Why::Halt,
        _ => Why::Stopped,
    };
    End::new(Outcome::Stopped, why, message)
}

impl Runner {
    fn with<T>(&self, name: &Name, f: impl FnOnce(&mut Command) -> T) -> Option<T> {
        locked(&self.commands).get_mut(name).map(f)
    }

    /// Whether the launcher said more of a command than that it waits.
    fn settled(&self, name: &Name) -> bool {
        self.with(name, |command| rank(command.state.as_ref()) > 1)
            .unwrap_or(true)
    }

    /// Opens a command's box and follows it to its end. `before` ends when the command that came
    /// before it was given to the launcher, so that boxes are opened in the order they came.
    pub(crate) async fn start(
        self,
        sending: Sending,
        open: Open,
        before: oneshot::Receiver<()>,
        given: oneshot::Sender<()>,
    ) {
        let name = Name::of(&sending);
        if self.give(&sending, open, before).await {
            drop(given);
            self.watch(&name, &sending).await;
        }
    }

    /// Gives a command to the launcher. `false` when the command needs nothing more.
    async fn give(&self, sending: &Sending, open: Open, mut before: oneshot::Receiver<()>) -> bool {
        let name = Name::of(sending);
        let Some(news) = self.with(&name, |command| command.news.clone()) else {
            return false;
        };
        while !self.settled(&name) {
            tokio::select! {
                _ = &mut before => break,
                () = news.notified() => {}
            }
        }
        let mut open = Some(open);
        while !self.settled(&name) {
            let Some(stop) = self.with(&name, |command| command.stop) else {
                return false;
            };
            // Each takes the name of the box, so that one of them alone decides.
            let request = match (stop, &open) {
                (Some(why @ (Stopping::Cancel | Stopping::Halt)), _) => stop_request(&name, why),
                (None, Some(open)) => {
                    let left = open.before.saturating_duration_since(Instant::now());
                    let mut request = open.request.clone();
                    request.start_within = Some(prost_types::Duration {
                        seconds: left.as_secs().try_into().unwrap_or(i64::MAX),
                        nanos: left.subsec_nanos().try_into().unwrap_or(0),
                    });
                    wire::sandbox_to_launcher::Request::OpenBox(request)
                }
                _ => look_request(&name),
            };
            use wire::launcher_to_sandbox::Message as Answer;
            match self.boxes.ask(request).await {
                // Whether the name was taken is found out by asking again.
                Err(_) => self.boxes.wait().await,
                Ok(Answer::BoxExists(_)) => open = None,
                Ok(Answer::BoxNotOpened(refused)) => {
                    let end = failed_start(StartFailureReason::Unspecified, refused.reason);
                    self.done(&name, sending, Some(end)).await;
                    return false;
                }
                Ok(_) => return true,
            }
        }
        true
    }

    /// Tells the core all that happens to a command until its end.
    pub(crate) async fn watch(&self, name: &Name, sending: &Sending) {
        let Some(news) = self.with(name, |command| command.news.clone()) else {
            return;
        };
        while !self.settled(name) {
            news.notified().await;
        }
        let Some((state, tell)) = self.with(name, |command| {
            let tell = !command.told_running;
            command.told_running = true;
            (command.state.clone().unwrap_or_default(), tell)
        }) else {
            return;
        };
        if matches!(state.state, Some(wire::box_state::State::NotStarted(_))) {
            self.done(name, sending, end_of(&state)).await;
            return;
        }
        // A report that cannot be sent means that the core is lost, which ends the part.
        if tell
            && self
                .reporter
                .running(sending, running(&state))
                .await
                .is_err()
        {
            return;
        }
        self.stream(name, sending, File::open(&state.output_path).ok())
            .await;
    }

    /// Sends the output of a command as it grows, and the end after it.
    async fn stream(&self, name: &Name, sending: &Sending, file: Option<File>) {
        let Some(news) = self.with(name, |command| command.news.clone()) else {
            return;
        };
        let (mut at, mut look) = (0, SHORT_LOOK);
        let mut buffer = vec![0; MAX_PIECE];
        loop {
            let Some((state, from)) =
                self.with(name, |command| (command.state.clone(), command.from.take()))
            else {
                return;
            };
            at = from.unwrap_or(at);
            // The state is from before the read, so what is read after an end is all there is.
            let read = file
                .as_ref()
                .map_or(0, |file| file.read_at(&mut buffer, at).unwrap_or_default());
            if read > 0 {
                let printed = &buffer[..read];
                let bytes = Bytes::copy_from_slice(printed);
                if self.reporter.bytes(sending, at, bytes).await.is_err() {
                    return;
                }
                at += read as u64;
                look = SHORT_LOOK;
                continue;
            }
            if let Some(state) = state.filter(|state| rank(Some(state)) == 3) {
                let end = end_of(&state);
                // The output may have been asked for again meanwhile.
                if self.with(name, |command| command.from.is_none()) == Some(true) {
                    self.done(name, sending, end).await;
                    return;
                }
                continue;
            }
            tokio::select! {
                () = sleep(look) => look = (look * 2).min(LONG_LOOK),
                () = news.notified() => {}
            }
        }
    }

    /// Tells the end. A `None` is of a command that did not start and may be sent again.
    pub(crate) async fn done(&self, name: &Name, sending: &Sending, end: Option<End>) {
        if locked(&self.commands).remove(name).is_none() {
            return;
        }
        // A report that cannot be sent means that the core is lost, which ends the part.
        let _ = match end {
            None => {
                let reporter = &self.reporter;
                not_begun(reporter, sending, Why::Unspecified, String::new()).await
            }
            Some(end) => self.reporter.ended(sending, end).await,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wire::box_state::State;

    fn ended(how: Option<core_wire::process_end::How>) -> wire::BoxState {
        wire::BoxState {
            state: Some(State::Ended(core_wire::ProcessEnd { how })),
            ..wire::BoxState::default()
        }
    }

    fn not_started(cause: wire::NotStartedCause) -> wire::BoxState {
        wire::BoxState {
            state: Some(State::NotStarted(wire::BoxNotStarted {
                cause: cause.into(),
                reason: String::new(),
            })),
            ..wire::BoxState::default()
        }
    }

    #[test]
    fn a_box_that_ran_nothing_for_its_time_may_be_sent_again() {
        assert!(end_of(&not_started(wire::NotStartedCause::Expired)).is_none());
        assert!(end_of(&not_started(wire::NotStartedCause::Asked)).is_none());
    }

    #[test]
    fn an_end_that_nobody_saw_is_not_a_success() {
        let lost = core_wire::process_end::How::Lost(core_wire::Lost {});
        for state in [ended(None), ended(Some(lost))] {
            let end = end_of(&state);
            assert!(matches!(end, Some(end) if end.outcome == Outcome::Unknown));
        }
    }

    #[test]
    fn an_end_holds_the_last_bytes_of_the_output() {
        let file = tempfile::NamedTempFile::new();
        assert!(file.is_ok());
        let Ok(file) = file else { return };
        assert!(std::fs::write(file.path(), b"first\nlast\n").is_ok());
        let mut state = ended(Some(core_wire::process_end::How::ExitStatus(0)));
        state.output_path = file.path().display().to_string();
        state.output_bytes = 11;
        let detail = end_of(&state).map(|end| end.detail);
        let expected = StartEnd {
            how: Some(How::ExitStatus(0)),
            output_path: state.output_path.clone(),
            output_bytes: 11,
            head: b"first\nlast\n".to_vec(),
            tail: b"first\nlast\n".to_vec(),
            dropped_bytes: 0,
        };
        assert_eq!(detail, Some(Bytes::from(expected.encode_to_vec())));
    }

    #[test]
    fn what_has_ended_does_not_run_again() {
        let running = wire::BoxState {
            state: Some(State::Running(wire::BoxRunning::default())),
            ..wire::BoxState::default()
        };
        assert!(rank(Some(&ended(None))) > rank(Some(&running)));
        assert!(rank(Some(&not_started(wire::NotStartedCause::Folder))) > rank(Some(&running)));
    }

    #[test]
    fn an_environment_that_cannot_be_is_refused() {
        let name = Name {
            key: "a-1".to_owned(),
            number: 1,
        };
        let long = "x".repeat(MAX_VARIABLE);
        let many: Vec<(String, String)> = (0..5)
            .map(|n| (n.to_string(), "x".repeat(MAX_VARIABLE - 1)))
            .collect();
        let refused = [
            vec![(String::new(), "v".to_owned())],
            vec![("A=B".to_owned(), "v".to_owned())],
            vec![("A".to_owned(), "v\0".to_owned())],
            vec![("A".to_owned(), long)],
            many,
        ];
        for environment in refused {
            let start = Start {
                script: "true".to_owned(),
                environment: environment.into_iter().collect(),
                ..Start::default()
            };
            assert!(opening(&name, start, "/work").is_err());
        }
        let start = Start {
            script: "tr\0ue".to_owned(),
            ..Start::default()
        };
        assert!(opening(&name, start, "/work").is_err());
    }
}
