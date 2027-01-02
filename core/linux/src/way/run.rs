//! The loop: one thread that gives the deciding part the words, the news of the disk and the time, and carries out
//! what it says, in its order. `Alive` comes from this loop, so a loop that hangs says none.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adam_contract::body::v1beta1::Spec;
use adam_contract::core::v1beta1::ProcessEnd;
use adam_core_decide::{
    ActionId, Core, Event, InputWhat, Kind, LinkId, Lost, NotTaken, Now, Out, Part, Record,
    Settings, Taken, Ticket,
};
use adam_link::Reach;
use prost::Message as _;
use tokio::sync::{oneshot, watch};

use super::queue::{Configure, Forget, Inbox, Input, Local, NotForgotten, Outbox, Refused};
use super::socket::{self, PartSockets};
use crate::parts::log;
use crate::store::{Asked, Forgetting, Found, Keep, Room, Store, StoreError};

/// How often the deciding part is told the time.
const TICK: Duration = Duration::from_millis(20);
/// How often it is tried to take again the room that a full disk had the core give up.
const RECLAIM_EVERY: Duration = Duration::from_secs(1);
/// A tick that comes this late follows a time in which the core did not run.
const STALL: Duration = Duration::from_secs(1);
/// The largest word and event that the core takes.
const MOST_WORD: u32 = 1 << 20;
const MOST_EVENT: u32 = 8 << 20;
/// Most urgent things that are heard between two writes.
const HEARD_BETWEEN_WRITES: usize = 16;
/// How many bytes of pieces are held of each part that are not applied yet.
const ROOM_FOR_PIECES: u32 = 1 << 20;
/// Most parts of a spec, which is how many can read one device.
const MOST_PARTS: u32 = 64;
/// Most events that are read for one who asks.
const EVENTS_AT_ONCE: u32 = 16;
/// With this much left to do, no more words are heard until the disk has caught up: they wait where they are,
/// which holds back who sends them. What who runs the core wants is still done.
const MOST_TODO: usize = 1024;
/// Most events of actions that wait for a full disk. Of more, the oldest are lost.
const MOST_HAPPENED: usize = 1024;
/// And at most so many bytes of what their actions carry.
const MOST_HAPPENED_BYTES: usize = 4 << 20;

/// What the loop sees that is not for a way.
#[derive(Debug, PartialEq, Eq)]
pub enum Seen {
    /// A part that remembers says what it does.
    Doing {
        /// Which.
        link: LinkId,
        /// It works on a task.
        busy: bool,
        /// What it shows of it, in the form of the body contract.
        activity: Vec<u8>,
    },
    /// A part asks for a unit that is registered only when who runs the core allows it. The answer goes in by
    /// [`Core::may_register`]; without one the deciding part refuses.
    MayRegister {
        /// Names the question.
        question: u64,
        /// Who asks.
        link: LinkId,
        /// Name of the unit in the body.
        unit: String,
        /// Where the part says that the unit can act.
        reach: Reach,
    },
    /// A session of a part has begun, anew where there was one, or is over.
    Session {
        /// Whose.
        link: LinkId,
        /// There is one now.
        up: bool,
    },
    /// The way of a part is closed, whether or not it ever had a session.
    Closed {
        /// Whose.
        link: LinkId,
    },
    /// A device side has answered a halt or a release, and could not make sure of these.
    Stopped {
        /// Who answered.
        link: LinkId,
        /// Actions.
        unsure: Vec<ActionId>,
        /// Numbers of devices.
        unsure_devices: Vec<u32>,
    },
    /// The session of a part is over.
    Lost {
        /// Whose.
        link: LinkId,
        /// Why.
        why: Lost,
    },
}

/// Is told whether a write was done.
type Done = Box<dyn FnOnce(bool) + Send>;

/// The spec in force.
#[derive(Clone, Debug)]
pub struct Configured {
    /// One more with each.
    pub revision: u64,
    /// As it was given.
    pub spec: Arc<[u8]>,
}

/// From where the loop is spoken to, from any thread.
#[derive(Clone)]
pub struct Remote {
    inbox: Arc<Inbox>,
    links: Arc<AtomicU32>,
    configured: watch::Receiver<Option<Configured>>,
    last_event: watch::Receiver<u64>,
    /// When the launcher was last heard. None: there is none, or it is gone.
    launcher: Arc<Mutex<Option<Instant>>>,
    /// Room that is set aside is given up.
    disk_full: Arc<AtomicBool>,
    /// How each part has run, by its name.
    parts: Arc<Mutex<BTreeMap<String, Ran>>>,
}

