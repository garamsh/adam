//! The side of a part that gives devices, in the words of the Link contract
//! (docs/architecture/link.md). What the contract asks of every such side is kept here and not
//! shown to the part: the versions, the sign of life, what was already said of an action, and the
//! refusal of one that may not start.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::command::v1beta1 as command_present;
use adam_link::word::Word as W;
use adam_link::{self as wire, Word};
use adam_sdk_old::frame::{self, Decoder};
use bytes::{Bytes, BytesMut};
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::time::{Instant, sleep_until, timeout};

use super::{Action, Event, Piece, Program, Sending, Unsure};
use crate::device::{Guard, Kind, Mark, Observation, Reach, Seen, State, Unit};
use crate::end::{End, Outcome, Why};
use crate::key::{Key, Origin};
use crate::moment::Moment;
use crate::session::SessionError;

mod kinds;

const VERSION: u32 = 1;
/// The largest word taken, in bytes.
const MAX_WORD: u32 = 1 << 20;
/// The core is lost when it was not heard of for this long.
const LOST_AFTER: Duration = Duration::from_secs(6);
const HELLO_EVERY: Duration = Duration::from_secs(1);
const WELCOME_WITHIN: Duration = Duration::from_secs(30);
/// Most keys that one `Stopped` names.
const MOST_UNSURE: usize = 8;
const MOST_UNSURE_DEVICES: usize = 64;
/// The room of a device that says none: actions that the core has not settled.
const OPEN_WHERE_NOT_SAID: u32 = 64;

/// An action's name as the contract has it.
type Id = (u64, u64);

fn key(id: Id) -> Result<Key, SessionError> {
    format!("{:x}-{:x}", id.0, id.1)
        .parse()
        .map_err(|_| SessionError::Broken("a key that is none"))
}

fn id(key: &Key) -> Result<Id, SessionError> {
    let text = key.to_string();
    let halves = text.split_once('-').and_then(|(origin, number)| {
        let origin = u64::from_str_radix(origin, 16).ok()?;
        Some((origin, u64::from_str_radix(number, 16).ok()?))
    });
    halves.ok_or(SessionError::Misuse(
        "a key that did not come over this link",
    ))
}

fn wire_key(id: Id) -> wire::Key {
    wire::Key {
        origin: id.0,
        number: id.1,
    }
}

