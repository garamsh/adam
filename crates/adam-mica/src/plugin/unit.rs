//! One computer as a unit of the body, and the work on it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::command::v1alpha1::{
    self as command_kind, SignalFailure, StartFailureReason, StartRunning,
};
use adam_contract::core::v1alpha1::{
    DeviceLimits, End, EndReason, Identity, KindVersion, Outcome, UnconfirmedStop,
};
use adam_contract::files::v1alpha1 as files_kind;
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsErased, ActionsForgotten, AskOpen, DeviceOffer, EraseActions, NotStarted,
    OpenAnswer, OpenSending, Reach, RegisterUnit, Running, UnitReach, Unknown,
    action_report::Report, core_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::receive::Action;
use adam_sdk::session::{Event, Outbox, Session, SessionError};
use prost::Message;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::follower::{self, Watch};
use super::{PluginError, report};
use crate::api::ApiError;
use crate::command::{self, Open, Sending, Started, Stop};
use crate::computer::{Computer, ConnectError, Settings};
use crate::files;

/// How often one that waits for an away computer looks whether it is back.
pub(super) const AWAY_LOOK: Duration = Duration::from_millis(50);
/// How often an erase looks whether the actions that had begun have ended.
const ACTING_LOOK: Duration = Duration::from_millis(20);
const COMMAND: &str = "adam.garam.sh/command/v1alpha1";
const FILES: &str = "adam.garam.sh/files/v1alpha1";
/// The kinds of its devices.
pub const KINDS: [&str; 2] = [COMMAND, FILES];
pub(super) const FIRST_WAIT: Duration = Duration::from_millis(200);
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// How long a halt or a release is waited for before it is answered. The core allows 3 s.
const HALT_WITHIN: Duration = Duration::from_millis(2500);

/// Why a stop is not confirmed.
const NO_ANSWER: &str = "the computer does not answer";
const NOT_HALTED: &str = "the computer did not take the word to stop it";
const NOT_REACHED: &str = "nothing confirms that the signal reached it";
const NOT_ENDED: &str = "it was told to stop and has not ended";
const BEGUN: &str = "it had begun and has not ended";

/// The sending of one action.
pub(super) type Key = (String, u32);

/// What tasks tell the session loop, which alone holds the session.
enum Internal {
    /// The computer can be used.
    Connected(Result<Box<Computer>, ConnectError>),
    /// All that a halt or a release asks for is done, as far as it can be. A halt names what may
    /// still run.
    HaltDone(u64, Vec<UnconfirmedStop>),
    /// The computer answers, the one registered or another.
    Back(Box<Computer>),
}

/// What every task of one registered computer works with.
pub(super) struct Shared {
    pub(super) computer: Computer,
    settings: Arc<Settings>,
    unit: String,
    out: Outbox,
    internal: mpsc::UnboundedSender<Internal>,
    follower: mpsc::UnboundedSender<Watch>,
    /// Set while the computer does not answer.
    away: AtomicBool,
    /// Set when a call found another memory than the one registered.
    changed: AtomicBool,
    /// Set when another computer took this one's place: nothing more is said of this one's work.
    dead: AtomicBool,
    /// The `start` sendings without an end, and whether each is known to run.
    live: Mutex<BTreeMap<Key, bool>>,
    /// The sendings that ended and may have left processes: a halt names them until the core
    /// lets go of them, and after that those whose processes were then still there. With whether their
    /// end is unknown, so that a halt has to name them while they may run.
    left: Mutex<BTreeMap<Key, bool>>,
    /// The sendings of other actions that have begun and have no end. Nothing stops them.
    acting: Mutex<BTreeSet<Key>>,
    /// The sendings a cancel or a halt told to stop.
    stops: Mutex<HashMap<Key, Stop>>,
    /// What the keys of forgotten conversations begin with. Nothing more is said of those.
    erased: Mutex<Vec<String>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers the computer and serves it until the session ends.
pub(super) async fn serve(
    mut session: Session,
    unit: &str,
    settings: Settings,
) -> Result<(), PluginError> {
    let (internal, mut told) = mpsc::unbounded_channel();
    let own = format!("{}/{}", settings.endpoint.namespace, settings.endpoint.name);
    let settings = Arc::new(settings);
    connect(Arc::clone(&settings), internal.clone());
    let mut served: Option<Served> = None;
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => match &served {
                    Some(served) => {
                        if let Some(unconfirmed) = served.halt(epoch) {
                            session.halt_done_except(epoch, unconfirmed).await?;
                        }
                    }
                    None => session.halt_done(epoch).await?,
                },
                Event::Release { epoch, .. } => match &served {
                    Some(served) if served.release(epoch) => {}
                    _ => session.halt_done(epoch).await?,
                },
                Event::Act(action) => {
                    if let Some(served) = &served {
                        served.act(action);
                    }
                }
                Event::Message(message) => {
                    if let Some(served) = &mut served {
                        served.message(message);
                    }
                }
                // No kind that a computer has here takes pieces.
                _ => {}
            },
            Some(told) = told.recv() => match told {
                Internal::Connected(computer) => {
                    let shared = Shared::new(
                        *computer?,
                        Arc::clone(&settings),
                        unit,
                        session.outbox(),
                        internal.clone(),
                    );
                    let registration = registration(&session, &shared, own.clone());
                    session.register(registration.clone()).await?;
                    served = Some(Served {
                        shared,
                        registration,
                        taken_out: false,
                    });
                }
                Internal::HaltDone(epoch, unconfirmed) => {
                    session.halt_done_except(epoch, unconfirmed).await?;
                }
                Internal::Back(computer) => {
                    if let Some(served) = &mut served {
                        served.back(&mut session, *computer).await?;
                    }
                }
            },
        }
    }
}