/// How a part has run since the core started.
#[derive(Clone, Debug, Default)]
pub struct Ran {
    /// It has a session.
    pub is_running: bool,
    /// How often a way to it was made.
    pub starts: u32,
    /// How its last process ended, where one did and none was started since.
    pub end: Option<ProcessEnd>,
    /// Why it was ended or could not start last, in one sentence of the core or the launcher.
    pub reason: String,
}

/// A launcher from which nothing came for this long does not answer.
const LAUNCHER_ANSWERS_WITHIN: Duration = Duration::from_secs(30);

impl Remote {
    /// Notes that the launcher was heard now, or with `false` that it is gone.
    pub fn launcher_heard(&self, is_there: bool) {
        let mut heard = self.launcher.lock().unwrap_or_else(PoisonError::into_inner);
        *heard = is_there.then(Instant::now);
    }

    /// Whether nothing new is taken for want of room.
    #[must_use]
    pub fn disk_full(&self) -> bool {
        self.disk_full.load(Ordering::Relaxed)
    }

    /// Whether the launcher answers.
    #[must_use]
    pub fn launcher_answers(&self) -> bool {
        let heard = self.launcher.lock().unwrap_or_else(PoisonError::into_inner);
        heard.is_some_and(|at| at.elapsed() < LAUNCHER_ANSWERS_WITHIN)
    }

    /// Changes what is known of how the part of this name has run.
    pub(crate) fn part_ran(&self, part: &str, change: impl FnOnce(&mut Ran)) {
        let mut parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
        change(parts.entry(part.to_owned()).or_default());
    }

    /// How the part of this name has run.
    #[must_use]
    pub fn ran(&self, part: &str) -> Ran {
        let parts = self.parts.lock().unwrap_or_else(PoisonError::into_inner);
        parts.get(part).cloned().unwrap_or_default()
    }

    fn open(&self, part: Part) -> (LinkId, Arc<Outbox>) {
        let link = self.links.fetch_add(1, Ordering::Relaxed);
        let out = Arc::new(Outbox::default());
        let open = Input::Open {
            link,
            part,
            out: out.clone(),
        };
        self.inbox.put(false, open);
        (link, out)
    }

    /// Makes the way to a part that runs in this program. It is closed when it is dropped.
    #[must_use]
    pub fn local(&self, part: Part) -> Local {
        let (link, out) = self.open(part);
        Local {
            link,
            inbox: self.inbox.clone(),
            out,
        }
    }

    /// Makes the socket way to a part. Its ends go to that part and to nobody else.
    ///
    /// # Errors
    ///
    /// When the sockets cannot be made.
    pub fn sockets(&self, part: Part) -> io::Result<(LinkId, PartSockets)> {
        let (link, out) = self.open(part);
        let sockets = socket::attach(link, MOST_WORD as usize, &self.inbox, &out);
        if sockets.is_err() {
            self.close(link);
        }
        Ok((link, sockets?))
    }

    /// Closes the way that has this number. Nothing more comes over it or goes.
    pub fn close(&self, link: LinkId) {
        self.inbox.put(false, Input::Closed { link });
    }

    /// Has the loop call this with the deciding part, before the words that wait when it is urgent.
    pub fn call(&self, urgent: bool, what: impl FnOnce(&mut Core) + Send + 'static) {
        self.inbox.put(urgent, Input::Call(Box::new(what)));
    }

    /// Has the loop write something, and says when it is on the disk. `what` gives the ticket of the write, or none
    /// where there is nothing to write. The answer is false where it is not written and will not be; no answer
    /// comes where the loop ends first.
    pub fn write(
        &self,
        urgent: bool,
        what: impl FnOnce(&mut Core) -> Option<Ticket> + Send + 'static,
    ) -> oneshot::Receiver<bool> {
        let (done, is_done) = oneshot::channel();
        self.inbox.put(urgent, Input::Write(Box::new(what), done));
        is_done
    }

    /// The spec in force, and each that takes its place. None: the body was never configured.
    #[must_use]
    pub fn configured(&self) -> watch::Receiver<Option<Configured>> {
        self.configured.clone()
    }

    /// Puts `spec`, which holds and brings `kinds`, in the place of revision `replaces`, 0 for any. The answer is
    /// its revision, once it is on the disk. No answer: the loop ends.
    pub fn configure(
        &self,
        spec: Vec<u8>,
        replaces: u64,
        kinds: Vec<Kind>,
        keep: Keep,
    ) -> oneshot::Receiver<Result<u64, Refused>> {
        let (answer, is_answered) = oneshot::channel();
        let configure = Configure {
            spec,
            replaces,
            kinds,
            keep,
            answer,
        };
        self.inbox.put(false, Input::Configure(configure));
        is_answered
    }

