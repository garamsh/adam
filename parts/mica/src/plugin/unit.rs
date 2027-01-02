//! One computer as a unit of the body, and the work on it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_sdk::connection::{Action, Connection, Event, Piece, Reporter, Sending as Sent, Unsure};
use adam_sdk::device::{Limits, Mark, Offer, Reach, State, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::Origin;
use adam_sdk::kinds::messages::command::{
    self as command_kind, SignalFailure, StartFailureReason, StartRunning,
};
use adam_sdk::kinds::messages::files as files_kind;
use adam_sdk::kinds::{command as command_name, files as files_name};
use adam_sdk::session::SessionError;
use bytes::Bytes;
use prost::Message;
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::Instant;

use super::PluginError;
use super::follower::{self, Watch};
use super::report::{self, Report};
use crate::api::ApiError;
use crate::command::{self, Open, Sending, Started, Stop};
use crate::computer::{Computer, ConnectError, Settings};
use crate::files;

/// How often one that waits for an away computer looks whether it is back.
pub(super) const AWAY_LOOK: Duration = Duration::from_millis(50);
/// How often an erase looks whether the actions that had begun have ended.
const ACTING_LOOK: Duration = Duration::from_millis(20);
pub(super) const FIRST_WAIT: Duration = Duration::from_millis(200);
const LONGEST_WAIT: Duration = Duration::from_secs(5);
/// How long a halt or a release is waited for before it is answered. The core allows 3 s.
const HALT_WITHIN: Duration = Duration::from_millis(2500);
/// The part's numbers of its two devices.
const COMMAND: u32 = 1;
const FILES: u32 = 2;

/// Why a stop is not confirmed.
const NO_ANSWER: &str = "the computer does not answer";
const NOT_HALTED: &str = "the computer did not take the word to stop it";
const NOT_REACHED: &str = "nothing confirms that the signal reached it";
const NOT_ENDED: &str = "it was told to stop and has not ended";
const BEGUN: &str = "it had begun and has not ended";

/// The sending of one action: the text of its key, which the computer names its memory by, and
/// what is answered.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Key {
    pub(super) name: String,
    sent: Sent,
}

impl Key {
    fn of(sent: &Sent) -> Self {
        Self {
            name: sent.key().to_string(),
            sent: sent.clone(),
        }
    }
}

/// What the computer is checked to be: itself, and the core's mark that is written down on it.
type Found = (Box<Computer>, Option<Mark>);

/// What tasks tell the session loop, which alone holds the connection.
enum Internal {
    /// The computer can be used.
    Connected(Result<Found, ConnectError>),
    /// All that a halt or a release asks for is done, as far as it can be. A halt names what may
    /// still run.
    Stopped(u64, Unsure),
    /// The computer answers, the one registered or another.
    Back(Found),
    /// The core's mark is written down, or cannot be.
    Marked(Mark, Result<(), command::Error>),
}