/// Tries until the computer answers: the core asks about open actions only of a unit that is there.
fn connect(settings: Arc<Settings>, internal: mpsc::UnboundedSender<Internal>) {
    tokio::spawn(async move {
        let mut wait = FIRST_WAIT;
        let connected = loop {
            match Computer::connect(&settings).await {
                Err(ConnectError::Api(error)) if transient(&error) => {
                    crate::log::line(format_args!(
                        "adam-mica: the computer does not answer yet: {error}"
                    ));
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

/// Whether the same call may get an answer later. A computer that sleeps answers 409, and a
/// gateway refuses with 403, 429, 502 or 503.
pub(super) fn transient(error: &ApiError) -> bool {
    match error {
        ApiError::Unreachable(_) => true,
        ApiError::Problem { status, .. } => {
            matches!(status, 401 | 403 | 409 | 429) || *status >= 500
        }
        ApiError::Broken(_) => false,
    }
}

pub(super) async fn pause(wait: &mut Duration) {
    tokio::time::sleep(*wait).await;
    *wait = (*wait * 2).min(LONGEST_WAIT);
}

/// An error that may only say that the computer did not answer.
trait Call {
    fn api(&self) -> Option<&ApiError>;
    /// Whether it says that another computer is there now.
    fn changed(&self) -> bool {
        false
    }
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
            Self::Invalid(_) | Self::Changed => None,
        }
    }

    fn changed(&self) -> bool {
        matches!(self, Self::Changed)
    }
}

impl Shared {
    fn new(
        computer: Computer,
        settings: Arc<Settings>,
        unit: &str,
        out: Outbox,
        internal: mpsc::UnboundedSender<Internal>,
    ) -> Arc<Self> {
        let (follower, told) = mpsc::unbounded_channel();
        let shared = Arc::new(Self {
            computer,
            settings,
            unit: unit.to_owned(),
            out,
            internal,
            follower,
            away: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            dead: AtomicBool::new(false),
            live: Mutex::default(),
            left: Mutex::default(),
            acting: Mutex::default(),
            stops: Mutex::default(),
            erased: Mutex::default(),
        });
        tokio::spawn(follower::run(Arc::clone(&shared), told));
        shared
    }

    fn dead(&self) -> bool {
        self.dead.load(Ordering::SeqCst)
    }

    /// Whether the computer does not answer.
    pub(super) fn away(&self) -> bool {
        self.away.load(Ordering::SeqCst)
    }

    async fn send(&self, message: plugin_to_core::Message) {
        if !self.dead()
            && let Err(error) = self.out.send(message).await
        {
            crate::log::line(format_args!("adam-mica: the core was not told: {error}"));
        }
    }

    fn is_erased(&self, key: &Key) -> bool {
        lock(&self.erased).iter().any(|p| key.0.starts_with(p))
    }

    pub(super) async fn report(&self, key: &Key, report: Report) {
        if self.is_erased(key) {
            return;
        }
        self.send(plugin_to_core::Message::ActionReport(ActionReport {
            repeat_key: key.0.clone(),
            sending: key.1,
            report: Some(report::sendable(report)),
        }))
        .await;
    }

    async fn answer(&self, key: &Key, answer: Answer) {
        if self.is_erased(key) {
            return;
        }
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

    fn watch(&self, watch: Watch) {
        if matches!(&watch, Watch::Add { key, .. } if self.is_erased(key)) {
            return;
        }
        // Fails only when the follower was told to stop.
        drop(self.follower.send(watch));
    }

    /// This sending is known to run.
    pub(super) fn runs(&self, key: &Key) {
        if let Some(runs) = lock(&self.live).get_mut(key) {
            *runs = true;
        }
    }

    /// This sending has its end, or `unknown` says that nobody can tell what became of it.
    pub(super) fn over(&self, key: &Key, unknown: bool) {
        // In this order, so that a halt finds it in one of the two.
        lock(&self.left).insert(key.clone(), unknown);
        lock(&self.live).remove(key);
    }

    /// Waits while the computer is away: what was missed is told after the word that it is back.
    pub(super) async fn until_back(&self) {
        while self.away() && !self.dead() {
            tokio::time::sleep(AWAY_LOOK).await;
        }
    }

    /// Says that the computer is away and watches for its return, once for each loss.
    pub(super) fn lost(self: &Arc<Self>, error: &ApiError) {
        if !transient(error) || self.dead() || self.away.swap(true, Ordering::SeqCst) {
            return;
        }
        crate::log::line(format_args!(
            "adam-mica: the computer does not answer: {error}"
        ));
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            shared.reach(false).await;
            shared.check().await;
        });
    }

    /// Looks who is there, after a call found another memory.
    pub(super) fn changed(self: &Arc<Self>) {
        if !self.dead() && !self.changed.swap(true, Ordering::SeqCst) {
            crate::log::line(format_args!(
                "adam-mica: the computer's memory is another one"
            ));
            tokio::spawn(Arc::clone(self).check());
        }
    }

    /// Checks the computer as at the start, until it answers, and tells the session loop.
    async fn check(self: Arc<Self>) {
        let mut wait = FIRST_WAIT;
        while !self.dead() {
            match Computer::connect(&self.settings).await {
                Ok(computer) => {
                    drop(self.internal.send(Internal::Back(Box::new(computer))));
                    return;
                }
                Err(_) => pause(&mut wait).await,
            }
        }
    }

    /// Repeats a call that is safe to repeat until the computer gives an answer.
    async fn answered<T, E: Call, F: Future<Output = Result<T, E>>>(
        self: &Arc<Self>,
        call: impl Fn() -> F,
    ) -> Result<T, E> {
        let mut wait = FIRST_WAIT;
        loop {
            match call().await {
                Err(error) if !self.dead() && error.api().is_some_and(transient) => {
                    if let Some(api) = error.api() {
                        self.lost(api);
                    }
                    pause(&mut wait).await;
                }
                answer => {
                    if answer.as_ref().is_err_and(Call::changed) {
                        self.changed();
                    }
                    return answer;
                }
            }
        }
    }

    fn set_stop(&self, key: Key, why: Stop) {
        lock(&self.stops).entry(key).or_insert(why);
    }

    pub(super) async fn ask(self: &Arc<Self>, key: &Key) -> Result<Open, command::Error> {
        let sending = sending(key);
        self.answered(|| self.computer.ask(sending)).await
    }

    /// The end of a sending that never starts.
    pub(super) fn never(&self, key: &Key) -> Report {
        match lock(&self.stops).get(key) {
            Some(why) => Report::Ended(report::stopped(*why, Vec::new())),
            None => Report::NotStarted(NotStarted {}),
        }
    }

    async fn start(self: Arc<Self>, key: Key, start: command_kind::Start) {
        let follow = Watch::Add {
            key: key.clone(),
            from: 0,
            told_running: false,
        };
        let report = match self.computer.start(sending(&key), &start).await {
            Ok(Started::Started | Started::Repeated) => return self.watch(follow),
            Ok(Started::NoRoom) => Report::Ended(report::of_command(command::Outcome::Failed(
                StartFailureReason::NoRoom,
            ))),
            Err(command::Error::Invalid(why)) => Report::Ended(report::invalid(why)),
            Err(command::Error::Changed) => {
                self.over(&key, true);
                return self.changed();
            }
            // Refused as it is: the same again would be refused again.
            Err(command::Error::Api(ApiError::Problem {
                status: 400,
                detail,
                ..
            })) => Report::Ended(report::invalid(&detail)),
            Err(command::Error::Api(error)) => {
                // The supervisor may have been started: the question settles it.
                self.lost(&error);
                let open = self.ask(&key).await;
                self.until_back().await;
                match open {
                    Ok(Open::Running | Open::Ended(_)) => return self.watch(follow),
                    Ok(Open::NotStarted) => self.never(&key),
                    Ok(Open::Unknown) => report::uncertain("nobody saw it start"),
                    Err(command::Error::Changed) => return self.over(&key, true),
                    Err(error) => report::uncertain(&error.to_string()),
                }
            }
        };
        self.over(&key, report::is_uncertain(&report));
        self.report(&key, report).await;
    }

    /// Answers for an open `start`, and follows it when it runs.
    async fn open_start(self: Arc<Self>, key: Key, output_from: u64) {
        let answer = match self.ask(&key).await {
            Ok(Open::NotStarted) => Answer::NotStarted(NotStarted {}),
            Ok(Open::Running) => match self.computer.output_path(sending(&key)) {
                Ok(output_path) => {
                    self.runs(&key);
                    let running = started(StartRunning { output_path });
                    self.answer(&key, Answer::Running(running)).await;
                    return self.watch(Watch::Add {
                        key,
                        from: output_from,
                        told_running: true,
                    });
                }
                Err(_) => Answer::Unknown(Unknown {}),
            },
            Ok(Open::Ended(outcome)) => {
                self.watch(Watch::Reported(key.clone()));
                Answer::Ended(report::of_command(outcome))
            }
            Err(command::Error::Changed) => return self.over(&key, true),
            Ok(Open::Unknown) | Err(_) => Answer::Unknown(Unknown {}),
        };
        self.over(&key, matches!(answer, Answer::Unknown(_)));
        self.answer(&key, answer).await;
    }

    /// Every action but `start`: one answer, one report.
    async fn act(self: Arc<Self>, key: Key, r#type: String, arguments: bytes::Bytes) {
        let end = match r#type.as_str() {
            "signal" => self.signal(&arguments).await,
            other => self.file(&key.0, other, &arguments).await,
        };
        lock(&self.acting).remove(&key);
        self.report(&key, Report::Ended(end)).await;
    }

    /// The end of an action of which the computer gave no answer.
    fn unanswered(self: &Arc<Self>, outcome: Outcome, error: &ApiError) -> End {
        self.lost(error);
        let reason = match error {
            ApiError::Broken(_) => EndReason::Unknown,
            _ => EndReason::Timeout,
        };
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
            Err(error @ command::Error::Changed) => {
                self.changed();
                report::invalid(&error.to_string())
            }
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
            Err(error @ files::Error::Changing) => {
                let failure = files_kind::Failure::default();
                report::failed(&failure, &error.to_string())
            }
            Err(files::Error::Api(error)) => self.unanswered(unanswered, &error),
        }
    }

    /// Tells every command of `sendings` to stop, all in one `exec`. A computer that is away is not
    /// waited for: the core cancels what still runs when it is back.
    async fn halt(self: Arc<Self>, asked: Halting, epoch: u64) {
        let shared = Arc::clone(&self);
        let told = asked.clone();
        let stop = tokio::spawn(async move {
            let running: Vec<Sending<'_>> = told.running.iter().map(sending).collect();
            let ended: Vec<Sending<'_>> = told.ended.iter().map(sending).collect();
            shared.computer.halt(&running, &ended).await
        });
        // One that is slow goes on by itself: it names only what ran at the halt.
        let unconfirmed = match tokio::time::timeout(HALT_WITHIN, stop).await {
            Ok(Ok(Ok(halted))) => {
                // The core is told of no command that is known to have ended, though processes of it may
                // be left.
                if !halted.unreached.is_empty() {
                    let names = halted.unreached.join(", ");
                    crate::log::line(format_args!("adam-mica: not confirmed stopped: {names}"));
                }
                self.may_run(&asked, |key| {
                    let name = command::name(sending(key));
                    if halted.unreached.contains(&name) {
                        Some(NOT_REACHED)
                    } else {
                        halted.told.contains(&name).then_some(NOT_ENDED)
                    }
                })
            }
            Ok(Ok(Err(error))) => {
                crate::log::line(format_args!(
                    "adam-mica: the computer could not be halted: {error}"
                ));
                let reason = match error {
                    command::Error::Api(error) if transient(&error) => {
                        self.lost(&error);
                        NO_ANSWER
                    }
                    command::Error::Changed => {
                        self.changed();
                        NO_ANSWER
                    }
                    // The same again would be refused again.
                    _ => NOT_HALTED,
                };
                self.may_run(&asked, |_| Some(reason))
            }
            Ok(Err(_)) | Err(_) => self.may_run(&asked, |_| Some(NO_ANSWER)),
        };
        drop(self.internal.send(Internal::HaltDone(epoch, unconfirmed)));
    }

    /// Those of a halt that may still run, as it names them. `reason` is asked about the commands, and
    /// gives none for one that surely does not run.
    fn may_run(
        &self,
        asked: &Halting,
        reason: impl Fn(&Key) -> Option<&'static str>,
    ) -> Vec<UnconfirmedStop> {
        // In this order, since a command goes from the first to the second.
        let live = lock(&self.live).clone();
        let left = lock(&self.left);
        let acting = lock(&self.acting);
        let commands = asked.running.iter().chain(&asked.ended).filter_map(|key| {
            let why = if live.contains_key(key) {
                reason(key).unwrap_or(NOT_ENDED)
            } else {
                let unknown = left.get(key).copied().unwrap_or(false);
                unknown.then(|| reason(key)).flatten()?
            };
            Some((key, why))
        });
        let others = asked.acting.iter().filter(|key| acting.contains(key));
        commands
            .chain(others.map(|key| (key, BEGUN)))
            .map(|(key, why)| UnconfirmedStop {
                repeat_key: key.0.clone(),
                reason: why.to_owned(),
            })
            .collect()
    }

    /// Makes sure that no `start` of `starting` begins from now on, also where the computer is away
    /// for now. What runs goes on.
    async fn settle(self: Arc<Self>, starting: Vec<Key>) {
        let mut asked = JoinSet::new();
        for key in starting {
            let shared = Arc::clone(&self);
            asked.spawn(async move {
                if let Err(error) = shared.ask(&key).await {
                    crate::log::line(format_args!(
                        "adam-mica: a command could not be settled: {error}"
                    ));
                }
            });
        }
        while asked.join_next().await.is_some() {}
    }

    async fn forget(self: Arc<Self>, unit: String, repeat_keys: Vec<String>) {
        let keys: Vec<&str> = repeat_keys.iter().map(String::as_str).collect();
        let left = match self.answered(|| self.computer.forget_commands(&keys)).await {
            Ok(left) => left,
            Err(error) => {
                // Not answered, so the core asks again.
                crate::log::line(format_args!(
                    "adam-mica: ends could not be forgotten: {error}"
                ));
                return;
            }
        };
        lock(&self.left).retain(|key, _| !repeat_keys.contains(&key.0) || left.contains(&key.0));
        for key in &repeat_keys {
            if let Err(error) = self.computer.forget_write(key).await {
                crate::log::line(format_args!(
                    "adam-mica: what a write left could not be removed: {error}"
                ));
                return;
            }
        }
        self.send(plugin_to_core::Message::ActionsForgotten(
            ActionsForgotten { unit, repeat_keys },
        ))
        .await;
    }
}

impl Shared {
    /// Ends and removes all there is of a forgotten conversation. Until then a halt names what may run.
    async fn erase(self: Arc<Self>, unit: String, key_prefix: String) {
        // An action on files that has begun goes on, and may leave a temporary file.
        while lock(&self.acting)
            .iter()
            .any(|key| key.0.starts_with(&key_prefix))
        {
            tokio::time::sleep(ACTING_LOOK).await;
        }
        let why = match self.answered(|| self.computer.erase(&key_prefix)).await {
            Ok(true) => {
                let kept = |key: &Key| !key.0.starts_with(&key_prefix);
                lock(&self.live).retain(|key, _| kept(key));
                lock(&self.left).retain(|key, _| kept(key));
                lock(&self.stops).retain(|key, _| kept(key));
                let erased = ActionsErased { unit, key_prefix };
                return self
                    .send(plugin_to_core::Message::ActionsErased(erased))
                    .await;
            }
            Ok(false) => "a process may still run".to_owned(),
            Err(error) => error.to_string(),
        };
        // Not answered, so the core asks again.
        crate::log::line(format_args!(
            "adam-mica: a conversation was not erased: {why}"
        ));
    }
}

pub(super) fn sending(key: &Key) -> Sending<'_> {
    Sending {
        key: &key.0,
        number: key.1,
    }
}

