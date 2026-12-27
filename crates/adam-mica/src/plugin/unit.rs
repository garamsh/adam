//! One computer as a unit of the body, and the work on it.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::command::v1alpha1::{
    self as command_kind, Output, SignalFailure, StartFailureReason, StartRunning,
};
use adam_contract::core::v1alpha1::{DeviceLimits, End, EndReason, Identity, KindVersion, Outcome};
use adam_contract::files::v1alpha1 as files_kind;
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsForgotten, AskOpen, DeviceOffer, NotStarted, OpenAnswer, OpenSending,
    OutputPiece, Reach, RegisterUnit, Running, UnitReach, Unknown, action_report::Report,
    core_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::receive::Action;
use adam_sdk::session::{Event, Outbox, Session, SessionError};
use prost::Message;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

use super::{PluginError, report};
use crate::api::ApiError;
use crate::command::{self, Open, Sending, Started, Stop};
use crate::computer::{Computer, ConnectError, Settings};
use crate::files;

const COMMAND: &str = "adam.garam.sh/command/v1alpha1";
const FILES: &str = "adam.garam.sh/files/v1alpha1";
const FIRST_WAIT: Duration = Duration::from_millis(200);
const LONGEST_WAIT: Duration = Duration::from_secs(5);

/// The sending of one action.
type Key = (String, u32);

/// What tasks tell the session loop, which alone holds the session.
enum Internal {
    /// The computer can be used.
    Connected(Result<Box<Computer>, ConnectError>),
    /// All that a halt or a release asks for is done.
    HaltDone(u64),
    /// The computer answers again.
    Back,
}

/// What every task works with.
struct Shared {
    computer: Computer,
    unit: String,
    out: Outbox,
    internal: mpsc::UnboundedSender<Internal>,
    /// Set while the computer does not answer.
    away: AtomicBool,
    /// The sendings a cancel or a halt told to stop.
    stops: Mutex<HashMap<Key, Stop>>,
}

/// Registers the computer and serves it until the session ends.
pub(super) async fn serve(
    mut session: Session,
    unit: &str,
    settings: Settings,
) -> Result<(), PluginError> {
    let (internal, mut told) = mpsc::unbounded_channel();
    let own = format!("{}/{}", settings.endpoint.namespace, settings.endpoint.name);
    connect(settings, internal.clone());
    let mut served: Option<Served> = None;
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => match &served {
                    Some(served) => served.halt(epoch),
                    None => session.halt_done(epoch).await?,
                },
                Event::Release { epoch, .. } => match &served {
                    Some(served) => served.release(epoch),
                    None => session.halt_done(epoch).await?,
                },
                Event::Act(action) => {
                    if let Some(served) = &mut served {
                        served.act(action);
                    }
                }
                Event::Message(message) => {
                    if let Some(served) = &mut served {
                        served.message(&mut session, message).await?;
                    }
                }
            },
            Some(told) = told.recv() => match told {
                Internal::Connected(computer) => {
                    let shared = Arc::new(Shared {
                        computer: *computer?,
                        unit: unit.to_owned(),
                        out: session.outbox(),
                        internal: internal.clone(),
                        away: AtomicBool::new(false),
                        stops: Mutex::default(),
                    });
                    let registration = registration(&session, &shared, own.clone());
                    session.register(registration.clone()).await?;
                    served = Some(Served {
                        shared,
                        registration,
                        taken_out: false,
                        tasks: BTreeMap::new(),
                    });
                }
                Internal::HaltDone(epoch) => session.halt_done(epoch).await?,
                Internal::Back => {
                    if let Some(served) = &mut served {
                        served.back(&mut session).await?;
                    }
                }
            },
        }
    }
}

/// Tries until the computer answers: the core asks about open actions only of a unit that is there.
fn connect(settings: Settings, internal: mpsc::UnboundedSender<Internal>) {
    tokio::spawn(async move {
        let mut wait = FIRST_WAIT;
        let connected = loop {
            match Computer::connect(&settings).await {
                Err(ConnectError::Api(error)) if transient(&error) => {
                    eprintln!("adam-mica: the computer does not answer yet: {error}");
                    pause(&mut wait).await;
                }
                connected => break connected,
            }
        };
        // The loop is gone only when the plugin ends.
        drop(internal.send(Internal::Connected(connected.map(Box::new))));
    });
}