    /// The number of the newest event, and each that follows.
    #[must_use]
    pub fn last_event(&self) -> watch::Receiver<u64> {
        self.last_event.clone()
    }

    /// The events after `after`, a few at a time. No answer: the loop ends.
    pub fn events(&self, after: u64) -> oneshot::Receiver<Found> {
        let (answer, is_answered) = oneshot::channel();
        self.inbox.put(false, Input::Events { after, answer });
        is_answered
    }

    /// Hands the deciding part something for a part to take in. The answer is its number among the inputs of the
    /// part, once it is on the disk; `Full` also when the disk is. No answer: the loop ends.
    pub fn take(
        &self,
        urgent: bool,
        what: impl FnOnce(&mut Core) -> Result<Taken, NotTaken> + Send + 'static,
    ) -> oneshot::Receiver<Result<u64, NotTaken>> {
        let (answer, is_answered) = oneshot::channel();
        self.inbox.put(urgent, Input::Take(Box::new(what), answer));
        is_answered
    }

    /// Forgets the conversation of a brain, unless the call with this key did before. `asked` is the brain as the
    /// call names it, and `named` the one of the spec in force that is meant by it, if there is one. The answer
    /// is the units that have not deleted what they kept of it, once the core's disk holds nothing of it and
    /// every unit that is reached has answered, or after 10 s. No answer: the loop ends.
    pub fn forget(
        &self,
        key: String,
        asked: String,
        named: Option<String>,
    ) -> oneshot::Receiver<Result<Vec<String>, NotForgotten>> {
        let (answer, is_answered) = oneshot::channel();
        let forget = Forget {
            key,
            asked,
            named,
            answer,
        };
        self.inbox.put(false, Input::Forget(forget));
        is_answered
    }

    /// Ends the loop.
    pub fn end(&self) {
        self.inbox.put(true, Input::End);
    }
}

/// How long a call that forgets waits for the units that are reached.
const FORGET_WAITS: Duration = Duration::from_secs(10);

/// A call that forgets and is not answered.
struct Waiting {
    key: String,
    asked: String,
    /// The brain that is meant.
    brain: String,
    /// Of what it takes out of use.
    origin: u64,
    /// None: the write that takes it out of use is not done.
    until: Option<Instant>,
    answers: Vec<oneshot::Sender<Result<Vec<String>, NotForgotten>>>,
}

/// The deciding part with its store and its ways.
pub struct Run {
    core: Core,
    store: Store,
    remote: Remote,
    out: BTreeMap<LinkId, Arc<Outbox>>,
    started: Instant,
    /// What is left to do of what the deciding part has said, in its order.
    todo: VecDeque<Out>,
    /// Who waits for a write.
    waiting: BTreeMap<Ticket, Vec<Done>>,
    /// Names this run.
    id: u64,
    ended: bool,
    configured: watch::Sender<Option<Configured>>,
    last_event: watch::Sender<u64>,
    /// What happened to actions and is not on the disk yet.
    happened: Vec<Event>,
    /// The session of each way as [`Run::run`] has last told it.
    sessions: BTreeMap<LinkId, u32>,
    /// The session of each way that the log has said.
    attached: BTreeMap<LinkId, u32>,
    /// The ways that were closed and are not told yet.
    closed: Vec<LinkId>,
    /// The names of the parts by their ways, for the log.
    names: BTreeMap<LinkId, String>,
    /// The store broke outside a record's write.
    broken: Option<StoreError>,
    /// The calls that wait until what they forget is gone.
    forgetting: Vec<Waiting>,
    /// Something that is out of use may be left on the disk.
    is_wiping: bool,
}

/// However the loop ends, no way stays open and nobody waits for it.
impl Drop for Run {
    fn drop(&mut self) {
        self.remote.inbox.close();
        self.out.values().for_each(|out| out.close());
    }
}