pub(super) fn started(running: StartRunning) -> Running {
    Running {
        detail: running.encode_to_vec().into(),
    }
}

fn encoded<T: Message>(result: Result<T, files::Error>) -> Result<Vec<u8>, files::Error> {
    result.map(|end| end.encode_to_vec())
}

/// What a halt found.
#[derive(Clone)]
struct Halting {
    /// The commands without an end.
    running: Vec<Key>,
    /// The commands that ended and may have left processes.
    ended: Vec<Key>,
    /// The other actions without an end.
    acting: Vec<Key>,
}

/// The registered computer.
struct Served {
    shared: Arc<Shared>,
    registration: RegisterUnit,
    taken_out: bool,
}

impl Served {
    /// The actions that are not confirmed to have stopped, or nothing where the answer comes later, from
    /// the task that was started.
    fn halt(&self, epoch: u64) -> Option<Vec<UnconfirmedStop>> {
        let running: Vec<Key> = lock(&self.shared.live).keys().cloned().collect();
        let ended: Vec<Key> = lock(&self.shared.left)
            .keys()
            .filter(|key| !running.contains(key))
            .cloned()
            .collect();
        let acting = lock(&self.shared.acting).iter().cloned().collect();
        for key in running.iter().chain(&ended) {
            self.shared.set_stop(key.clone(), Stop::Halt);
        }
        let nothing_to_stop = running.is_empty() && ended.is_empty();
        let asked = Halting {
            running,
            ended,
            acting,
        };
        if nothing_to_stop || self.shared.away() {
            return Some(self.shared.may_run(&asked, |_| Some(NO_ANSWER)));
        }
        tokio::spawn(Arc::clone(&self.shared).halt(asked, epoch));
        None
    }