fn registration(session: &Session, shared: &Shared, own: String) -> RegisterUnit {
    let computer = &shared.computer;
    let device = |name: &str, kind: Option<KindVersion>, values: Vec<u8>| DeviceOffer {
        name: format!("{}.{name}", shared.unit),
        kind,
        values: values.into(),
        limits: Some(DeviceLimits::default()),
        ..DeviceOffer::default()
    };
    let files = files_kind::Values {
        folder: computer.folder().to_owned(),
        max_content_bytes: files::MAX_CONTENT_BYTES,
    };
    RegisterUnit {
        unit: shared.unit.clone(),
        identity: Some(Identity {
            own,
            mark: computer.mark().as_bytes().to_vec().into(),
        }),
        devices: vec![
            device(
                "command",
                session.kind(COMMAND),
                computer.values().encode_to_vec(),
            ),
            device("files", session.kind(FILES), files.encode_to_vec()),
        ],
        reach: Reach::Elsewhere.into(),
    }
}

/// Whether the same call may get an answer later. A computer that sleeps answers 409.
fn transient(error: &ApiError) -> bool {
    match error {
        ApiError::Unreachable(_) => true,
        ApiError::Problem { status, .. } => {
            matches!(status, 401 | 403 | 409 | 429) || *status >= 500
        }
        ApiError::Broken(_) => false,
    }
}

async fn pause(wait: &mut Duration) {
    tokio::time::sleep(*wait).await;
    *wait = (*wait * 2).min(LONGEST_WAIT);
}

/// An error that may only say that the computer did not answer.
trait Call {
    fn api(&self) -> Option<&ApiError>;
}

impl Call for ApiError {
    fn api(&self) -> Option<&ApiError> {
        Some(self)
    }
}

impl Call for command::Error {
    fn api(&self) -> Option<&ApiError> {
        match self {
            Self::Api(error) => Some(error),
            Self::Invalid(_) => None,
        }
    }
}

impl Shared {
    async fn send(&self, message: plugin_to_core::Message) {
        // Fails only when the core is lost, which the session loop sees for itself.
        drop(self.out.send(message).await);
    }

    async fn report(&self, key: &Key, report: Report) {
        self.send(plugin_to_core::Message::ActionReport(ActionReport {
            repeat_key: key.0.clone(),
            sending: key.1,
            report: Some(report),
        }))
        .await;
    }

    async fn answer(&self, key: &Key, answer: Answer) {
        self.send(plugin_to_core::Message::OpenAnswer(OpenAnswer {
            repeat_key: key.0.clone(),
            sending: key.1,
            answer: Some(answer),
        }))
        .await;
    }

    async fn reach(&self, reachable: bool) {
        let unit = self.unit.clone();
        self.send(plugin_to_core::Message::UnitReach(UnitReach {
            unit,
            reachable,
        }))
        .await;
    }