impl Run {
    /// Opens the store of the body in `folder` and begins from it. `kinds` gives the ones that the body brings,
    /// from the spec in force.
    ///
    /// # Errors
    ///
    /// When the store cannot be read, or `kinds` cannot read the spec.
    pub fn open(
        folder: &Path,
        kinds: impl FnOnce(Option<&[u8]>) -> Result<Vec<Kind>, String>,
    ) -> Result<Self, StoreError> {
        let (mut store, records) = Store::open(folder, Room::default())?;
        // What a core that died on the way left of forgotten conversations goes now.
        match store.wipe() {
            Ok(()) | Err(StoreError::Full) => {}
            Err(broken) => return Err(broken),
        }
        let stored = store.spec()?;
        let kinds =
            kinds(stored.as_ref().map(|(_, spec)| spec.as_slice())).map_err(StoreError::Broken)?;
        let stored = stored.map(|(revision, spec)| Configured {
            revision,
            spec: spec.into(),
        });
        let spec = stored
            .as_ref()
            .and_then(|stored| Spec::decode(&*stored.spec).ok());
        let (configured, is_configured) = watch::channel(stored);
        let (last_event, is_last_event) = watch::channel(store.last_event()?);
        let started = Instant::now();
        let id = random_bits();
        let settings = Settings {
            run: id,
            max_word: MOST_WORD,
            max_event: MOST_EVENT,
            room: ROOM_FOR_PIECES,
            readers: MOST_PARTS,
        };
        let now = now(started);
        let mut core = Core::new(settings, kinds, Box::new(random_bits), now, records);
        // The core may have ended between the spec and what follows from it.
        if let Some(spec) = &spec {
            core.keep_parts(&named(spec));
        }
        let remote = Remote {
            inbox: Arc::new(Inbox::default()),
            links: Arc::new(AtomicU32::new(1)),
            configured: is_configured,
            last_event: is_last_event,
            launcher: Arc::default(),
            disk_full: Arc::new(AtomicBool::new(store.is_full())),
            parts: Arc::default(),
        };
        Ok(Self {
            core,
            store,
            remote,
            out: BTreeMap::new(),
            started,
            todo: VecDeque::new(),
            waiting: BTreeMap::new(),
            id,
            ended: false,
            configured,
            last_event,
            happened: Vec::new(),
            sessions: BTreeMap::new(),
            attached: BTreeMap::new(),
            closed: Vec::new(),
            names: BTreeMap::new(),
            broken: None,
            forgetting: Vec::new(),
            is_wiping: false,
        })
    }

    /// Names this run: another one each time.
    #[must_use]
    pub fn id(&self) -> u64 {
        self.id
    }

    /// From where the loop is spoken to.
    #[must_use]
    pub fn remote(&self) -> Remote {
        self.remote.clone()
    }

    /// Runs until [`Remote::end`]. `seen` is called inside the loop: what waits in it stops the core.
    ///
    /// # Errors
    ///
    /// When the store breaks. The body stops then.
    pub fn run(mut self, mut seen: impl FnMut(Seen)) -> Result<(), StoreError> {
        let mut tick_at = Instant::now();
        let mut told_us = now(self.started).us;
        let mut reclaim_at = Instant::now();
        loop {
            if let Some(broken) = self.broken.take() {
                return Err(broken);
            }
            self.tell_ways(&mut seen);
            self.answer_forgetting()?;
            if !self.ended && Instant::now() >= tick_at {
                self.hear_what_waits();
                // One time for both: a stop after it is read is seen at the next tick.
                let time = now(self.started);
                let since_told = Duration::from_micros(time.us.saturating_sub(told_us));
                if since_told >= TICK + STALL {
                    self.core.did_not_run(micros(since_told - TICK), time);
                }
                self.core.tick(time);
                told_us = time.us;
                self.gather();
                if self.store.is_full() && Instant::now() >= reclaim_at {
                    self.store.reclaim()?;
                    reclaim_at = Instant::now() + RECLAIM_EVERY;
                }
                let is_full = self.store.is_full();
                self.remote.disk_full.store(is_full, Ordering::Relaxed);
                tick_at = Instant::now() + TICK;
            }
            // What a forgotten conversation left goes a part at a time, and what came meanwhile is heard between.
            if self.is_wiping && !self.ended {
                self.wipe()?;
                self.hear_what_waits();
            }
            if !self.todo.is_empty() {
                // A halt that came while the disk was busy does not wait for the writes that are left.
                for _ in 0..HEARD_BETWEEN_WRITES {
                    let Some(input) = self.remote.inbox.take_urgent(self.behind()) else {
                        break;
                    };
                    self.handle(input);
                }
                // One write at a time, so that the time goes on between them.
                self.step(&mut seen)?;
                continue;
            }
            if self.ended {
                return Ok(());
            }
            let until = match self.is_wiping {
                true => Instant::now(),
                false => tick_at,
            };
            if let Some(input) = self.remote.inbox.take(until, false) {
                self.handle(input);
            }
        }
    }

    fn behind(&self) -> bool {
        self.todo.len() >= MOST_TODO
    }