    /// Whether the answer comes later, from the task that was started.
    fn release(&self, epoch: u64) -> bool {
        let live = lock(&self.shared.live);
        let starting: Vec<Key> = live
            .iter()
            .filter(|(_, runs)| !**runs)
            .map(|(key, _)| key.clone())
            .collect();
        drop(live);
        if starting.is_empty() {
            return false;
        }
        let settled = tokio::spawn(Arc::clone(&self.shared).settle(starting));
        if self.shared.away() {
            return false;
        }
        let internal = self.shared.internal.clone();
        tokio::spawn(async move {
            // It goes on by itself when it takes longer.
            drop(tokio::time::timeout(HALT_WITHIN, settled).await);
            drop(internal.send(Internal::HaltDone(epoch, Vec::new())));
        });
        true
    }

    fn act(&self, action: Action) {
        let key = (action.repeat_key, action.sending);
        let shared = Arc::clone(&self.shared);
        if action.r#type != "start" {
            lock(&shared.acting).insert(key.clone());
            tokio::spawn(shared.act(key, action.r#type, action.arguments));
            return;
        }
        match command_kind::Start::decode(action.arguments) {
            Ok(start) => {
                lock(&shared.live).entry(key.clone()).or_insert(false);
                tokio::spawn(shared.start(key, start));
            }
            Err(_) => {
                tokio::spawn(async move {
                    let end = report::invalid("the arguments cannot be read");
                    shared.report(&key, Report::Ended(end)).await;
                });
            }
        }
    }

    fn message(&mut self, message: core_to_plugin::Message) {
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
                        crate::log::line(format_args!(
                            "adam-mica: a command could not be cancelled: {error}"
                        ));
                    }
                });
            }
            M::FollowOutput(follow) => {
                let key = (follow.repeat_key, follow.sending);
                let from = follow.from_offset;
                self.shared.watch(Watch::Again { key, from });
            }
            M::ForgetActions(forget) => {
                let kept = |key: &Key| !forget.repeat_keys.contains(&key.0);
                lock(&self.shared.live).retain(|key, _| kept(key));
                lock(&self.shared.stops).retain(|key, _| kept(key));
                lock(&self.shared.acting).retain(kept);
                // What is left of it is still stopped, but nobody waits for its end any more.
                for (_, unknown) in lock(&self.shared.left)
                    .iter_mut()
                    .filter(|(key, _)| !kept(key))
                {
                    *unknown = false;
                }
                self.shared.watch(Watch::Forget(forget.repeat_keys.clone()));
                let shared = Arc::clone(&self.shared);
                tokio::spawn(shared.forget(forget.unit, forget.repeat_keys));
            }
            M::EraseActions(EraseActions { unit, key_prefix }) => {
                let mut erased = lock(&self.shared.erased);
                if !erased.contains(&key_prefix) {
                    erased.push(key_prefix.clone());
                }
                drop(erased);
                self.shared.watch(Watch::Erase(key_prefix.clone()));
                tokio::spawn(Arc::clone(&self.shared).erase(unit, key_prefix));
            }
            M::UnitTakenOut(_) => {
                self.taken_out = true;
                // One that is away is looked at already.
                if !self.shared.away() {
                    tokio::spawn(Arc::clone(&self.shared).check());
                }
            }
            M::UnitRefused(refused) => {
                crate::log::line(format_args!(
                    "adam-mica: the core refused the computer: {}",
                    refused.reason
                ));
            }
            _ => {}
        }
    }

    fn open(&self, open: OpenSending) {
        let key = (open.repeat_key, open.sending);
        let shared = Arc::clone(&self.shared);
        if open.r#type == "start" {
            lock(&shared.live).entry(key.clone()).or_insert(false);
            tokio::spawn(shared.open_start(key, open.output_from));
        } else {
            tokio::spawn(async move { shared.answer(&key, Answer::Unknown(Unknown {})).await });
        }
    }

    /// The computer answers. The one that was registered is said to be reached, or registered again
    /// if the core took it out; another one is registered as what it is, and the work of the one
    /// before is let go.
    async fn back(
        &mut self,
        session: &mut Session,
        mut computer: Computer,
    ) -> Result<(), SessionError> {
        if computer.mark() == self.shared.computer.mark() {
            self.shared.changed.store(false, Ordering::SeqCst);
            if std::mem::take(&mut self.taken_out) {
                session.register(self.registration.clone()).await?;
            } else {
                self.shared.reach(true).await;
            }
            // Only now, so that nothing of its work is said before.
            self.shared.away.store(false, Ordering::SeqCst);
            return Ok(());
        }
        let old = &self.shared;
        computer.keep_known(&old.computer);
        old.dead.store(true, Ordering::SeqCst);
        old.watch(Watch::Stop);
        let shared = Shared::new(
            computer,
            Arc::clone(&old.settings),
            &old.unit,
            session.outbox(),
            old.internal.clone(),
        );
        // Another memory says nothing of the processes: a command can write the mark, and a halt
        // still has to reach those that run.
        let mut left = std::mem::take(&mut *lock(&old.left));
        left.extend(lock(&old.live).keys().map(|key| (key.clone(), true)));
        *lock(&shared.left) = left;
        let own = self.registration.identity.as_ref();
        let own = own.map(|identity| identity.own.clone()).unwrap_or_default();
        self.registration = registration(session, &shared, own);
        self.shared = shared;
        self.taken_out = false;
        session.register(self.registration.clone()).await
    }
}