/// At most `most` bytes of a text.
fn cut(mut text: String, most: usize) -> String {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

#[derive(Debug)]
struct Writer {
    socket: OwnedWriteHalf,
    buffer: BytesMut,
}

impl Writer {
    /// Puts a word behind those that are still to be written.
    fn push(&mut self, word: W) -> Result<(), SessionError> {
        frame::encode(&Word { word: Some(word) }, &mut self.buffer)
            .map_err(|_| SessionError::Misuse("a word too large to send"))
    }

    /// Writes what waits. A call that is dropped before it ends leaves the rest to the next one, so
    /// that no half of a word is ever followed by another.
    async fn flush(&mut self) -> Result<(), SessionError> {
        self.socket.write_all_buf(&mut self.buffer).await?;
        Ok(())
    }

    async fn send(&mut self, word: W) -> Result<(), SessionError> {
        self.push(word)?;
        self.flush().await
    }
}

#[derive(Debug)]
struct Reader {
    socket: OwnedReadHalf,
    decoder: Decoder,
}

impl Reader {
    /// The next word. A call that is dropped before it ends loses nothing.
    async fn next(&mut self) -> Result<Option<W>, SessionError> {
        loop {
            let word = self.decoder.next_message::<Word>();
            match word.map_err(|_| SessionError::Broken("a frame that holds no word"))? {
                // One that is not known is passed over.
                Some(Word { word: None }) => {}
                Some(Word { word }) => return Ok(word),
                None => {
                    if self.socket.read_buf(&mut self.decoder.buffer).await? == 0 {
                        return Ok(None);
                    }
                }
            }
        }
    }
}

#[derive(Debug)]
struct Device {
    unit: u32,
    kind: Arc<kinds::Family>,
    generation: u32,
    epoch: u32,
    max_open: u32,
    /// An action decided from what was seen up to then is stale.
    outdated_us: u64,
}

#[derive(Debug)]
struct Offered {
    name: String,
    mark: u64,
    /// Batches that wait for their `Registered`. `false`: one that only changes a state.
    waiting: VecDeque<bool>,
    /// The unit as it is offered now, to offer it again in a new session.
    offer: wire::Register,
}

/// An action that the core has not settled.
#[derive(Debug)]
struct Held {
    retry: u32,
    device: u32,
    action: String,
    stopping: bool,
    /// Its end, or that it never started, as it was said.
    over: Option<wire::report::What>,
}

#[derive(Debug)]
struct Book {
    units: BTreeMap<u32, Offered>,
    devices: HashMap<u32, Device>,
    actions: HashMap<Id, Held>,
    /// Stops of actions that have not come, with their sending.
    early: HashMap<Id, u32>,
    /// The core's clock when it was last told, and when that was.
    clock: (u64, Instant),
    max_word: usize,
    /// No session: what was to be said of one is left unsaid, and the core asks.
    away: bool,
}

impl Book {
    fn now_us(&self) -> u64 {
        let since = u64::try_from(self.clock.1.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.clock.0.saturating_add(since)
    }

    fn open_of(&self, device: u32) -> usize {
        // An action takes its room until the core settles it, over or not. One that never started
        // takes none.
        let held = self.actions.values();
        let never = |held: &Held| matches!(held.over, Some(wire::report::What::NotStarted(_)));
        held.filter(|held| held.device == device && !never(held))
            .count()
    }
}

/// What an `Act` comes to.
enum Decided {
    Nothing,
    /// A report of that sending.
    Say(u32, wire::report::What),
    Start(String),
}

fn decide(book: &mut Book, id: Id, act: &wire::Act) -> Decided {
    // A sending that was begun or refused is not begun again.
    if let Some(held) = book.actions.get(&id)
        && held.retry >= act.retry
    {
        let again = held.over.clone();
        return again.map_or(Decided::Nothing, |what| Decided::Say(held.retry, what));
    }
    let early = book.early.remove(&id) == Some(act.retry);
    let device = book.devices.get(&act.device);
    let action = device.and_then(|device| device.kind.action_name(act.r#type));
    let action = action.map(str::to_owned);
    let refused = match (device, &action) {
        _ if early => Some(wire::Why::StoppedBefore),
        (None, _) => Some(wire::Why::NoDevice),
        (_, None) => Some(wire::Why::NoType),
        (Some(device), _) if act.epoch < device.epoch => Some(wire::Why::OldEpoch),
        (Some(device), _) if act.seen_us != 0 && act.seen_us <= device.outdated_us => {
            Some(wire::Why::Stale)
        }
        _ if act.start_before_us != 0 && book.now_us() > act.start_before_us => {
            Some(wire::Why::Late)
        }
        (Some(device), _) if book.open_of(act.device) >= device.max_open as usize => {
            Some(wire::Why::Busy)
        }
        (Some(device), _) if !device.kind.whole(act.r#type, &act.arguments) => {
            Some(wire::Why::Invalid)
        }
        _ => None,
    };
    let over = refused.map(|why| {
        wire::report::What::NotStarted(wire::NotStarted {
            why: why.into(),
            text: String::new(),
        })
    });
    let action = action.unwrap_or_default();
    let held = Held {
        retry: act.retry,
        device: act.device,
        action: action.clone(),
        stopping: false,
        over: over.clone(),
    };
    book.actions.insert(id, held);
    over.map_or(Decided::Start(action), |what| Decided::Say(act.retry, what))
}

/// Says to the core what became of things.
#[derive(Clone, Debug)]
pub(super) struct Reporter {
    sure: Arc<tokio::sync::Mutex<Writer>>,
    urgent: Arc<tokio::sync::Mutex<Writer>>,
    book: Arc<Mutex<Book>>,
}

impl Reporter {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn say(&self, word: W) -> Result<(), SessionError> {
        let mut writer = self.sure.lock().await;
        if self.book().away {
            return Ok(());
        }
        writer.send(word).await
    }

    async fn say_urgent(&self, word: W) -> Result<(), SessionError> {
        self.urgent.lock().await.send(word).await
    }

    async fn report(
        &self,
        id: Id,
        retry: u32,
        what: wire::report::What,
    ) -> Result<(), SessionError> {
        self.say(W::Report(wire::Report {
            key: Some(wire_key(id)),
            retry,
            what: Some(what),
        }))
        .await
    }

    /// Keeps what ends a sending, so that it can be said again, and says it.
    async fn over(&self, sending: &Sending, what: wire::report::What) -> Result<(), SessionError> {
        let id = id(&sending.key)?;
        if let Some(held) = self.book().actions.get_mut(&id) {
            held.over = Some(what.clone());
        }
        self.report(id, sending.number, what).await
    }

    pub(super) async fn running(
        &self,
        sending: &Sending,
        detail: Bytes,
    ) -> Result<(), SessionError> {
        let running = wire::Running {
            detail: detail.into(),
            at_us: self.book().now_us(),
        };
        let what = wire::report::What::Running(running);
        self.report(id(&sending.key)?, sending.number, what).await
    }

    pub(super) async fn output(
        &self,
        sending: &Sending,
        stream: &str,
        offset: u64,
        next_offset: u64,
        data: Bytes,
    ) -> Result<(), SessionError> {
        let id = id(&sending.key)?;
        let kind = {
            let book = self.book();
            let held = book.actions.get(&id);
            let device = held.and_then(|held| book.devices.get(&held.device));
            device.map(|device| device.kind.name.clone())
        };
        // What a command prints is a message in the contract of today, and the bytes themselves here.
        let data = match (kind, stream) {
            (Some(kind), "output") if kind == adam_kinds::command::KIND.name => {
                command_present::Output::decode(data)
                    .map_err(|_| SessionError::Misuse("an output that is none"))?
                    .data
            }
            _ => data,
        };
        let count = u32::try_from(next_offset.saturating_sub(offset))
            .map_err(|_| SessionError::Misuse("a piece too large"))?;
        self.say(W::Piece(wire::Piece {
            key: Some(wire_key(id)),
            retry: sending.number,
            position: offset,
            count,
            data: data.into(),
            ..wire::Piece::default()
        }))
        .await
    }

    pub(super) async fn ended(&self, sending: &Sending, end: End) -> Result<(), SessionError> {
        let why = why(end.why);
        if why != wire::Why::Unspecified && (why as i32) < wire::Why::Kind as i32 {
            return Err(SessionError::Misuse(
                "a reason of an action that did not start",
            ));
        }
        let outcome = match end.outcome {
            Outcome::Done => wire::Outcome::Done,
            Outcome::Failed => wire::Outcome::Failed,
            Outcome::Stopped => wire::Outcome::Stopped,
            Outcome::Unknown => wire::Outcome::Unspecified,
        };
        let mut ended = wire::Ended {
            outcome: outcome.into(),
            why: why.into(),
            text: cut(end.text, 200),
            detail: end.detail.into(),
            at_us: end
                .at
                .map_or(0, |at| u64::try_from(at.ns() / 1000).unwrap_or(0)),
            reached: end.reached,
        };
        // Room for the key and the word around it.
        if ended.encoded_len() + 64 > self.book().max_word {
            ended = wire::Ended {
                text: "its end is too large to send".to_owned(),
                ..wire::Ended::default()
            };
        }
        self.over(sending, wire::report::What::Ended(ended)).await
    }

    pub(super) async fn not_started(
        &self,
        sending: &Sending,
        reason: Why,
        text: String,
    ) -> Result<(), SessionError> {
        let reason = why(reason);
        if reason as i32 >= wire::Why::Kind as i32 {
            return Err(SessionError::Misuse(
                "a reason of an action that had started",
            ));
        }
        let nothing = wire::NotStarted {
            why: reason.into(),
            text: cut(text, 200),
        };
        self.over(sending, wire::report::What::NotStarted(nothing))
            .await
    }

    pub(super) async fn reached(
        &self,
        sending: &Sending,
        position: u64,
    ) -> Result<(), SessionError> {
        let reached = wire::Reached {
            key: Some(wire_key(id(&sending.key)?)),
            retry: sending.number,
            position,
        };
        self.say(W::Reached(reached)).await
    }

    pub(super) fn outdate(&self, device: u32) -> Result<(), SessionError> {
        let mut book = self.book();
        let now = book.now_us();
        let known = book.devices.get_mut(&device);
        let known = known.ok_or(SessionError::Misuse("a device that is not registered"))?;
        known.generation = known.generation.wrapping_add(1);
        known.outdated_us = now;
        Ok(())
    }

    pub(super) async fn state(&self, devices: &[u32], state: State) -> Result<(), SessionError> {
        let state = match state {
            State::Ready => wire::DeviceState::Ready,
            State::Away => wire::DeviceState::Away,
            State::Taken => wire::DeviceState::Taken,
            State::Gone => wire::DeviceState::Gone,
            State::Halted => return Err(SessionError::Misuse("only the core halts")),
        };
        let batches = {
            let mut book = self.book();
            let mut of_unit: BTreeMap<u32, Vec<wire::Device>> = BTreeMap::new();
            for number in devices {
                let known = book.devices.get(number);
                let known = known.ok_or(SessionError::Misuse("a device that is not registered"))?;
                of_unit.entry(known.unit).or_default().push(wire::Device {
                    number: *number,
                    state: state.into(),
                    generation: known.generation,
                    ..wire::Device::default()
                });
            }
            for (number, changed) in &of_unit {
                let Some(unit) = book.units.get_mut(number) else {
                    continue;
                };
                let offered = &mut unit.offer.devices;
                for change in changed {
                    if state == wire::DeviceState::Gone {
                        offered.retain(|device| device.number != change.number);
                    } else if let Some(device) = offered
                        .iter_mut()
                        .find(|device| device.number == change.number)
                    {
                        device.state = change.state;
                        device.generation = change.generation;
                    }
                }
            }
            if state == wire::DeviceState::Gone {
                for number in devices {
                    book.devices.remove(number);
                }
            }
            let mut batches = Vec::new();
            for (number, devices) in of_unit {
                let Some(unit) = book.units.get_mut(&number) else {
                    continue;
                };
                unit.waiting.push_back(false);
                batches.push(wire::Register {
                    unit: Some(wire::Unit {
                        number,
                        name: unit.name.clone(),
                        mark: unit.mark,
                        ..wire::Unit::default()
                    }),
                    devices,
                    more: false,
                });
            }
            batches
        };
        for batch in batches {
            self.say(W::Register(batch)).await?;
        }
        Ok(())
    }

    pub(super) async fn observe(&self, observation: Observation) -> Result<(), SessionError> {
        if observation.trusted || observation.lent.is_some() {
            return Err(SessionError::Misuse(
                "a device does not say what is trusted, nor lend what it sees",
            ));
        }
        let event = {
            let book = self.book();
            let known = book.devices.get(&observation.device);
            let known = known.ok_or(SessionError::Misuse("a device that is not registered"))?;
            let stream = known.kind.stream(&observation.stream);
            wire::Event {
                device: observation.device,
                stream: stream
                    .ok_or(SessionError::Misuse("a stream that the kind does not have"))?,
                sequence: observation.sequence,
                at_us: u64::try_from(observation.happened.ns() / 1000).unwrap_or(0),
                data: observation.data.into(),
                generation: known
                    .generation
                    .max(u32::try_from(observation.generation).unwrap_or(u32::MAX)),
                ..wire::Event::default()
            }
        };
        self.say(W::Event(event)).await
    }

    /// Nothing answers a `Settle`: the core sends it again until the part is done with it.
    #[expect(
        clippy::unused_async,
        reason = "the other contract says it to the core"
    )]
    pub(super) async fn forgotten(&self, _unit: &str, _keys: &[Key]) -> Result<(), SessionError> {
        Ok(())
    }

    pub(super) async fn erased(&self, unit: &str, origin: &Origin) -> Result<(), SessionError> {
        let number = {
            let book = self.book();
            let mut units = book.units.iter();
            units.find_map(|(number, known)| (known.name == unit).then_some(*number))
        };
        let origin = origin.as_prefix().trim_end_matches('-');
        let origin = u64::from_str_radix(origin, 16)
            .map_err(|_| SessionError::Misuse("an origin that did not come over this link"))?;
        self.say(W::Erased(wire::Erased {
            unit: number.ok_or(SessionError::Misuse("a unit that is not registered"))?,
            origin,
        }))
        .await
    }
}

#[derive(Debug)]
pub(super) struct Connection {
    gives: Vec<Arc<kinds::Family>>,
    reporter: Reporter,
    sure: Reader,
    urgent: Reader,
    waiting: VecDeque<Event>,
    /// What begins a session.
    hello: wire::Hello,
    greeted: Instant,
    /// What hearing a word made this side owe the core.
    owed: VecDeque<W>,
    heard: Instant,
    said: Instant,
    /// How often the core wants to hear of this part.
    alive_every: Duration,
}

/// Which of the two sockets a word came on.
#[derive(Clone, Copy, PartialEq)]
enum Lane {
    Sure,
    Urgent,
}

fn split(stream: StdUnixStream) -> Result<(Reader, Writer), SessionError> {
    let (read, write) = UnixStream::from_std(stream)?.into_split();
    Ok((
        Reader {
            socket: read,
            decoder: Decoder::default(),
        },
        Writer {
            socket: write,
            buffer: BytesMut::new(),
        },
    ))
}

impl Connection {
    pub(super) async fn open(
        main: StdUnixStream,
        urgent: StdUnixStream,
        program: Program,
        gives: &[Kind],
    ) -> Result<Self, SessionError> {
        let gives = gives.iter().map(|kind| kinds::family(kind).map(Arc::new));
        let gives = gives.collect::<Option<_>>().ok_or(SessionError::Misuse(
            "a kind that has no form in the Link contract",
        ))?;
        let (mut sure, mut writer) = split(main)?;
        let (urgent, urgent_writer) = split(urgent)?;
        let hello = wire::Hello {
            versions: vec![VERSION],
            max_word: MAX_WORD,
            lost_after_ms: u32::try_from(LOST_AFTER.as_millis()).unwrap_or(u32::MAX),
            room: MAX_WORD,
            can: vec![wire::Addition::Flow.into(), wire::Addition::Erase.into()],
            program: cut(format!("{} {}", program.name, program.version), 48),
            ..wire::Hello::default()
        };
        let answer = timeout(WELCOME_WITHIN, async {
            loop {
                writer.send(W::Hello(hello.clone())).await?;
                if let Ok(word) = timeout(HELLO_EVERY, sure.next()).await {
                    return word;
                }
            }
        });
        let core = match answer.await.map_err(|_| SessionError::CoreLost)?? {
            Some(W::Hello(core)) => core,
            Some(W::Bye(bye)) => return Err(SessionError::Refused(bye.text)),
            Some(_) => return Err(SessionError::Broken("a word before the core's Hello")),
            None => return Err(SessionError::CoreLost),
        };
        if core.versions.first() != Some(&VERSION) {
            return Err(SessionError::Broken("a version that was not offered"));
        }
        let now = Instant::now();
        let book = Book {
            units: BTreeMap::new(),
            devices: HashMap::new(),
            actions: HashMap::new(),
            early: HashMap::new(),
            clock: (core.now_us, now),
            max_word: core.max_word as usize,
            away: false,
        };
        let alive_every = Duration::from_millis(u64::from(core.lost_after_ms.max(50)) / 4);
        Ok(Self {
            gives,
            reporter: Reporter {
                sure: Arc::new(tokio::sync::Mutex::new(writer)),
                urgent: Arc::new(tokio::sync::Mutex::new(urgent_writer)),
                book: Arc::new(Mutex::new(book)),
            },
            sure,
            urgent,
            waiting: VecDeque::new(),
            hello,
            greeted: now,
            owed: VecDeque::new(),
            heard: now,
            said: now,
            alive_every,
        })
    }

    pub(super) fn now(&self) -> Moment {
        let us = self.reporter.book().now_us();
        Moment::of(i64::try_from(us.saturating_mul(1000)).unwrap_or(i64::MAX))
    }

    pub(super) fn reporter(&self) -> Reporter {
        self.reporter.clone()
    }

    pub(super) async fn register(&mut self, unit: Unit) -> Result<(), SessionError> {
        let mark = unit.mark.as_ref().map_or(0, |mark| {
            <[u8; 8]>::try_from(mark.as_bytes()).map_or(0, u64::from_le_bytes)
        });
        let reach = match unit.reach {
            Reach::InBox => wire::Reach::InBox,
            Reach::Elsewhere => wire::Reach::Elsewhere,
            Reach::ThisMachine => wire::Reach::ThisMachine,
        };
        let register = {
            let mut book = self.reporter.book();
            let number = match book.units.iter().find(|(_, known)| known.name == unit.name) {
                Some((number, _)) => *number,
                // 0 is the number of a part that has one unit and gives it no name.
                None if unit.name.is_empty() => 0,
                None => 1 + book.units.keys().max().copied().unwrap_or(0),
            };
            let mut devices = Vec::with_capacity(unit.devices.len());
            let mut known = Vec::with_capacity(unit.devices.len());
            for offer in &unit.devices {
                let mut gives = self.gives.iter();
                let kind = gives
                    .find(|kind| kind.is(&offer.kind))
                    .ok_or(SessionError::Misuse("a kind that the part did not name"))?;
                let used = book.devices.get(&offer.number);
                if offer.number == 0
                    || known.iter().any(|(other, _)| *other == offer.number)
                    || used.is_some_and(|device| device.unit != number)
                {
                    return Err(SessionError::Misuse("a device number that is not free"));
                }
                let generation = u32::try_from(offer.generation).unwrap_or(u32::MAX);
                let max_open = match offer.limits.max_open_actions {
                    0 => OPEN_WHERE_NOT_SAID,
                    said => said,
                };
                let mut lasting = Vec::with_capacity(offer.more_lasting.len());
                for name in &offer.more_lasting {
                    let action = kind.action(name);
                    lasting.push(action.ok_or(SessionError::Misuse(
                        "an action type that the kind does not have",
                    ))?);
                }
                known.push((
                    offer.number,
                    Device {
                        unit: number,
                        kind: Arc::clone(kind),
                        generation,
                        epoch: used.map_or(0, |device| device.epoch),
                        max_open,
                        outdated_us: used.map_or(0, |device| device.outdated_us),
                    },
                ));
                devices.push(wire::Device {
                    number: offer.number,
                    name: offer.name.clone(),
                    kind: Some(kind.version()),
                    values: Some(offer.values.to_vec()),
                    limits: Some(wire::Limits {
                        watchdog_ms: u32::try_from(offer.limits.watchdog_ms).unwrap_or(u32::MAX),
                        max_open,
                        max_ahead: u32::try_from(offer.limits.max_ahead).unwrap_or(u32::MAX),
                        max_arguments: MAX_WORD / 2,
                        must_rearm: offer.limits.must_rearm,
                        lasting,
                        safe_within_ms: u32::try_from(offer.limits.safe_within_ms)
                            .unwrap_or(u32::MAX),
                        dead_within_ms: u32::try_from(offer.limits.dead_within_ms)
                            .unwrap_or(u32::MAX),
                        guard: guard(offer.limits.guard).into(),
                    }),
                    generation,
                    state: wire::DeviceState::Ready.into(),
                    epoch: 0,
                });
            }
            book.devices.retain(|_, device| device.unit != number);
            book.devices.extend(known);
            let register = wire::Register {
                unit: Some(wire::Unit {
                    number,
                    name: unit.name.clone(),
                    own: unit.own.into_bytes(),
                    mark,
                    reach: reach.into(),
                }),
                devices,
                more: false,
            };
            let offered = book.units.entry(number).or_insert_with(|| Offered {
                name: String::new(),
                mark,
                waiting: VecDeque::new(),
                offer: wire::Register::default(),
            });
            offered.name = register
                .unit
                .as_ref()
                .map_or_else(String::new, |unit| unit.name.clone());
            offered.mark = mark;
            offered.offer = register.clone();
            offered.waiting.push_back(true);
            register
        };
        self.reporter.say(W::Register(register)).await
    }

    pub(super) async fn next(&mut self) -> Result<Event, SessionError> {
        loop {
            self.pay().await?;
            if let Some(event) = self.waiting.pop_front() {
                return Ok(event);
            }
            let away = self.reporter.book().away;
            // Before the words that wait, so that many of them do not keep the sign of life back.
            if away && self.greeted.elapsed() >= HELLO_EVERY {
                self.greeted = Instant::now();
                let mut writer = self.reporter.sure.lock().await;
                writer.send(W::Hello(self.hello.clone())).await?;
            } else if !away && self.said.elapsed() >= self.alive_every {
                self.said = Instant::now();
                self.reporter.say(W::Alive(wire::Alive::default())).await?;
            }
            let again = if away {
                self.greeted + HELLO_EVERY
            } else {
                self.said + self.alive_every
            };
            let (word, lane) = tokio::select! {
                biased;
                word = self.urgent.next() => (word?, Lane::Urgent),
                word = self.sure.next() => (word?, Lane::Sure),
                () = sleep_until(again) => continue,
                () = sleep_until(self.heard + LOST_AFTER), if !away => {
                    self.let_go()?;
                    continue;
                }
            };
            self.heard = Instant::now();
            let word = word.ok_or(SessionError::CoreLost)?;
            match word {
                W::Hello(core) if away => self.rejoin(&core)?,
                W::Bye(bye) => return Err(SessionError::Refused(bye.text)),
                // The core began anew.
                W::Hello(_) => self.let_go()?,
                // Of the session that is gone.
                _ if away => {}
                word => self.hear(word, lane)?,
            }
        }
    }

    /// The session is over. Whoever asked for what runs is gone, so it stops; then a new session is
    /// asked for.
    fn let_go(&mut self) -> Result<(), SessionError> {
        let mut book = self.reporter.book();
        book.away = true;
        book.early.clear();
        for (id, held) in &mut book.actions {
            if held.over.is_none() && !held.stopping && !held.action.is_empty() {
                held.stopping = true;
                self.waiting.push_back(Event::Stop {
                    sending: Sending {
                        key: key(*id)?,
                        number: held.retry,
                    },
                    why: Why::SenderGone,
                });
            }
        }
        self.owed.clear();
        // The first one goes when the part has heard of the stops.
        self.greeted = Instant::now() - HELLO_EVERY;
        Ok(())
    }

    /// Takes up the session that the core has answered, and offers all units again.
    fn rejoin(&mut self, core: &wire::Hello) -> Result<(), SessionError> {
        if core.versions.first() != Some(&VERSION) {
            return Err(SessionError::Broken("a version that was not offered"));
        }
        self.alive_every = Duration::from_millis(u64::from(core.lost_after_ms.max(50)) / 4);
        let mut book = self.reporter.book();
        book.away = false;
        book.clock = (core.now_us, Instant::now());
        book.max_word = core.max_word as usize;
        for device in book.devices.values_mut() {
            device.epoch = 0;
        }
        for unit in book.units.values_mut() {
            let mut offer = unit.offer.clone();
            if let Some(said) = &mut offer.unit {
                said.mark = unit.mark;
            }
            unit.waiting = VecDeque::from([true]);
            self.owed.push_back(W::Register(offer));
        }
        Ok(())
    }

    /// Says what is owed. Nothing of it is lost when the call is dropped.
    async fn pay(&mut self) -> Result<(), SessionError> {
        if self.owed.is_empty() {
            return Ok(());
        }
        let mut writer = self.reporter.sure.lock().await;
        while let Some(word) = self.owed.pop_front() {
            writer.push(word)?;
        }
        writer.flush().await
    }

    fn report_later(&mut self, id: Id, retry: u32, what: wire::report::What) {
        self.owed.push_back(W::Report(wire::Report {
            key: Some(wire_key(id)),
            retry,
            what: Some(what),
        }));
    }

    fn hear(&mut self, word: W, lane: Lane) -> Result<(), SessionError> {
        match word {
            W::Alive(alive) => self.reporter.book().clock = (alive.now_us, Instant::now()),
            W::Registered(registered) => self.registered(registered)?,
            W::Act(act) => self.act(act)?,
            W::Piece(piece) => {
                let Some(name) = piece.key else {
                    return Ok(());
                };
                let id = (name.origin, name.number);
                let open = self
                    .reporter
                    .book()
                    .actions
                    .get(&id)
                    .is_some_and(|held| held.retry == piece.retry && held.over.is_none());
                if open {
                    let count = match piece.count {
                        0 => piece.data.len() as u64,
                        count => u64::from(count),
                    };
                    self.waiting.push_back(Event::Piece(Piece {
                        sending: Sending {
                            key: key(id)?,
                            number: piece.retry,
                        },
                        position: piece.position,
                        next_position: piece.position.saturating_add(count),
                        data: piece.data.into(),
                        last: piece.last,
                    }));
                }
            }
            W::Ask(ask) => self.ask(&ask)?,
            W::Settle(settle) => self.settle(&settle)?,
            W::Stop(stop) => self.stop(stop, lane)?,
            W::Erase(erase) => {
                let unit = self
                    .reporter
                    .book()
                    .units
                    .get(&erase.unit)
                    .map(|u| u.name.clone());
                if let Some(unit) = unit {
                    let origin = Origin::of(&format!("{:x}-", erase.origin));
                    self.waiting.push_back(Event::Erase { unit, origin });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn registered(&mut self, registered: wire::Registered) -> Result<(), SessionError> {
        let mut book = self.reporter.book();
        let unit = book.units.get_mut(&registered.unit);
        let unit = unit.ok_or(SessionError::Broken("a unit that was not offered"))?;
        let offered = unit.waiting.pop_front();
        let offered = offered.ok_or(SessionError::Broken("an answer to nothing"))?;
        let name = unit.name.clone();
        if !registered.taken {
            self.waiting.push_back(Event::Refused {
                unit: name,
                reason: registered.text,
            });
            return Ok(());
        }
        // Another memory than the core knows: what was kept of it is dropped.
        let lost = unit.mark != 0 && unit.mark != registered.mark;
        unit.mark = registered.mark;
        let number = registered.unit;
        let mut devices = Vec::new();
        for (device, known) in &mut book.devices {
            if known.unit == number {
                known.epoch = registered.epoch;
                devices.push(*device);
            }
        }
        if lost {
            book.actions
                .retain(|_, held| !devices.contains(&held.device));
        }
        if offered {
            let mark = Mark::from_bytes(&registered.mark.to_le_bytes())
                .map_err(|_| SessionError::Broken("a mark that is none"))?;
            self.waiting
                .push_back(Event::Registered { unit: name, mark });
        }
        Ok(())
    }

    /// Starts an action, says again what is known of it, or refuses it.
    fn act(&mut self, act: wire::Act) -> Result<(), SessionError> {
        let Some(name) = act.key else {
            return Err(SessionError::Broken("an action without a name"));
        };
        let id = (name.origin, name.number);
        let decided = decide(&mut self.reporter.book(), id, &act);
        match decided {
            Decided::Nothing => Ok(()),
            Decided::Say(retry, what) => {
                self.report_later(id, retry, what);
                Ok(())
            }
            Decided::Start(action) => {
                self.waiting.push_back(Event::Act(Action {
                    sending: Sending {
                        key: key(id)?,
                        number: act.retry,
                    },
                    device: act.device,
                    action,
                    arguments: act.arguments.into(),
                    start_before: Moment::of(
                        i64::try_from(act.start_before_us.saturating_mul(1000)).unwrap_or(i64::MAX),
                    ),
                    seen: Seen::of(act.seen_us),
                }));
                Ok(())
            }
        }
    }

    fn ask(&mut self, ask: &wire::Ask) -> Result<(), SessionError> {
        let Some(name) = ask.key else {
            return Ok(());
        };
        let id = (name.origin, name.number);
        let (again, action) = {
            let mut book = self.reporter.book();
            let held = book.actions.entry(id).or_insert(Held {
                retry: ask.retry,
                device: ask.device,
                action: String::new(),
                stopping: false,
                over: None,
            });
            (
                held.over.clone().map(|what| (held.retry, what)),
                held.action.clone(),
            )
        };
        if let Some((retry, what)) = again {
            self.report_later(id, retry, what);
            return Ok(());
        }
        self.waiting.push_back(Event::Ask {
            sending: Sending {
                key: key(id)?,
                number: ask.retry,
            },
            device: ask.device,
            action,
            output_from: ask.from,
        });
        Ok(())
    }

    fn settle(&mut self, settle: &wire::Settle) -> Result<(), SessionError> {
        let mut book = self.reporter.book();
        let mut of_unit: BTreeMap<u32, Vec<Key>> = BTreeMap::new();
        for name in &settle.keys {
            let id = (name.origin, name.number);
            let held = book.actions.remove(&id);
            let device = held.and_then(|held| book.devices.get(&held.device));
            // Of one that is not held, every unit may keep something.
            let units = match device {
                Some(device) => vec![device.unit],
                None => book.units.keys().copied().collect(),
            };
            for unit in units {
                of_unit.entry(unit).or_default().push(key(id)?);
            }
        }
        for (number, keys) in of_unit {
            if let Some(unit) = book.units.get(&number) {
                self.waiting.push_back(Event::Forget {
                    unit: unit.name.clone(),
                    keys,
                });
            }
        }
        Ok(())
    }

    fn stop(&mut self, stop: wire::Stop, lane: Lane) -> Result<(), SessionError> {
        use wire::stop::What;
        let mut book = self.reporter.book();
        match stop.what {
            Some(What::One(one)) => {
                let Some(name) = one.key else {
                    return Ok(());
                };
                let id = (name.origin, name.number);
                match book.actions.get_mut(&id) {
                    Some(held) if held.over.is_none() && !held.stopping => {
                        held.stopping = true;
                        self.waiting.push_back(Event::Stop {
                            sending: Sending {
                                key: key(id)?,
                                number: held.retry,
                            },
                            why: Why::Stopped,
                        });
                    }
                    Some(_) => {}
                    // The second one, behind all that was sent before it, ends the wait.
                    None if lane == Lane::Urgent => {
                        book.early.insert(id, one.retry);
                    }
                    None => {}
                }
                if lane == Lane::Sure {
                    book.early.remove(&id);
                }
            }
            Some(What::Release(release)) => {
                for number in &release.devices {
                    if let Some(device) = book.devices.get_mut(number) {
                        device.epoch = device.epoch.max(stop.epoch);
                    }
                }
                self.waiting.push_back(Event::Release {
                    devices: release.devices,
                    epoch: stop.epoch.into(),
                    handed_over: release.handed_over,
                });
            }
            // A halt, and what is not known, which is one.
            _ => {
                for device in book.devices.values_mut() {
                    device.epoch = device.epoch.max(stop.epoch);
                }
                self.waiting.push_front(Event::Halt {
                    epoch: stop.epoch.into(),
                });
            }
        }
        Ok(())
    }

    pub(super) async fn stopped(
        &mut self,
        epoch: u64,
        unsure: Unsure,
        devices: &[u32],
    ) -> Result<(), SessionError> {
        let mut keys = Vec::with_capacity(unsure.actions.len());
        for (action, _) in &unsure.actions {
            keys.push(wire_key(id(action)?));
        }
        let epoch = u32::try_from(epoch).map_err(|_| SessionError::Misuse("an epoch not heard"))?;
        if devices.len() > MOST_UNSURE_DEVICES {
            return Err(SessionError::Misuse("too many devices to name"));
        }
        let mut unsure_devices = devices.to_vec();
        let mut rest = keys.as_slice();
        loop {
            let (part, after) = rest.split_at(rest.len().min(MOST_UNSURE));
            rest = after;
            let stopped = wire::Stopped {
                epoch,
                unsure: part.to_vec(),
                more: !rest.is_empty(),
                // With the first one.
                unsure_devices: std::mem::take(&mut unsure_devices),
            };
            self.reporter.say_urgent(W::Stopped(stopped)).await?;
            if rest.is_empty() {
                return Ok(());
            }
        }
    }

    pub(super) async fn request_halt(&mut self, reason: &str) -> Result<(), SessionError> {
        let halt = wire::StopAll {
            text: cut(reason.to_owned(), 120),
        };
        let stop = wire::Stop {
            what: Some(wire::stop::What::Halt(halt)),
            epoch: 0,
        };
        self.reporter.say_urgent(W::Stop(stop)).await
    }

    pub(super) async fn close(self) {
        let bye = wire::Bye {
            why: wire::ByeWhy::Ending.into(),
            ..wire::Bye::default()
        };
        // An error says that the core is gone, and so that nobody waits for the word.
        let _ = timeout(Duration::from_secs(1), self.reporter.say(W::Bye(bye))).await;
    }
}

fn guard(guard: Option<Guard>) -> wire::Guard {
    match guard {
        None => wire::Guard::Unspecified,
        Some(Guard::DeviceTimeout) => wire::Guard::DeviceTimeout,
        Some(Guard::EnableCircuit) => wire::Guard::EnableCircuit,
        Some(Guard::ChipWatchdog) => wire::Guard::ChipWatchdog,
    }
}

fn why(why: Why) -> wire::Why {
    match why {
        Why::Unspecified => wire::Why::Unspecified,
        Why::Invalid => wire::Why::Invalid,
        Why::NoDevice => wire::Why::NoDevice,
        Why::NoType => wire::Why::NoType,
        Why::TooLarge => wire::Why::TooLarge,
        Why::OldEpoch => wire::Why::OldEpoch,
        Why::Late => wire::Why::Late,
        Why::Stale => wire::Why::Stale,
        Why::Taken => wire::Why::Taken,
        Why::Away => wire::Why::Away,
        Why::Halted => wire::Why::Halted,
        Why::Busy => wire::Why::Busy,
        Why::StoppedBefore => wire::Why::StoppedBefore,
        Why::NoRoom => wire::Why::NoRoom,
        Why::NotHeld => wire::Why::NotHeld,
        Why::Denied => wire::Why::Denied,
        Why::KeyUsed => wire::Why::KeyUsed,
        Why::NotArmed => wire::Why::NotArmed,
        Why::NotGuarded => wire::Why::NotGuarded,
        Why::Kind => wire::Why::Kind,
        Why::Stopped => wire::Why::Stopped,
        Why::Halt => wire::Why::Halt,
        Why::SenderGone => wire::Why::SenderGone,
        Why::Watchdog => wire::Why::Watchdog,
        Why::BadPiece => wire::Why::BadPiece,
        Why::Restarted => wire::Why::Restarted,
        Why::HandedOver => wire::Why::HandedOver,
        Why::NoAnswer => wire::Why::NoAnswer,
        Why::NoMemory => wire::Why::NoMemory,
        Why::PieceDenied => wire::Why::PieceDenied,
    }
}