    /// Hears all that waits, before the time is told: after a stall, a part that went on speaking is not taken
    /// for a silent one. Where hearing it took long too, what came meanwhile is heard as well, a few times.
    fn hear_what_waits(&mut self) {
        for _ in 0..3 {
            let began = Instant::now();
            for _ in 0..self.remote.inbox.len() {
                let Some(input) = self.remote.inbox.take(began, self.behind()) else {
                    break;
                };
                self.handle(input);
            }
            if began.elapsed() < TICK {
                break;
            }
        }
    }

    fn handle(&mut self, input: Input) {
        match input {
            Input::Open { link, part, out } => {
                self.out.insert(link, out);
                // Asked for before a spec that drops the part, it can come after it.
                if self.is_dropped(&part.name) {
                    self.close(link);
                } else {
                    self.remote.part_ran(&part.name, |ran| {
                        ran.starts += 1;
                        ran.end = None;
                        ran.reason.clear();
                    });
                    self.names.insert(link, part.name.clone());
                    self.core.opened(link, part);
                }
            }
            Input::Heard { link, said } => {
                if self.out.contains_key(&link)
                    && let Some(word) = said.read()
                {
                    self.core.heard(link, word, now(self.started));
                }
            }
            Input::Closed { link } => self.close(link),
            Input::Configure(configure) => self.configure(configure),
            Input::Events { after, answer } => match self.store.events(after, EVENTS_AT_ONCE) {
                // Who asked may have gone.
                Ok(found) => drop(answer.send(found)),
                Err(broken) => self.broken = Some(broken),
            },
            Input::Take(what, answer) => {
                // Who asked may have gone, here and below.
                match what(&mut self.core) {
                    Ok(Taken {
                        number,
                        ticket: Some(ticket),
                    }) => self.wait_for(ticket, move |written| {
                        let _ = answer.send(if written {
                            Ok(number)
                        } else {
                            Err(NotTaken::Full)
                        });
                    }),
                    done => {
                        let _ = answer.send(done.map(|taken| taken.number));
                    }
                }
            }
            Input::Call(what) => what(&mut self.core),
            Input::Write(what, done) => match what(&mut self.core) {
                Some(ticket) => self.wait_for(ticket, |written| {
                    let _ = done.send(written);
                }),
                // Who asked may have gone.
                None => drop(done.send(false)),
            },
            Input::Forget(forget) => self.forget(forget),
            Input::End => self.ended = true,
        }
        self.gather();
    }

    fn configure(&mut self, asked: Configure) {
        let in_force = self.configured.borrow().clone();
        let revision = in_force.as_ref().map_or(0, |in_force| in_force.revision);
        // Asked again for what is in force: its answer was lost.
        let done = if in_force.is_some_and(|in_force| *in_force.spec == *asked.spec) {
            Ok(revision)
        } else if asked.replaces != 0 && asked.replaces != revision {
            Err(Refused::Stale(revision))
        } else {
            let next = revision + 1;
            match self.store.set_spec(next, &asked.spec, asked.keep) {
                Ok(()) => {
                    self.core.set_kinds(asked.kinds);
                    self.take_out(&asked.spec);
                    if let Err(broken) = self.tell_events() {
                        self.broken = Some(broken);
                    }
                    self.configured.send_replace(Some(Configured {
                        revision: next,
                        spec: asked.spec.into(),
                    }));
                    Ok(next)
                }
                Err(StoreError::Full) => Err(Refused::Full),
                Err(broken) => {
                    self.broken = Some(broken);
                    return;
                }
            }
        };
        // Who asked may have gone.
        let _ = asked.answer.send(done);
    }

    /// A spec is in force and does not name `part`.
    fn is_dropped(&self, part: &str) -> bool {
        let configured = self.configured.borrow();
        let spec = configured
            .as_ref()
            .and_then(|it| Spec::decode(&*it.spec).ok());
        spec.is_some_and(|spec| !named(&spec).contains(part))
    }

    /// Takes out what is of parts that `spec` does not name.
    fn take_out(&mut self, spec: &[u8]) {
        let Ok(spec) = Spec::decode(spec) else {
            return;
        };
        let named = named(&spec);
        let dropped: Vec<LinkId> = (self.out.keys().copied())
            .filter(|link| {
                let part = self.core.part(*link);
                part.is_some_and(|part| !named.contains(part))
            })
            .collect();
        // Nothing more is heard of a part that is taken out.
        for link in dropped {
            self.close(link);
        }
        self.core.keep_parts(&named);
    }

    /// Wakes who waits for an event, when there is one more.
    fn tell_events(&self) -> Result<(), StoreError> {
        let last = self.store.last_event()?;
        self.last_event
            .send_if_modified(|told| std::mem::replace(told, last) != last);
        Ok(())
    }