    /// Says that the computer is away and watches for its return, once for each loss.
    fn lost(self: &Arc<Self>, error: &ApiError) {
        let away = matches!(error, ApiError::Unreachable(_))
            || matches!(error, ApiError::Problem { status: 409, .. });
        if !away || self.away.swap(true, Ordering::SeqCst) {
            return;
        }
        eprintln!("adam-mica: the computer does not answer: {error}");
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            shared.reach(false).await;
            let mut wait = FIRST_WAIT;
            while shared.computer.probe().await.is_err() {
                pause(&mut wait).await;
            }
            shared.away.store(false, Ordering::SeqCst);
            drop(shared.internal.send(Internal::Back));
        });
    }

    /// Repeats a call that is safe to repeat until the computer gives an answer.
    async fn answered<T, E: Call, F: Future<Output = Result<T, E>>>(
        self: &Arc<Self>,
        call: impl Fn() -> F,
    ) -> Result<T, E> {
        let mut wait = FIRST_WAIT;
        loop {
            match call().await {
                Err(error) if error.api().is_some_and(transient) => {
                    if let Some(api) = error.api() {
                        self.lost(api);
                    }
                    pause(&mut wait).await;
                }
                answer => return answer,
            }
        }
    }

    fn stop_of(&self, key: &Key) -> Option<Stop> {
        let stops = self.stops.lock().unwrap_or_else(PoisonError::into_inner);
        stops.get(key).copied()
    }

    fn set_stop(&self, key: Key, why: Stop) {
        let mut stops = self.stops.lock().unwrap_or_else(PoisonError::into_inner);
        stops.entry(key).or_insert(why);
    }

    async fn ask(self: &Arc<Self>, key: &Key) -> Result<Open, command::Error> {
        let sending = sending(key);
        self.answered(|| self.computer.ask(sending)).await
    }

    /// The end of a sending that never starts.
    async fn never(&self, key: &Key) {
        let report = match self.stop_of(key) {
            Some(why) => Report::Ended(report::stopped(why, Vec::new())),
            None => Report::NotStarted(NotStarted {}),
        };
        self.report(key, report).await;
    }

    async fn uncertain(&self, key: &Key, message: &str) {
        let end = report::end(Outcome::Uncertain, EndReason::Unknown, message, Vec::new());
        self.report(key, Report::Ended(end)).await;
    }

    async fn start(self: Arc<Self>, key: Key, start: command_kind::Start) {
        let end = match self.computer.start(sending(&key), &start).await {
            Ok(Started::Started | Started::Repeated) => return self.follow(key, 0, false).await,
            Ok(Started::NoRoom) => {
                report::of_command(command::Outcome::Failed(StartFailureReason::NoRoom))
            }
            Err(command::Error::Invalid(why)) => report::invalid(why),
            Err(command::Error::Api(error)) => {
                // The supervisor may have been started: the question settles it.
                self.lost(&error);
                return match self.ask(&key).await {
                    Ok(Open::Running | Open::Ended(_)) => self.follow(key, 0, false).await,
                    Ok(Open::NotStarted) => self.never(&key).await,
                    Ok(Open::Unknown) => self.uncertain(&key, "nobody saw it start").await,
                    Err(error) => self.uncertain(&key, &error.to_string()).await,
                };
            }
        };
        self.report(&key, Report::Ended(end)).await;
    }

    /// Reports the output of a command from `offset` on, and its end.
    async fn follow(self: &Arc<Self>, key: Key, mut offset: u64, mut told_running: bool) {
        let mut wait = FIRST_WAIT;
        loop {
            let from = offset;
            let followed = self
                .answered(|| self.computer.follow(sending(&key), from))
                .await;
            let mut follow = match followed {
                Ok(follow) => follow,
                Err(error) => return self.uncertain(&key, &error.to_string()).await,
            };
            let lost = loop {
                match follow.next().await {
                    Ok(command::Event::Running(running)) => {
                        if !told_running {
                            told_running = true;
                            self.report(&key, Report::Running(started(running))).await;
                        }
                    }
                    Ok(command::Event::Output { offset: at, data }) => {
                        offset = at + data.len() as u64;
                        let piece = OutputPiece {
                            stream: "output".to_owned(),
                            offset: at,
                            data: Output { data }.encode_to_vec().into(),
                            next_offset: offset,
                        };
                        self.report(&key, Report::Output(piece)).await;
                        wait = FIRST_WAIT;
                    }
                    Ok(command::Event::Ended(outcome)) => {
                        let end = report::of_command(outcome);
                        return self.report(&key, Report::Ended(end)).await;
                    }
                    Ok(command::Event::Never) => return self.never(&key).await,
                    Ok(command::Event::Lost) => break None,
                    Err(error) => break Some(error),
                }
            };
            match lost {
                Some(error) if !transient(&error) => {
                    return self.uncertain(&key, &error.to_string()).await;
                }
                Some(error) => self.lost(&error),
                None => match self.ask(&key).await {
                    // It ended between the two questions: the next follow says how.
                    Ok(Open::Running | Open::Ended(_)) => {}
                    Ok(Open::NotStarted) => return self.never(&key).await,
                    Ok(Open::Unknown) => return self.uncertain(&key, "nobody saw the end").await,
                    Err(error) => return self.uncertain(&key, &error.to_string()).await,
                },
            }
            pause(&mut wait).await;
        }
    }

    /// Answers for an open `start`, and follows it when it runs.
    async fn open_start(self: Arc<Self>, key: Key, output_from: u64) {
        let answer = match self.ask(&key).await {
            Ok(Open::NotStarted) => Answer::NotStarted(NotStarted {}),
            Ok(Open::Running) => {
                let Ok(output_path) = self.computer.output_path(sending(&key)) else {
                    return self.answer(&key, Answer::Unknown(Unknown {})).await;
                };
                let running = started(StartRunning { output_path });
                self.answer(&key, Answer::Running(running)).await;
                return self.follow(key, output_from, true).await;
            }
            Ok(Open::Ended(outcome)) => Answer::Ended(report::of_command(outcome)),
            Ok(Open::Unknown) | Err(_) => Answer::Unknown(Unknown {}),
        };
        self.answer(&key, answer).await;
    }

    /// Sends the output of a running or ended command again.
    async fn follow_again(self: Arc<Self>, key: Key, from: u64) {
        if let Ok(Open::Running | Open::Ended(_)) = self.ask(&key).await {
            self.follow(key, from, true).await;
        }
    }

    /// Every action but `start`: one answer, one report.
    async fn act(self: Arc<Self>, key: Key, r#type: String, arguments: bytes::Bytes) {
        let end = match r#type.as_str() {
            "signal" => self.signal(&arguments).await,
            other => self.file(&key.0, other, &arguments).await,
        };
        self.report(&key, Report::Ended(end)).await;
    }

    /// The end of an action of which the computer gave no answer.
    fn unanswered(self: &Arc<Self>, outcome: Outcome, error: &ApiError) -> End {
        self.lost(error);
        let reason = EndReason::Timeout;
        report::end(outcome, reason, &error.to_string(), Vec::new())
    }

    async fn signal(self: &Arc<Self>, arguments: &[u8]) -> End {
        let Ok(signal) = command_kind::Signal::decode(arguments) else {
            return report::invalid("the arguments cannot be read");
        };
        match self.computer.signal(&signal).await {
            Ok(Ok(())) => report::done(Vec::new()),
            Ok(Err(reason)) => {
                let reason = reason.into();
                report::failed(&SignalFailure { reason }, "the signal was not sent")
            }
            Err(command::Error::Invalid(why)) => report::invalid(why),
            Err(command::Error::Api(error)) => self.unanswered(Outcome::Uncertain, &error),
        }
    }

    async fn file(self: &Arc<Self>, repeat_key: &str, r#type: &str, arguments: &[u8]) -> End {
        let computer = &self.computer;
        // What changes nothing has surely failed; a write or a removal may have happened.
        let (done, unanswered) = match r#type {
            "read" => match files_kind::Read::decode(arguments) {
                Ok(read) => (encoded(computer.read(&read).await), Outcome::Failed),
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            "write" => match files_kind::Write::decode(arguments) {
                Ok(write) => (
                    encoded(computer.write(repeat_key, &write).await),
                    Outcome::Uncertain,
                ),
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            "remove" => match files_kind::Remove::decode(arguments) {
                Ok(remove) => (encoded(computer.remove(&remove).await), Outcome::Uncertain),
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            "list" => match files_kind::List::decode(arguments) {
                Ok(list) => (encoded(computer.list(&list).await), Outcome::Failed),
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            "search" => match files_kind::Search::decode(arguments) {
                Ok(search) => (encoded(computer.search(&search).await), Outcome::Failed),
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            _ => return report::invalid("there is no such action"),
        };
        match done {
            Ok(detail) => report::done(detail),
            Err(files::Error::Failed(failure)) => {
                let message = failure.reason().as_str_name();
                report::failed(&failure, message)
            }
            Err(files::Error::Invalid(why)) => report::invalid(why),
            Err(files::Error::Api(error)) => self.unanswered(unanswered, &error),
        }
    }

    /// Tells every command to stop, and those of `starting` that are still on their way never to.
    async fn halt(self: Arc<Self>, starting: Vec<Key>, epoch: u64) {
        for key in &starting {
            let sending = sending(key);
            let cancel = self.answered(|| self.computer.cancel(sending, Stop::Halt));
            if let Err(error) = cancel.await {
                eprintln!("adam-mica: a command could not be halted: {error}");
            }
        }
        if let Err(error) = self.answered(|| self.computer.halt()).await {
            eprintln!("adam-mica: the computer could not be halted: {error}");
            return;
        }
        drop(self.internal.send(Internal::HaltDone(epoch)));
    }

    /// Makes sure that no `start` of `starting` begins from now on. What runs goes on.
    async fn release(self: Arc<Self>, starting: Vec<Key>, epoch: u64) {
        for key in &starting {
            if let Err(error) = self.ask(key).await {
                eprintln!("adam-mica: a command could not be settled: {error}");
                return;
            }
        }
        drop(self.internal.send(Internal::HaltDone(epoch)));
    }

    async fn forget(self: Arc<Self>, unit: String, repeat_keys: Vec<String>) {
        let keys: Vec<&str> = repeat_keys.iter().map(String::as_str).collect();
        if let Err(error) = self.answered(|| self.computer.forget_commands(&keys)).await {
            // Not answered, so the core asks again.
            eprintln!("adam-mica: ends could not be forgotten: {error}");
            return;
        }
        for key in &repeat_keys {
            if let Err(error) = self.computer.forget_write(key).await {
                eprintln!("adam-mica: what a write left could not be removed: {error}");
                return;
            }
        }
        self.send(plugin_to_core::Message::ActionsForgotten(
            ActionsForgotten { unit, repeat_keys },
        ))
        .await;
    }
}

fn sending(key: &Key) -> Sending<'_> {
    Sending {
        key: &key.0,
        number: key.1,
    }
}

fn started(running: StartRunning) -> Running {
    Running {
        detail: running.encode_to_vec().into(),
    }
}

fn encoded<T: Message>(result: Result<T, files::Error>) -> Result<Vec<u8>, files::Error> {
    result.map(|end| end.encode_to_vec())
}

/// The registered computer and the tasks that work on its commands.
struct Served {
    shared: Arc<Shared>,
    registration: RegisterUnit,
    taken_out: bool,
    /// The one task of each `start` sending that reports of it.
    tasks: BTreeMap<Key, AbortHandle>,
}

impl Served {
    fn follow_with(&mut self, key: Key, task: impl Future<Output = ()> + Send + 'static) {
        if let Some(old) = self.tasks.insert(key, tokio::spawn(task).abort_handle()) {
            old.abort();
        }
    }

    fn unfinished(&self) -> Vec<Key> {
        let tasks = self.tasks.iter().filter(|(_, task)| !task.is_finished());
        tasks.map(|(key, _)| key.clone()).collect()
    }

    fn halt(&self, epoch: u64) {
        let starting = self.unfinished();
        for key in &starting {
            self.shared.set_stop(key.clone(), Stop::Halt);
        }
        tokio::spawn(Arc::clone(&self.shared).halt(starting, epoch));
    }

    fn release(&self, epoch: u64) {
        tokio::spawn(Arc::clone(&self.shared).release(self.unfinished(), epoch));
    }

    fn act(&mut self, action: Action) {
        let key = (action.repeat_key, action.sending);
        let shared = Arc::clone(&self.shared);
        if action.r#type != "start" {
            tokio::spawn(shared.act(key, action.r#type, action.arguments));
            return;
        }
        match command_kind::Start::decode(action.arguments) {
            Ok(start) => self.follow_with(key.clone(), shared.start(key, start)),
            Err(_) => {
                tokio::spawn(async move {
                    let end = report::invalid("the arguments cannot be read");
                    shared.report(&key, Report::Ended(end)).await;
                });
            }
        }
    }

    async fn message(
        &mut self,
        session: &mut Session,
        message: core_to_plugin::Message,
    ) -> Result<(), SessionError> {
        use core_to_plugin::Message as M;
        match message {
            M::AskOpen(AskOpen { sendings, .. }) => {
                for open in sendings {
                    self.open(open);
                }
            }
            M::CancelSending(cancel) => {
                let key = (cancel.repeat_key, cancel.sending);
                let why = if cancel.halt {
                    Stop::Halt
                } else {
                    Stop::Cancel
                };
                self.shared.set_stop(key.clone(), why);
                let shared = Arc::clone(&self.shared);
                tokio::spawn(async move {
                    let sending = sending(&key);
                    let cancel = shared.answered(|| shared.computer.cancel(sending, why));
                    if let Err(error) = cancel.await {
                        eprintln!("adam-mica: a command could not be cancelled: {error}");
                    }
                });
            }
            M::FollowOutput(follow) => {
                let key = (follow.repeat_key, follow.sending);
                let shared = Arc::clone(&self.shared);
                let task = shared.follow_again(key.clone(), follow.from_offset);
                self.follow_with(key, task);
            }
            M::ForgetActions(forget) => {
                self.tasks.retain(|(key, _), task| {
                    let forgotten = forget.repeat_keys.contains(key);
                    if forgotten {
                        task.abort();
                    }
                    !forgotten
                });
                let shared = Arc::clone(&self.shared);
                tokio::spawn(shared.forget(forget.unit, forget.repeat_keys));
            }
            M::UnitTakenOut(_) => {
                self.taken_out = true;
                if !self.shared.away.load(Ordering::SeqCst) {
                    self.back(session).await?;
                }
            }
            M::UnitRefused(refused) => {
                eprintln!(
                    "adam-mica: the core refused the computer: {}",
                    refused.reason
                );
            }
            _ => {}
        }
        Ok(())
    }

    fn open(&mut self, open: OpenSending) {
        let key = (open.repeat_key, open.sending);
        let shared = Arc::clone(&self.shared);
        if open.r#type == "start" {
            let task = shared.open_start(key.clone(), open.output_from);
            self.follow_with(key, task);
        } else {
            tokio::spawn(async move { shared.answer(&key, Answer::Unknown(Unknown {})).await });
        }
    }

    /// Tells the core that the computer answers, by a new registration if it took the unit out.
    async fn back(&mut self, session: &mut Session) -> Result<(), SessionError> {
        if std::mem::take(&mut self.taken_out) {
            session.register(self.registration.clone()).await
        } else {
            self.shared.reach(true).await;
            Ok(())
        }
    }
}