/// What every task of one registered computer works with.
pub(super) struct Shared {
    pub(super) computer: Computer,
    settings: Arc<Settings>,
    unit: String,
    reporter: Reporter,
    internal: mpsc::UnboundedSender<Internal>,
    follower: mpsc::UnboundedSender<Watch>,
    /// Set while the computer does not answer.
    away: AtomicBool,
    /// Set while the memory of another core is being dropped: the devices are not ready.
    cleaning: AtomicBool,
    /// The newest mark of a core, and the turn to write one down.
    wanted: Mutex<Vec<u8>>,
    marking: tokio::sync::Mutex<()>,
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

/// Registers the computer and serves it until the link ends.
pub(super) async fn serve(
    mut connection: Connection,
    unit: &str,
    settings: Settings,
) -> Result<(), PluginError> {
    let (internal, mut told) = mpsc::unbounded_channel();
    let named = format!("{}/{}", settings.endpoint.namespace, settings.endpoint.name);
    // A unit says which thing it is in 32 bytes, which a computer's names may be longer than.
    let own = Sha256::digest(named.as_bytes()).to_vec();
    crate::log::line(format_args!("serving the computer {named}"));
    let settings = Arc::new(settings);
    connect(Arc::clone(&settings), internal.clone());
    let mut served: Option<Served> = None;
    loop {
        tokio::select! {
            biased;
            event = connection.next() => {
                let now = connection.now();
                match (event?, &mut served) {
                    (Event::Act(action), Some(served)) => {
                        let left = action.start_before.since(now);
                        served.take(action, Instant::now() + left);
                    }
                    (Event::Registered { mark, .. }, Some(served)) => served.mark(mark),
                    (Event::Halt { epoch }, served) => {
                        let unsure = match served {
                            Some(served) => served.halt(epoch),
                            None => Some(Unsure::default()),
                        };
                        if let Some(unsure) = unsure {
                            connection.stopped(epoch, unsure).await?;
                        }
                    }
                    (Event::Release { epoch, .. }, served) => {
                        if !served.as_mut().is_some_and(|served| served.release(Some(epoch))) {
                            connection.stopped(epoch, Unsure::default()).await?;
                        }
                    }
                    (event, Some(served)) => served.event(event),
                    (_, None) => {}
                }
            }
            Some(told) = told.recv() => match told {
                Internal::Connected(found) => {
                    let (computer, mark) = found?;
                    let shared = Shared::new(
                        *computer,
                        Arc::clone(&settings),
                        unit,
                        connection.reporter(),
                        internal.clone(),
                    );
                    let first = Served::new(shared, own.clone(), mark);
                    connection.register(first.registration()).await?;
                    served = Some(first);
                }
                Internal::Stopped(epoch, unsure) => connection.stopped(epoch, unsure).await?,
                Internal::Back(found) => {
                    if let Some(served) = &mut served {
                        served.back(&mut connection, found).await?;
                    }
                }
                Internal::Marked(mark, written) => {
                    if let Some(served) = &mut served {
                        served.marked(&mark, written)?;
                    }
                }
            },
        }
    }
}

/// The computer and the mark written down on it.
async fn look(settings: &Settings) -> Result<Found, ConnectError> {
    let computer = Computer::connect(settings).await?;
    let mark = match computer.core_mark().await {
        Ok(mark) => mark,
        Err(command::Error::Api(error)) => return Err(error.into()),
        // Another computer since the look a moment ago.
        Err(error) => return Err(ApiError::Unreachable(error.to_string()).into()),
    };
    // What a command wrote there and is no mark says that there is none.
    let mark = mark.and_then(|bytes| Mark::from_bytes(&bytes).ok());
    Ok((Box::new(computer), mark))
}

/// Tries until the computer answers: the core asks about open actions only of a unit that is there.
fn connect(settings: Arc<Settings>, internal: mpsc::UnboundedSender<Internal>) {
    tokio::spawn(async move {
        let mut wait = FIRST_WAIT;
        let found = loop {
            match look(&settings).await {
                Err(ConnectError::Api(error)) if transient(&error) => {
                    crate::log::line(format_args!(
                        "adam-mica: the computer does not answer yet: {error}"
                    ));
                    pause(&mut wait).await;
                }
                found => break found,
            }
        };
        // The loop is gone only when the plugin ends.
        drop(internal.send(Internal::Connected(found)));
    });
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
        reporter: Reporter,
        internal: mpsc::UnboundedSender<Internal>,
    ) -> Arc<Self> {
        let (follower, told) = mpsc::unbounded_channel();
        let shared = Arc::new(Self {
            computer,
            settings,
            unit: unit.to_owned(),
            reporter,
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
            cleaning: AtomicBool::new(false),
            wanted: Mutex::default(),
            marking: tokio::sync::Mutex::default(),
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

    fn is_erased(&self, key: &Key) -> bool {
        lock(&self.erased).iter().any(|p| key.name.starts_with(p))
    }

    /// Whether nothing is to be said of this sending.
    fn silent(&self, key: &Key) -> bool {
        self.dead() || self.is_erased(key)
    }

    pub(super) async fn report(&self, key: &Key, report: Report) {
        if self.silent(key) {
            return;
        }
        let told = match report {
            Report::Ended(end) => self.reporter.ended(&key.sent, end).await,
            Report::NotStarted(why, text) => self.not_begun(key, why, text).await,
        };
        lost_word(told);
    }

    /// Says that a sending never starts. Where it was said to go on already, the core takes no such
    /// word any more, and gets an end that says as much.
    async fn not_begun(&self, key: &Key, why: Why, text: String) -> Result<(), SessionError> {
        match self
            .reporter
            .not_started(&key.sent, why, text.clone())
            .await
        {
            Err(SessionError::Misuse(_)) => {
                let end = match why {
                    Why::Invalid => End::new(Outcome::Failed, Why::Unspecified, text),
                    _ => End::new(
                        Outcome::Stopped,
                        Why::Stopped,
                        "it was let go before it began",
                    ),
                };
                self.reporter.ended(&key.sent, end).await
            }
            told => told,
        }
    }

    /// Says that this sending goes on, begun or not.
    pub(super) async fn running(&self, key: &Key, detail: Bytes) {
        if !self.silent(key) {
            lost_word(self.reporter.running(&key.sent, detail).await);
        }
    }

    /// Output of a command, from `offset` on.
    pub(super) async fn output(&self, key: &Key, offset: u64, data: Bytes) {
        if !self.silent(key) {
            lost_word(self.reporter.bytes(&key.sent, offset, data).await);
        }
    }

    /// Drops the memory of the core before and writes `mark` down, unless a newer one came.
    async fn remember(self: Arc<Self>, mark: Mark) {
        let _turn = self.marking.lock().await;
        let newest = || *lock(&self.wanted) == mark.as_bytes();
        if !newest() {
            return;
        }
        self.reach(State::Away).await;
        let mut wait = FIRST_WAIT;
        let mut said = false;
        let cleaned = loop {
            match self.answered(|| self.computer.forsake()).await {
                Ok(None) => break Ok(()),
                // Not ready while something of the core before may run.
                Ok(Some(left)) => {
                    if !std::mem::replace(&mut said, true) {
                        crate::log::line(format_args!(
                            "adam-mica: the computer is not ready, what ran before cannot be ended: {left}"
                        ));
                    }
                    pause(&mut wait).await;
                }
                Err(error) => break Err(error),
            }
            if self.dead() || !newest() {
                return;
            }
        };
        let written = match cleaned {
            Ok(()) => {
                lock(&self.live).clear();
                lock(&self.left).clear();
                lock(&self.stops).clear();
                lock(&self.erased).clear();
                self.answered(|| self.computer.keep_core_mark(mark.as_bytes()))
                    .await
            }
            Err(error) => Err(error),
        };
        drop(self.internal.send(Internal::Marked(mark, written)));
    }

    async fn reach(&self, state: State) {
        let early = state == State::Ready && self.cleaning.load(Ordering::SeqCst);
        if !self.dead() && !early {
            // Refused while the core has not answered the registration, which says it is ready.
            drop(self.reporter.state(&[COMMAND, FILES], state).await);
        }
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
            shared.reach(State::Away).await;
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
            match look(&self.settings).await {
                Ok(found) => {
                    drop(self.internal.send(Internal::Back(found)));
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
            None => Report::NotStarted(Why::Unspecified, String::new()),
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
            // The core that sent it hears no more of it.
            Ok(Started::Forgotten) => Report::NotStarted(Why::Unspecified, String::new()),
            Err(command::Error::Invalid(why)) => report::invalid(why),
            Err(command::Error::Changed) => {
                self.over(&key, true);
                return self.changed();
            }
            // Refused as it is: the same again would be refused again.
            Err(command::Error::Api(ApiError::Problem {
                status: 400,
                detail,
                ..
            })) => report::invalid(&detail),
            Err(command::Error::Api(error)) => {
                // The supervisor may have been started: the question settles it.
                self.lost(&error);
                let open = self.ask(&key).await;
                self.until_back().await;
                match open {
                    Ok(Open::Running | Open::Ended(_)) => return self.watch(follow),
                    Ok(Open::NotStarted) => self.never(&key),
                    Ok(Open::Unknown) => Report::Ended(report::uncertain("nobody saw it start")),
                    Err(command::Error::Changed) => return self.over(&key, true),
                    Err(error) => Report::Ended(report::uncertain(&error.to_string())),
                }
            }
        };
        self.over(&key, report.is_uncertain());
        self.report(&key, report).await;
    }

    /// Answers what the core asks about a command, and follows it when it runs. One that the
    /// computer has no folder of never starts from then on.
    async fn open_start(self: Arc<Self>, key: Key, output_from: u64) {
        // The core waits only so long for an answer, and an away computer gives none for now.
        if self.away() {
            self.running(&key, Bytes::new()).await;
        }
        let report = match self.ask(&key).await {
            Ok(Open::NotStarted) => self.never(&key),
            Ok(Open::Running) => match self.computer.output_path(sending(&key)) {
                Ok(output_path) => {
                    self.runs(&key);
                    let running = StartRunning { output_path };
                    self.running(&key, running.encode_to_vec().into()).await;
                    return self.watch(Watch::Add {
                        key,
                        from: output_from,
                        told_running: true,
                    });
                }
                Err(error) => Report::Ended(report::uncertain(&error.to_string())),
            },
            Ok(Open::Ended(outcome)) => {
                self.watch(Watch::Reported(key.clone()));
                Report::Ended(report::of_command(outcome))
            }
            Err(command::Error::Changed) => return self.over(&key, true),
            Ok(Open::Unknown) | Err(_) => {
                Report::Ended(report::uncertain("nobody can tell what became of it"))
            }
        };
        self.over(&key, report.is_uncertain());
        self.report(&key, report).await;
    }

    /// Every action on the command device but `start`, and every action on files: one end.
    async fn act(self: Arc<Self>, key: Key, work: Doing) {
        let report = match work {
            Doing::Signal(arguments) => self.signal(&key, &arguments).await,
            Doing::File(action, arguments) => self.file(&key, &action, &arguments).await,
            Doing::Write(write, content) => self.write(&key, &write, content).await,
        };
        lock(&self.acting).remove(&key);
        self.report(&key, report).await;
    }

    /// The end of an action of which the computer gave no answer.
    fn unanswered(self: &Arc<Self>, outcome: Outcome, error: &ApiError) -> Report {
        self.lost(error);
        let late = !matches!(error, ApiError::Broken(_));
        Report::Ended(report::unanswered(outcome, late, &error.to_string()))
    }

    async fn signal(self: &Arc<Self>, key: &Key, arguments: &[u8]) -> Report {
        let Ok(signal) = command_kind::Signal::decode(arguments) else {
            return report::invalid("the arguments cannot be read");
        };
        match self.computer.signal(sending(key), &signal).await {
            Ok(Ok(())) => Report::Ended(report::done(Vec::new())),
            Ok(Err(reason)) => {
                let failure = SignalFailure {
                    reason: reason.into(),
                };
                Report::Ended(report::failed(&failure, "the signal was not sent"))
            }
            Err(command::Error::Invalid(why)) => report::invalid(why),
            Err(error @ command::Error::Changed) => {
                self.changed();
                report::invalid(&error.to_string())
            }
            Err(command::Error::Api(error)) => self.unanswered(Outcome::Unknown, &error),
        }
    }

    async fn file(self: &Arc<Self>, key: &Key, action: &str, arguments: &[u8]) -> Report {
        let computer = &self.computer;
        // What changes nothing has surely failed; a removal may have happened.
        let (done, unanswered) = match action {
            "read" => match files_kind::Read::decode(arguments) {
                Ok(read) => {
                    let done = match computer.read(&read).await {
                        Ok((end, content)) => {
                            // The end says when it was cut off on the way.
                            if !content.is_empty() {
                                self.output(key, 0, content).await;
                            }
                            Ok(end.encode_to_vec())
                        }
                        Err(error) => Err(error),
                    };
                    (done, Outcome::Failed)
                }
                Err(_) => return report::invalid("the arguments cannot be read"),
            },
            "remove" => match files_kind::Remove::decode(arguments) {
                Ok(remove) => (encoded(computer.remove(&remove).await), Outcome::Unknown),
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
        self.file_end(done, unanswered)
    }

    async fn write(
        self: &Arc<Self>,
        key: &Key,
        write: &files_kind::Write,
        content: Bytes,
    ) -> Report {
        let done = self.computer.write(&key.name, write, content).await;
        self.file_end(encoded(done), Outcome::Unknown)
    }

    fn file_end(
        self: &Arc<Self>,
        done: Result<Vec<u8>, files::Error>,
        unanswered: Outcome,
    ) -> Report {
        match done {
            Ok(detail) => Report::Ended(report::done(detail)),
            Err(files::Error::Failed(failure)) => {
                let text = failure.reason().as_str_name();
                Report::Ended(report::failed(&failure, text))
            }
            Err(files::Error::Invalid(why)) => report::invalid(why),
            Err(error @ files::Error::Changing) => {
                let failure = files_kind::Failure::default();
                Report::Ended(report::failed(&failure, &error.to_string()))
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
        let unsure = match tokio::time::timeout(HALT_WITHIN, stop).await {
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
        drop(self.internal.send(Internal::Stopped(epoch, unsure)));
    }

    /// Those of a halt that may still run, as it names them. `reason` is asked about the commands, and
    /// gives none for one that surely does not run.
    fn may_run(&self, asked: &Halting, reason: impl Fn(&Key) -> Option<&'static str>) -> Unsure {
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
        let actions = commands
            .chain(others.map(|key| (key, BEGUN)))
            .map(|(key, why)| (key.sent.key().clone(), why.to_owned()))
            .collect();
        Unsure { actions }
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

    async fn forget(self: Arc<Self>, unit: String, asked: Vec<adam_sdk::key::Key>) {
        let repeat_keys: Vec<String> = asked.iter().map(ToString::to_string).collect();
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
        lock(&self.left)
            .retain(|key, _| !repeat_keys.contains(&key.name) || left.contains(&key.name));
        for key in &repeat_keys {
            if let Err(error) = self.computer.forget_write(key).await {
                crate::log::line(format_args!(
                    "adam-mica: what a write left could not be removed: {error}"
                ));
                return;
            }
        }
        if !self.dead() {
            lost_word(self.reporter.forgotten(&unit, &asked).await);
        }
    }
}

impl Shared {
    /// Ends and removes all there is of a forgotten conversation. Until then a halt names what may run.
    async fn erase(self: Arc<Self>, unit: String, origin: Origin) {
        let key_prefix = origin.as_prefix().to_owned();
        // An action on files that has begun goes on, and may leave a temporary file.
        while lock(&self.acting)
            .iter()
            .any(|key| key.name.starts_with(&key_prefix))
        {
            tokio::time::sleep(ACTING_LOOK).await;
        }
        let why = match self.answered(|| self.computer.erase(&key_prefix)).await {
            Ok(true) => {
                let kept = |key: &Key| !key.name.starts_with(&key_prefix);
                lock(&self.live).retain(|key, _| kept(key));
                lock(&self.left).retain(|key, _| kept(key));
                lock(&self.stops).retain(|key, _| kept(key));
                if !self.dead() {
                    lost_word(self.reporter.erased(&unit, &origin).await);
                }
                return;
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
        key: &key.name,
        number: key.sent.number(),
    }
}

/// A word that did not go means that the core is lost, which the loop hears of.
fn lost_word(told: Result<(), SessionError>) {
    if let Err(error) = told {
        crate::log::line(format_args!("adam-mica: the core was not told: {error}"));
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

/// What an action other than a `start` does.
enum Doing {
    Signal(Bytes),
    File(String, Bytes),
    Write(files_kind::Write, Bytes),
}

/// A write whose content is not whole yet.
struct Writing {
    write: files_kind::Write,
    before: Instant,
    content: Vec<u8>,
}

/// The registered computer.
struct Served {
    shared: Arc<Shared>,
    /// The thing's own identity.
    own: Vec<u8>,
    /// The core's mark, as far as it is written down or about to be.
    core_mark: Option<Mark>,
    /// The actions that came while the core's mark was being written: none starts before.
    held: Option<Vec<(Action, Instant)>>,
    /// The pieces of writes that are held with it, which are sent but once.
    early: Vec<Piece>,
    writing: BTreeMap<Key, Writing>,
    taken_out: bool,
}

impl Served {
    fn new(shared: Arc<Shared>, own: Vec<u8>, core_mark: Option<Mark>) -> Self {
        Self {
            shared,
            own,
            core_mark,
            held: None,
            early: Vec::new(),
            writing: BTreeMap::new(),
            taken_out: false,
        }
    }

    fn registration(&self) -> Unit {
        let computer = &self.shared.computer;
        let files = files_kind::Values {
            folder: computer.folder().to_owned(),
            max_content_bytes: files::MAX_CONTENT_BYTES,
        };
        let offer = |number, name: &str, kind: &str, values: Vec<u8>| Offer {
            number,
            name: name.to_owned(),
            kind: kind.to_owned(),
            values: values.into(),
            ..Offer::default()
        };
        let command = computer.values().encode_to_vec();
        let devices = vec![
            offer(COMMAND, "command", command_name::KIND, command),
            Offer {
                // A write takes pieces, and the whole of its content may be on the way at once.
                limits: Limits {
                    max_ahead: files::MAX_CONTENT_BYTES,
                    ..Limits::default()
                },
                ..offer(FILES, "files", files_name::KIND, files.encode_to_vec())
            },
        ];
        Unit {
            name: self.shared.unit.clone(),
            own: self.own.clone(),
            mark: self.core_mark.clone(),
            reach: Reach::Elsewhere,
            devices,
        }
    }

    /// Drops what is kept of the memory of another core, then writes this one's mark down, and
    /// holds what is to start until it is there.
    fn mark(&mut self, mark: Mark) {
        if self.core_mark.as_ref() == Some(&mark) {
            return;
        }
        self.core_mark = Some(mark.clone());
        // What waited is of the core before, which hears no more of it.
        self.held = Some(Vec::new());
        self.early.clear();
        self.writing.clear();
        self.shared.cleaning.store(true, Ordering::SeqCst);
        *lock(&self.shared.wanted) = mark.as_bytes().to_vec();
        tokio::spawn(Arc::clone(&self.shared).remember(mark));
    }

    fn marked(
        &mut self,
        mark: &Mark,
        written: Result<(), command::Error>,
    ) -> Result<(), PluginError> {
        // A newer mark is on its way.
        if self.core_mark.as_ref() != Some(mark) {
            return Ok(());
        }
        match written {
            Ok(()) => {
                self.shared.cleaning.store(false, Ordering::SeqCst);
                if !self.shared.away() {
                    let shared = Arc::clone(&self.shared);
                    tokio::spawn(async move { shared.reach(State::Ready).await });
                }
                for (action, before) in self.held.take().into_iter().flatten() {
                    if Instant::now() > before {
                        let late = Report::NotStarted(Why::Unspecified, String::new());
                        self.say(Key::of(&action.sending), late);
                    } else {
                        self.take(action, before);
                    }
                }
                for piece in std::mem::take(&mut self.early) {
                    self.piece(piece);
                }
                Ok(())
            }
            // Another computer, which is registered as what it is.
            Err(command::Error::Changed) => Ok(()),
            Err(error) => Err(PluginError::Mark(error)),
        }
    }

    /// Takes an action, which starts at once unless the core's mark is not written down yet.
    fn take(&mut self, action: Action, before: Instant) {
        if let Some(held) = &mut self.held {
            return held.push((action, before));
        }
        let key = Key::of(&action.sending);
        match (action.device, action.action.as_str()) {
            (COMMAND, command_name::START) => match command_kind::Start::decode(action.arguments) {
                Ok(start) => {
                    lock(&self.shared.live).entry(key.clone()).or_insert(false);
                    tokio::spawn(Arc::clone(&self.shared).start(key, start));
                }
                Err(_) => self.say(key, report::invalid("the arguments cannot be read")),
            },
            (COMMAND, command_name::SIGNAL) => self.begin(key, Doing::Signal(action.arguments)),
            (FILES, "write") => match files_kind::Write::decode(action.arguments) {
                Ok(write) => {
                    let writing = Writing {
                        write,
                        before,
                        content: Vec::new(),
                    };
                    self.writing.insert(key, writing);
                }
                Err(_) => self.say(key, report::invalid("the arguments cannot be read")),
            },
            (FILES, _) => self.begin(key, Doing::File(action.action, action.arguments)),
            _ => self.say(key, report::invalid("there is no such action")),
        }
    }

    fn begin(&mut self, key: Key, work: Doing) {
        lock(&self.shared.acting).insert(key.clone());
        tokio::spawn(Arc::clone(&self.shared).act(key, work));
    }

    fn say(&self, key: Key, report: Report) {
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move { shared.report(&key, report).await });
    }

    /// Takes a piece of the content of a write, which is done after its last one.
    fn piece(&mut self, piece: Piece) {
        let key = Key::of(&piece.sending);
        let Some(writing) = self.writing.get_mut(&key) else {
            let mut held = self.held.iter().flatten();
            if held.any(|(held, _)| Key::of(&held.sending) == key) {
                self.early.push(piece);
            }
            return;
        };
        let whole = writing.content.len() as u64;
        // What the core has not heard of as applied comes again after it asked.
        let again = whole.saturating_sub(piece.position);
        let new = piece
            .data
            .get(usize::try_from(again).unwrap_or(usize::MAX)..);
        let new = new.unwrap_or_default();
        let most = files::MAX_CONTENT_BYTES;
        let fits = piece.position <= whole && whole + new.len() as u64 <= most;
        if fits {
            writing.content.extend_from_slice(new);
        }
        let reporter = self.shared.reporter.clone();
        let next = piece.next_position;
        let sent = piece.sending;
        tokio::spawn(async move {
            // Makes room for the next piece.
            lost_word(reporter.reached(&sent, next).await);
        });
        if fits && !piece.last {
            return;
        }
        let Some(writing) = self.writing.remove(&key) else {
            return;
        };
        if !fits {
            let failure = files_kind::Failure {
                reason: files_kind::FailureReason::TooLarge.into(),
                ..files_kind::Failure::default()
            };
            let text = format!("the content is not at most {most} bytes in order");
            self.say(key, Report::Ended(report::failed(&failure, &text)));
        } else if Instant::now() > writing.before {
            self.say(key, Report::NotStarted(Why::Unspecified, String::new()));
        } else {
            self.begin(key, Doing::Write(writing.write, writing.content.into()));
        }
    }

    /// Ends every action that waits, here for the mark or for its content, and that `of` names.
    /// `why` is `None` where it is only let go.
    fn let_go(&mut self, why: Option<Stop>, of: impl Fn(&Key) -> bool) {
        let end = || match why {
            Some(why) => Report::Ended(report::stopped(why, Vec::new())),
            None => Report::NotStarted(Why::Unspecified, String::new()),
        };
        let mut gone = Vec::new();
        self.writing.retain(|key, _| {
            let stays = !of(key);
            if !stays {
                gone.push(key.clone());
            }
            stays
        });
        if let Some(held) = &mut self.held {
            held.retain(|(action, _)| {
                let key = Key::of(&action.sending);
                let stays = !of(&key);
                if !stays {
                    gone.push(key);
                }
                stays
            });
        }
        self.early.retain(|piece| !of(&Key::of(&piece.sending)));
        for key in gone {
            self.say(key, end());
        }
    }

    /// The actions that are not confirmed to have stopped, or nothing where the answer comes later, from
    /// the task that was started.
    fn halt(&mut self, epoch: u64) -> Option<Unsure> {
        self.let_go(Some(Stop::Halt), |_| true);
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

    /// Lets go what has not started. What runs goes on. Whether the answer to `epoch` comes later,
    /// from the task that was started.
    fn release(&mut self, epoch: Option<u64>) -> bool {
        self.let_go(None, |_| true);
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
        let Some(epoch) = epoch else {
            return false;
        };
        if self.shared.away() {
            return false;
        }
        let internal = self.shared.internal.clone();
        tokio::spawn(async move {
            // It goes on by itself when it takes longer.
            drop(tokio::time::timeout(HALT_WITHIN, settled).await);
            drop(internal.send(Internal::Stopped(epoch, Unsure::default())));
        });
        true
    }

    fn event(&mut self, event: Event) {
        match event {
            // A loss of the core stops nothing that runs: `Lost` says what to let go.
            Event::Stop {
                why: Why::SenderGone,
                ..
            } => {}
            Event::Stop { sending, why } => {
                let why = match why {
                    Why::Halt => Stop::Halt,
                    _ => Stop::Cancel,
                };
                self.stop(Key::of(&sending), why);
            }
            Event::Lost { .. } => {
                self.release(None);
            }
            Event::Piece(piece) => self.piece(piece),
            Event::Ask {
                sending,
                device,
                action,
                output_from,
            } => self.asked(Key::of(&sending), device, &action, output_from),
            Event::Forget { unit, keys } => self.forget(unit, keys),
            Event::Erase { unit, origin } => self.erase(unit, origin),
            Event::TakenOut { .. } => {
                self.taken_out = true;
                // One that is away is looked at already.
                if !self.shared.away() {
                    tokio::spawn(Arc::clone(&self.shared).check());
                }
            }
            Event::Refused { reason, .. } => crate::log::line(format_args!(
                "adam-mica: the core refused the computer: {reason}"
            )),
            _ => {}
        }
    }

    /// Answers what the core asks about a sending. What this process has in hand goes on. Of what
    /// it never had, a process before it may have had it: the computer's folders say.
    fn asked(&mut self, key: Key, device: u32, action: &str, from: u64) {
        let held = self.held.iter().flatten();
        let waits = self.writing.contains_key(&key)
            || held
                .into_iter()
                .any(|(held, _)| Key::of(&held.sending) == key)
            || lock(&self.shared.acting).contains(&key);
        let live = lock(&self.shared.live).get(&key).copied();
        let shared = Arc::clone(&self.shared);
        if waits || live == Some(false) {
            tokio::spawn(async move { shared.running(&key, Bytes::new()).await });
        } else if device != COMMAND {
            // Nothing is kept of an action on files, so nobody can tell of one from before.
            let unknown = report::uncertain("nobody can tell what became of it");
            self.say(key, Report::Ended(unknown));
        } else if live == Some(true) {
            self.shared.watch(Watch::Again {
                key: key.clone(),
                from,
            });
            let output_path = shared.computer.output_path(sending(&key));
            tokio::spawn(async move {
                let detail = output_path.map(|output_path| StartRunning { output_path });
                let detail = detail.map(|running| running.encode_to_vec().into());
                shared.running(&key, detail.unwrap_or_default()).await;
            });
        } else if action == command_name::SIGNAL {
            // The SDK keeps the end of a signal of this process, and answers with it.
            self.say(key, Report::Ended(report::uncertain("nobody saw its end")));
        } else {
            lock(&shared.live).entry(key.clone()).or_insert(false);
            tokio::spawn(shared.open_start(key, from));
        }
    }

    fn stop(&mut self, key: Key, why: Stop) {
        self.let_go(Some(why), |other| *other == key);
        if lock(&self.shared.acting).contains(&key) {
            return;
        }
        let known = lock(&self.shared.live).contains_key(&key)
            || lock(&self.shared.left).contains_key(&key);
        self.shared.set_stop(key.clone(), why);
        // One that a process before this one started is followed to its end from now on.
        if !known {
            lock(&self.shared.live).insert(key.clone(), false);
        }
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move {
            let cancel = shared.answered(|| shared.computer.cancel(sending(&key), why));
            if let Err(error) = cancel.await {
                crate::log::line(format_args!(
                    "adam-mica: a command could not be cancelled: {error}"
                ));
            }
            if !known {
                shared.open_start(key, 0).await;
            }
        });
    }

    fn forget(&mut self, unit: String, keys: Vec<adam_sdk::key::Key>) {
        let names: Vec<String> = keys.iter().map(ToString::to_string).collect();
        let kept = |key: &Key| !names.contains(&key.name);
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
        self.shared.watch(Watch::Forget(names));
        tokio::spawn(Arc::clone(&self.shared).forget(unit, keys));
    }

    fn erase(&mut self, unit: String, origin: Origin) {
        let prefix = origin.as_prefix().to_owned();
        self.writing.retain(|key, _| !key.name.starts_with(&prefix));
        let mut erased = lock(&self.shared.erased);
        if !erased.contains(&prefix) {
            erased.push(prefix.clone());
        }
        drop(erased);
        self.shared.watch(Watch::Erase(prefix));
        tokio::spawn(Arc::clone(&self.shared).erase(unit, origin));
    }

    /// The computer answers. The one that was registered is said to be reached, or registered again
    /// if the core took it out; another one is registered as what it is, and the work of the one
    /// before is let go.
    async fn back(
        &mut self,
        connection: &mut Connection,
        (mut computer, mark): Found,
    ) -> Result<(), SessionError> {
        if computer.mark() == self.shared.computer.mark() {
            self.shared.changed.store(false, Ordering::SeqCst);
            if std::mem::take(&mut self.taken_out) {
                connection.register(self.registration()).await?;
            } else {
                self.shared.reach(State::Ready).await;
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
            *computer,
            Arc::clone(&old.settings),
            &old.unit,
            old.reporter.clone(),
            old.internal.clone(),
        );
        // Another memory says nothing of the processes: a command can write the mark, and a halt
        // still has to reach those that run.
        let mut left = std::mem::take(&mut *lock(&old.left));
        left.extend(lock(&old.live).keys().map(|key| (key.clone(), true)));
        *lock(&shared.left) = left;
        self.shared = shared;
        self.core_mark = mark;
        self.held = None;
        self.early.clear();
        self.writing.clear();
        self.taken_out = false;
        connection.register(self.registration()).await
    }
}