    fn forget(&mut self, forget: Forget) {
        let Forget {
            key,
            asked,
            named,
            answer,
        } = forget;
        // The same call, whose write is not done yet.
        if let Some(waiting) = self.forgetting.iter_mut().find(|one| one.key == key) {
            if waiting.asked == asked {
                waiting.answers.push(answer);
            } else {
                let _ = answer.send(Err(NotForgotten::OtherBrain));
            }
            return;
        }
        match self.begin_forgetting(&key, &asked, named) {
            Ok((brain, origin, is_wiped)) => {
                self.forgetting.push(Waiting {
                    key,
                    asked,
                    brain,
                    origin,
                    until: is_wiped.then(|| Instant::now() + FORGET_WAITS),
                    answers: vec![answer],
                });
                // Also where an earlier one found no room, so that who waits for it is answered.
                self.is_wiping = true;
            }
            // Who asked may have gone.
            Err(why) => drop(answer.send(Err(why))),
        }
    }

    /// The brain that is meant, the origin of what the call takes out of use, and whether nothing of it is on the
    /// disk already.
    fn begin_forgetting(
        &mut self,
        key: &str,
        asked: &str,
        named: Option<String>,
    ) -> Result<(String, u64, bool), NotForgotten> {
        // One that the spec has left out can still have a conversation.
        let brain = if self.core.kept_of(asked).is_some() {
            Some(asked.to_owned())
        } else {
            named
        };
        match self.store.forget_asked(key, asked) {
            Ok(Asked::New) => {}
            Ok(Asked::OtherBrain) => return Err(NotForgotten::OtherBrain),
            Ok(Asked::Before { origin, is_wiped }) => {
                let brain = brain.unwrap_or_else(|| asked.to_owned());
                return Ok((brain, origin, is_wiped));
            }
            Err(broken) => {
                self.broken = Some(broken);
                return Err(NotForgotten::Full);
            }
        }
        // The disk refused the write that takes it out of use, which the core tries again: to forget once more
        // would leave what the first one took out under no call.
        if let Some((named, origin)) = self.store.expected_of(key) {
            if named != asked {
                return Err(NotForgotten::OtherBrain);
            }
            let brain = brain.unwrap_or_else(|| asked.to_owned());
            return Ok((brain, origin, false));
        }
        let brain = brain.ok_or(NotForgotten::NoBrain)?;
        let mut call = Forgetting {
            key: key.to_owned(),
            asked: asked.to_owned(),
            brain,
            origin: 0,
            last_input: 0,
        };
        let Some((origin, last_input)) = self.core.kept_of(&call.brain) else {
            let noted = self.store.nothing_to_forget(&call);
            self.held(noted)?;
            return Ok((call.brain, 0, true));
        };
        call.origin = origin;
        call.last_input = last_input;
        let brain = call.brain.clone();
        self.store.expect_forget(call);
        // It is there: its origin was just read.
        let _ = self.core.forget(&brain);
        Ok((brain, origin, false))
    }

    /// A full disk is the caller's to hear; anything else ends the loop.
    fn held(&mut self, done: Result<(), StoreError>) -> Result<(), NotForgotten> {
        done.map_err(|error| {
            if !matches!(error, StoreError::Full) {
                self.broken = Some(error);
            }
            NotForgotten::Full
        })
    }

    /// Deletes some of what is left on the disk of conversations that are out of use.
    fn wipe(&mut self) -> Result<(), StoreError> {
        match self.store.wipe_some() {
            Ok(false) => Ok(()),
            Ok(true) => {
                self.is_wiping = false;
                // A call whose record is not written yet waits on.
                for waiting in &mut self.forgetting {
                    if waiting.until.is_none() && self.store.expected_of(&waiting.key).is_none() {
                        waiting.until = Some(Instant::now() + FORGET_WAITS);
                    }
                }
                self.tell_events()
            }
            // The same call, or the next start, goes on with it.
            Err(StoreError::Full) => {
                self.is_wiping = false;
                let store = &self.store;
                refuse(&mut self.forgetting, |waiting| {
                    waiting.until.is_none() || store.is_expected(&waiting.brain)
                });
                Ok(())
            }
            Err(broken) => Err(broken),
        }
    }

    /// Answers the calls whose conversation is gone everywhere that is reached, and those that waited long enough.
    fn answer_forgetting(&mut self) -> Result<(), StoreError> {
        let mut still = Vec::new();
        for waiting in std::mem::take(&mut self.forgetting) {
            // What an earlier call took out of the same brain is gone from the disk first.
            let Some(until) = waiting
                .until
                .filter(|_| !self.store.is_expected(&waiting.brain))
            else {
                still.push(waiting);
                continue;
            };
            let left = self.store.units_left(waiting.origin)?;
            // One that is not reached cannot answer.
            if Instant::now() < until && left.iter().any(|unit| self.core.is_reached(unit)) {
                still.push(waiting);
                continue;
            }
            for answer in waiting.answers {
                let _ = answer.send(Ok(left.clone()));
            }
        }
        self.forgetting = still;
        Ok(())
    }

    /// Has `done` called when the write is done. The same thing said again waits for the same write.
    fn wait_for(&mut self, ticket: Ticket, done: impl FnOnce(bool) + Send + 'static) {
        self.waiting.entry(ticket).or_default().push(Box::new(done));
    }

    fn tell(&mut self, ticket: Ticket, written: bool) {
        for done in self.waiting.remove(&ticket).into_iter().flatten() {
            done(written);
        }
    }

    fn close(&mut self, link: LinkId) {
        if let Some(out) = self.out.remove(&link) {
            out.close();
            if let Some(name) = self.names.get(&link) {
                self.remote.part_ran(name, |ran| ran.is_running = false);
            }
            self.core.closed(link);
            self.closed.push(link);
        }
    }

    /// Tells which ways are closed, and which sessions are others than the last time.
    fn tell_ways(&mut self, seen: &mut impl FnMut(Seen)) {
        for link in std::mem::take(&mut self.closed) {
            self.sessions.remove(&link);
            self.attached.remove(&link);
            seen(Seen::Closed { link });
        }
        for &link in self.out.keys() {
            let session = self.core.session(link);
            if self.sessions.get(&link).copied().unwrap_or(0) != session {
                self.sessions.insert(link, session);
                let up = session != 0;
                if let Some(name) = self.names.get(&link) {
                    self.remote.part_ran(name, |ran| ran.is_running = up);
                }
                seen(Seen::Session { link, up });
            }
        }
    }

    /// Says in the log which parts have a session that they did not have: one can begin with what a part says, and,
    /// for a part that remembers, only when its memory is on the disk. Said as the deciding part is asked what it
    /// says, since a spec that drops the part can be heard before the ways are told of.
    fn say_attached(&mut self) {
        for &link in self.out.keys() {
            let session = self.core.session(link);
            if session != 0
                && self.attached.insert(link, session) != Some(session)
                && let Some(name) = self.names.get(&link)
            {
                log(&format!("{name} is attached"));
            }
        }
    }

    /// Takes what the deciding part says. Words go at once, in its order, so that no `Alive` and no stop waits
    /// for the disk: it says a word that needs a record only after [`Core::written`]. All else waits for its turn.
    fn gather(&mut self) {
        self.say_attached();
        loop {
            let said = self.core.take();
            if said.is_empty() {
                return;
            }
            // A way that does not read is closed after the batch, so that what closing it makes the deciding
            // part say stays behind what it has said already.
            let mut unread = Vec::new();
            for out in said {
                match out {
                    Out::Send {
                        link, lane, words, ..
                    } => {
                        if self.out.get(&link).is_some_and(|to| !to.put(lane, words)) {
                            unread.push(link);
                        }
                    }
                    // No way hands over open files, so no part has a pool.
                    Out::Memory { .. } => {}
                    other => self.todo.push_back(other),
                }
            }
            unread.into_iter().for_each(|link| self.close(link));
        }
    }

    /// Does what is next, up to and with one write.
    fn step(&mut self, seen: &mut impl FnMut(Seen)) -> Result<(), StoreError> {
        while let Some(out) = self.todo.pop_front() {
            match out {
                // Not kept: `gather` sends them.
                Out::Send { .. } | Out::Memory { .. } => {}
                Out::Doing {
                    link,
                    busy,
                    activity,
                } => seen(Seen::Doing {
                    link,
                    busy,
                    activity,
                }),
                Out::Event(event) => {
                    self.happened.push(event);
                    let mut bytes: usize = self.happened.iter().map(size).sum();
                    while self.happened.len() > MOST_HAPPENED || bytes > MOST_HAPPENED_BYTES {
                        bytes -= size(&self.happened.remove(0));
                        self.store.lose();
                    }
                }
                Out::MayRegister {
                    question,
                    link,
                    unit,
                    reach,
                } => seen(Seen::MayRegister {
                    question,
                    link,
                    unit,
                    reach,
                }),
                Out::Write { ticket, record } => {
                    match self.store.write_with(&record, &self.happened) {
                        Ok(with_events) => {
                            if with_events {
                                self.happened.clear();
                            }
                            self.tell_events()?;
                            self.core.written(ticket);
                            self.tell(ticket, true);
                            self.is_wiping |= forgets(&record).is_some();
                        }
                        Err(StoreError::Full) => {
                            // The deciding part gives up a resume and what the host says; all else that is waited
                            // for it writes again.
                            if match &record {
                                Record::Resumed(_) => true,
                                Record::Input(input) => matches!(input.what, InputWhat::Said(_)),
                                _ => false,
                            } {
                                self.tell(ticket, false);
                            }
                            // The core writes it again; whoever waits is not kept until then.
                            if let Some(origin) = forgets(&record) {
                                refuse(&mut self.forgetting, |waiting| waiting.origin == origin);
                            }
                            self.core.not_written(ticket, record);
                        }
                        Err(broken) => return Err(broken),
                    }
                    self.gather();
                    return Ok(());
                }
                Out::Stopped {
                    link,
                    unsure,
                    unsure_devices,
                } => seen(Seen::Stopped {
                    link,
                    unsure,
                    unsure_devices,
                }),
                Out::Lost { link, why } => {
                    if let Some(name) = self.names.get(&link) {
                        log(&format!("{name} is detached: {}", reason(&why)));
                        self.remote.part_ran(name, |ran| {
                            ran.is_running = false;
                            // A way that the core closes says nothing of why it did.
                            if why != Lost::Closed {
                                ran.reason = reason(&why).to_string();
                            }
                        });
                    }
                    if why == Lost::Closed {
                        self.names.remove(&link);
                    }
                    seen(Seen::Lost { link, why });
                }
            }
        }
        self.tell_happened()
    }

    /// Writes the events that no record took with it. A full disk keeps them for the next try.
    fn tell_happened(&mut self) -> Result<(), StoreError> {
        if self.happened.is_empty() {
            return Ok(());
        }
        match self.store.happened(&self.happened) {
            Ok(()) => {
                self.happened.clear();
                self.tell_events()
            }
            Err(StoreError::Full) => Ok(()),
            Err(broken) => Err(broken),
        }
    }
}

/// Answers those of the calls `of_these` that there is no room to forget.
fn refuse(forgetting: &mut Vec<Waiting>, of_these: impl Fn(&Waiting) -> bool) {
    forgetting.retain_mut(|waiting| {
        if !of_these(waiting) {
            return true;
        }
        for answer in waiting.answers.drain(..) {
            let _ = answer.send(Err(NotForgotten::Full));
        }
        false
    });
}

/// The origin of what this record takes out of use.
fn forgets(record: &Record) -> Option<u64> {
    match record {
        Record::Forget { erasure, .. } | Record::Erase(erasure) => Some(erasure.origin),
        _ => None,
    }
}

fn now(started: Instant) -> Now {
    let since_1970 = SystemTime::now().duration_since(UNIX_EPOCH);
    Now {
        us: u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX) + 1,
        unix_ns: since_1970.map_or(0, |since| {
            i64::try_from(since.as_nanos()).unwrap_or(i64::MAX)
        }),
    }
}

fn micros(time: Duration) -> u64 {
    u64::try_from(time.as_micros()).unwrap_or(u64::MAX)
}

/// The kernel's random bytes. Without them no memory can be named, and the core does not go on.
fn random_bits() -> u64 {
    match getrandom::u64() {
        Ok(bits) => bits,
        Err(error) => panic!("the system gives no random bytes: {error}"),
    }
}

/// The bytes of an event that can be many: what its action was given, or what it says at its end.
fn size(event: &Event) -> usize {
    match event {
        Event::Sent { act, .. } => act.arguments.len(),
        Event::Ended { ended, .. } => ended.detail.len(),
        _ => 0,
    }
}

/// Why a session is over, for the log. A sentence that may be the part's own is left out: it can hold what was said.
fn reason(why: &Lost) -> &'static str {
    match why {
        Lost::Silent => "nothing was heard of it",
        Lost::NoAnswer => "it did not answer in time",
        Lost::Broken(_) => "the contract was broken",
        Lost::Left => "it left or began anew",
        Lost::DoesNotFit(_) => "what it uses does not fit",
        Lost::Forgotten => "what it remembered is forgotten",
        Lost::NewKinds => "the kinds of the body are others now",
        Lost::Closed => "its way is closed",
    }
}

/// The names of the parts of `spec`.
fn named(spec: &Spec) -> BTreeSet<&str> {
    spec.plugins.iter().map(|one| one.name.as_str()).collect()
}
