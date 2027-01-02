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
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{Instant, sleep_until, timeout};

use super::{Action, Event, Piece, Program, Sending, Unsure};
use crate::device::{Guard, Kind, Mark, Observation, Reach, Seen, State, Unit};
use crate::end::{End, Outcome, Why};
use crate::key::{Key, Origin};
use crate::moment::Moment;
use crate::session::SessionError;

pub(crate) mod kinds;

pub(crate) const VERSION: u32 = 1;
/// The largest word taken, in bytes.
pub(crate) const MAX_WORD: u32 = 1 << 20;
/// The core is lost when it was not heard of for this long.
pub(crate) const LOST_AFTER: Duration = Duration::from_secs(6);
pub(crate) const HELLO_EVERY: Duration = Duration::from_secs(1);
const WELCOME_WITHIN: Duration = Duration::from_secs(30);
/// Most keys that one `Stopped` names.
const MOST_UNSURE: usize = 8;
const MOST_UNSURE_DEVICES: usize = 64;
/// The room of a device that says none: actions that the core has not settled.
const OPEN_WHERE_NOT_SAID: u32 = 64;
/// The smallest largest word that a core may name.
pub(crate) const LEAST_WORD: u32 = 256;
/// What a word holds beside the data of a piece or of an event.
pub(crate) const BESIDE_DATA: usize = 64;
/// What a piece takes of the core's room beside its data.
const BESIDE_ROOM: usize = 16;
/// Bytes of pieces that may wait for room before [`Reporter::output`] waits too.
const MOST_WAITING: usize = 4 << 20;

/// An action's name as the contract has it.
pub(crate) type Id = (u64, u64);

pub(crate) fn key(id: Id) -> Result<Key, SessionError> {
    format!("{:x}-{:x}", id.0, id.1)
        .parse()
        .map_err(|_| SessionError::Broken("a key that is none"))
}

pub(crate) fn id(key: &Key) -> Result<Id, SessionError> {
    let text = key.to_string();
    let halves = text.split_once('-').and_then(|(origin, number)| {
        let origin = u64::from_str_radix(origin, 16).ok()?;
        Some((origin, u64::from_str_radix(number, 16).ok()?))
    });
    halves.ok_or(SessionError::Misuse(
        "a key that did not come over this link",
    ))
}

pub(crate) fn wire_key(id: Id) -> wire::Key {
    wire::Key {
        origin: id.0,
        number: id.1,
    }
}

fn fits(word: &W, max_word: usize) -> Result<(), SessionError> {
    let word = Word {
        word: Some(word.clone()),
    };
    if word.encoded_len() > max_word {
        return Err(SessionError::Misuse("a word larger than the core takes"));
    }
    Ok(())
}

/// At most `most` bytes of a text.
pub(crate) fn cut(mut text: String, most: usize) -> String {
    let mut end = text.len().min(most);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text
}

/// What writes one of the sockets, in a task of its own: whoever reads and counts the time does
/// not wait for a core that takes no more.
#[derive(Clone, Debug)]
pub(crate) struct Out(mpsc::UnboundedSender<(Bytes, oneshot::Sender<()>)>);

/// Ends when the word that it stands for is written.
pub(crate) type Written = oneshot::Receiver<()>;

impl Out {
    fn start(mut socket: OwnedWriteHalf) -> Self {
        let (out, mut words) = mpsc::unbounded_channel::<(Bytes, oneshot::Sender<()>)>();
        tokio::spawn(async move {
            while let Some((word, written)) = words.recv().await {
                if socket.write_all(&word).await.is_err() {
                    break;
                }
                // Nobody may wait for it.
                let _ = written.send(());
            }
        });
        Self(out)
    }

    /// Puts a word behind those that are still to be written.
    pub(crate) fn queue(&self, word: W) -> Result<Written, SessionError> {
        let mut bytes = BytesMut::new();
        frame::encode(&Word { word: Some(word) }, &mut bytes)
            .map_err(|_| SessionError::Misuse("a word too large to send"))?;
        let (written, wait) = oneshot::channel();
        self.0
            .send((bytes.freeze(), written))
            .map_err(|_| SessionError::CoreLost)?;
        Ok(wait)
    }

    async fn send(&self, word: W) -> Result<(), SessionError> {
        written(self.queue(word)?).await
    }
}

pub(crate) async fn written(wait: Written) -> Result<(), SessionError> {
    wait.await.map_err(|_| SessionError::CoreLost)
}

#[derive(Debug)]
pub(crate) struct Reader {
    socket: OwnedReadHalf,
    decoder: Decoder,
}

impl Reader {
    /// The next word. A call that is dropped before it ends loses nothing.
    pub(crate) async fn next(&mut self) -> Result<Option<W>, SessionError> {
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
    /// A new session has not taken it yet: nothing of its actions is said.
    held_back: bool,
}

/// How far an action has come.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Begun {
    No,
    /// The part was given it.
    Given,
    /// The part said that it runs.
    Running,
}

/// An action that the core has not settled.
#[derive(Debug)]
struct Held {
    retry: u32,
    device: u32,
    action: String,
    stopping: bool,
    begun: Begun,
    /// It is of a memory that the core does not know: it only has to end.
    dropped: bool,
    /// Some of an output that has to arrive whole was left out for a lost session, so it is not
    /// done.
    cut: bool,
    /// Its end, or that it never started, as it was said.
    over: Option<wire::report::What>,
}

/// An end that says done of an output that did not arrive whole says that it was cut off instead.
fn unmade(what: &mut wire::report::What) {
    if let wire::report::What::Ended(ended) = what
        && ended.outcome() == wire::Outcome::Done
    {
        ended.outcome = wire::Outcome::Stopped.into();
        ended.why = wire::Why::SenderGone.into();
        "some of its output was lost with the session".clone_into(&mut ended.text);
    }
}

impl Held {
    fn runs(&self) -> bool {
        self.begun != Begun::No && self.over.is_none()
    }
}

/// A word of an action that goes in its turn behind the pieces.
#[derive(Debug)]
enum Queued {
    Piece(wire::Piece),
    Report(wire::Report),
}

/// A piece that the core has not applied.
#[derive(Debug)]
struct Unapplied {
    id: Id,
    retry: u32,
    end: u64,
    bytes: usize,
}

/// The pieces of outputs, which go no faster than the core has room for.
#[derive(Debug)]
pub(crate) struct Flow {
    /// The core's room, 0 where it takes no pieces.
    pub(crate) room: usize,
    waiting: VecDeque<(Id, Queued)>,
    pub(crate) waiting_bytes: usize,
    unapplied: Vec<Unapplied>,
    /// Told when fewer bytes wait.
    less: watch::Sender<()>,
}

impl Flow {
    fn holds(&self, id: Id) -> bool {
        self.waiting.iter().any(|(other, _)| *other == id)
    }

    pub(crate) fn new(room: usize) -> Self {
        Self {
            room,
            waiting: VecDeque::new(),
            waiting_bytes: 0,
            unapplied: Vec::new(),
            less: watch::channel(()).0,
        }
    }

    /// Takes a piece, cut to what the core takes, behind those that wait. `bytes`: its units are
    /// its bytes, so that it can be cut.
    pub(crate) fn add(
        &mut self,
        id: Id,
        mut piece: wire::Piece,
        max_word: usize,
    ) -> Result<(), SessionError> {
        // Half of the room at most, so that the core says what it applied before this side waits
        // for room for the next one.
        let most =
            (max_word.saturating_sub(BESIDE_DATA)).min((self.room / 2).saturating_sub(BESIDE_ROOM));
        let bytes = piece.count as usize == piece.data.len();
        if most == 0 || (!bytes && piece.data.len() > most) {
            return Err(SessionError::Misuse("a piece too large"));
        }
        let mut rest = Bytes::from(std::mem::take(&mut piece.data));
        let (mut position, count, last) = (piece.position, piece.count, piece.last);
        loop {
            let part = rest.split_to(rest.len().min(most));
            let count = match u32::try_from(part.len()) {
                Ok(length) if bytes => length,
                _ => count,
            };
            self.waiting_bytes += part.len();
            let part = wire::Piece {
                position,
                count,
                data: part.into(),
                last: last && rest.is_empty(),
                ..piece.clone()
            };
            self.waiting.push_back((id, Queued::Piece(part)));
            position = position.saturating_add(u64::from(count));
            if rest.is_empty() {
                return Ok(());
            }
        }
    }

    pub(crate) fn applied(&mut self, id: Id, retry: u32, position: u64) {
        self.unapplied
            .retain(|piece| piece.id != id || piece.retry != retry || piece.end > position);
    }

    /// Sends what waits, as far as the core's room goes.
    pub(crate) fn pump(&mut self, out: &Out) -> Result<(), SessionError> {
        let mut sent = false;
        while let Some((id, queued)) = self.waiting.front() {
            let id = *id;
            if let Queued::Piece(piece) = queued {
                let taken: usize = self.unapplied.iter().map(|piece| piece.bytes).sum();
                if taken + piece.data.len() + BESIDE_ROOM > self.room {
                    break;
                }
            }
            let Some((_, queued)) = self.waiting.pop_front() else {
                break;
            };
            let word = match queued {
                Queued::Piece(piece) => {
                    let bytes = piece.data.len();
                    self.waiting_bytes -= bytes;
                    self.unapplied.push(Unapplied {
                        id,
                        retry: piece.retry,
                        end: piece.position.saturating_add(u64::from(piece.count)),
                        bytes: bytes + BESIDE_ROOM,
                    });
                    sent = true;
                    W::Piece(piece)
                }
                Queued::Report(report) => W::Report(report),
            };
            out.queue(word)?;
        }
        if sent {
            self.less.send_replace(());
        }
        Ok(())
    }

    pub(crate) fn forget(&mut self, gone: impl Fn(Id) -> bool) {
        self.waiting.retain(|(id, _)| !gone(*id));
        self.unapplied.retain(|piece| !gone(piece.id));
        self.waiting_bytes = self
            .waiting
            .iter()
            .map(|(_, queued)| match queued {
                Queued::Piece(piece) => piece.data.len(),
                Queued::Report(_) => 0,
            })
            .sum();
        self.less.send_replace(());
    }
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
    /// Which run of the core that clock is of.
    run: u64,
    max_word: usize,
    /// No session: what was to be said of one is left unsaid, and the core asks.
    away: bool,
    sure: Out,
    flow: Flow,
}

impl Book {
    /// Leaves out output of an action.
    fn cut(&mut self, id: Id) {
        let Some(held) = self.actions.get_mut(&id) else {
            return;
        };
        let device = self.devices.get(&held.device);
        if device.is_some_and(|device| device.kind.every(&held.action)) {
            held.cut = true;
            if let Some(over) = &mut held.over {
                unmade(over);
            }
        }
    }

    fn now_us(&self) -> u64 {
        let since = u64::try_from(self.clock.1.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.clock.0.saturating_add(since)
    }

    fn open_of(&self, device: u32) -> usize {
        // An action takes its room until the core settles it, over or not. One that never started
        // takes none.
        let held = self.actions.values();
        let never = |held: &Held| matches!(held.over, Some(wire::report::What::NotStarted(_)));
        held.filter(|held| held.device == device && !held.dropped && !never(held))
            .count()
    }

    /// Takes what a `Hello` of the core says of its side.
    fn core(&mut self, core: &wire::Hello) -> Result<(), SessionError> {
        if core.versions.first() != Some(&VERSION) {
            return Err(SessionError::Broken("a version that was not offered"));
        }
        if core.max_word < LEAST_WORD {
            return Err(SessionError::Broken("a largest word that is too small"));
        }
        // Another run counts its time anew.
        if core.run != self.run {
            for device in self.devices.values_mut() {
                device.outdated_us = 0;
            }
        }
        self.run = core.run;
        self.clock = (core.now_us, Instant::now());
        self.max_word = core.max_word as usize;
        let takes = core.can.contains(&wire::Addition::Flow.into());
        self.flow.room = if takes { core.room as usize } else { 0 };
        Ok(())
    }

    /// Whether the session has taken the unit of a device.
    fn takes_of(&self, device: u32) -> bool {
        let unit = self.devices.get(&device).map(|device| device.unit);
        !unit
            .and_then(|unit| self.units.get(&unit))
            .is_some_and(|unit| unit.held_back)
    }

    /// Whether something of an action may be said now.
    fn said_of(&self, id: Id) -> bool {
        let held = self.actions.get(&id);
        !self.away && held.is_some_and(|held| !held.dropped && self.takes_of(held.device))
    }

    /// Sends what waits, as far as the core's room goes.
    fn pump(&mut self) -> Result<(), SessionError> {
        self.flow.pump(&self.sure)
    }

    /// A word that says a state of devices of one unit, beside what was offered.
    fn states(&mut self, unit: u32, devices: &[u32], away: bool) -> Option<W> {
        let unit_of = self.units.get_mut(&unit)?;
        let offered = unit_of.offer.devices.iter();
        let devices: Vec<_> = offered
            .filter(|device| devices.contains(&device.number))
            .map(|device| wire::Device {
                number: device.number,
                state: if away {
                    wire::DeviceState::Away.into()
                } else {
                    device.state
                },
                generation: device.generation,
                ..wire::Device::default()
            })
            .collect();
        unit_of.waiting.push_back(false);
        Some(W::Register(wire::Register {
            unit: Some(wire::Unit {
                number: unit,
                name: unit_of.name.clone(),
                mark: unit_of.mark,
                ..wire::Unit::default()
            }),
            devices,
            more: false,
        }))
    }

    /// The end of an action that was dropped with a memory. Its device is ready again with the
    /// last of them.
    fn ended_dropped(&mut self, id: Id) -> Result<(), SessionError> {
        let Some(held) = self.actions.remove(&id) else {
            return Ok(());
        };
        let device = held.device;
        let mut others = self.actions.values();
        if others.any(|held| held.dropped && held.device == device) || self.away {
            return Ok(());
        }
        if let Some(unit) = self.devices.get(&device).map(|device| device.unit)
            && let Some(word) = self.states(unit, &[device], false)
        {
            self.sure.queue(word)?;
        }
        Ok(())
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
        begun: if over.is_none() {
            Begun::Given
        } else {
            Begun::No
        },
        dropped: false,
        cut: false,
        over: over.clone(),
    };
    book.actions.insert(id, held);
    over.map_or(Decided::Start(action), |what| Decided::Say(act.retry, what))
}

/// Says to the core what became of things.
#[derive(Clone, Debug)]
pub(super) struct Reporter {
    urgent: Out,
    book: Arc<Mutex<Book>>,
}

impl Reporter {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn say(&self, word: W) -> Result<(), SessionError> {
        let wait = {
            let book = self.book();
            if book.away {
                return Ok(());
            }
            book.sure.queue(word)?
        };
        written(wait).await
    }

    async fn say_urgent(&self, word: W) -> Result<(), SessionError> {
        self.urgent.send(word).await
    }

    /// Keeps what ends a sending, so that it can be said again, and says it. The first end of a
    /// sending is the one that holds.
    async fn over(
        &self,
        sending: &Sending,
        mut what: wire::report::What,
    ) -> Result<(), SessionError> {
        let id = id(&sending.key)?;
        {
            let mut book = self.book();
            let Some(held) = book.actions.get_mut(&id) else {
                return Ok(());
            };
            let same = held.retry == sending.retry;
            let never = matches!(what, wire::report::What::NotStarted(_));
            if never && same && held.begun == Begun::Running {
                return Err(SessionError::Misuse("it was said to run, so it did start"));
            }
            if same && held.over.is_some() {
                return Ok(());
            }
            if same {
                if held.cut {
                    unmade(&mut what);
                }
                held.over = Some(what.clone());
            }
            if held.dropped {
                return book.ended_dropped(id);
            }
            if !book.said_of(id) {
                return Ok(());
            }
            let report = wire::Report {
                key: Some(wire_key(id)),
                retry: sending.retry,
                what: Some(what),
            };
            // Behind what it printed.
            if book.flow.holds(id) {
                book.flow.waiting.push_back((id, Queued::Report(report)));
                book.pump()
            } else {
                book.sure.queue(W::Report(report)).map(drop)
            }
        }
    }

    pub(super) async fn running(
        &self,
        sending: &Sending,
        detail: Bytes,
    ) -> Result<(), SessionError> {
        let id = id(&sending.key)?;
        {
            let mut book = self.book();
            let now = book.now_us();
            if let Some(held) = book.actions.get_mut(&id)
                && held.retry == sending.retry
                && held.over.is_none()
            {
                held.begun = Begun::Running;
            }
            if !book.said_of(id) {
                return Ok(());
            }
            let running = wire::Running {
                detail: detail.into(),
                at_us: now,
            };
            let word = W::Report(wire::Report {
                key: Some(wire_key(id)),
                retry: sending.retry,
                what: Some(wire::report::What::Running(running)),
            });
            fits(&word, book.max_word)?;
            book.sure.queue(word)?;
        }
        Ok(())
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
        loop {
            let mut less = {
                let book = self.book();
                if book.flow.waiting_bytes < MOST_WAITING {
                    break;
                }
                book.flow.less.subscribe()
            };
            // The book holds the sender, so this does not fail.
            let _ = less.changed().await;
        }
        {
            let mut book = self.book();
            // With no session, or before it has taken the unit again, the piece is lost.
            if !book.said_of(id) {
                book.cut(id);
                return Ok(());
            }
            if book.flow.room == 0 {
                return Ok(());
            }
            let piece = wire::Piece {
                key: Some(wire_key(id)),
                retry: sending.retry,
                position: offset,
                count,
                data: data.into(),
                ..wire::Piece::default()
            };
            let max_word = book.max_word;
            book.flow.add(id, piece, max_word)?;
            book.pump()
        }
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
            // The core says this.
            trusted: false,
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
        let id = id(&sending.key)?;
        let book = self.book();
        if !book.said_of(id) {
            return Ok(());
        }
        let reached = wire::Reached {
            key: Some(wire_key(id)),
            retry: sending.retry,
            position,
        };
        book.sure.queue(W::Reached(reached)).map(drop)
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
        let waits = {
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
            let mut waits = Vec::with_capacity(batches.len());
            for batch in batches {
                if !book.away {
                    waits.push(book.sure.queue(W::Register(batch))?);
                }
            }
            waits
        };
        for wait in waits {
            written(wait).await?;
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
        if !self.book().takes_of(observation.device) {
            return Ok(());
        }
        self.say_event(event).await
    }

    /// Says an event, in as many words as it takes. No other event may come between them, so they
    /// are queued while the book is held.
    async fn say_event(&self, mut event: wire::Event) -> Result<(), SessionError> {
        let wait = {
            let book = self.book();
            if book.away {
                return Ok(());
            }
            let most = book.max_word.saturating_sub(BESIDE_DATA);
            let mut rest = Bytes::from(std::mem::take(&mut event.data));
            loop {
                let mut part = event.clone();
                part.data = rest.split_to(rest.len().min(most)).into();
                part.more = !rest.is_empty();
                let wait = book.sure.queue(W::Event(part))?;
                if rest.is_empty() {
                    break wait;
                }
            }
        };
        written(wait).await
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
        {
            let mut book = self.book();
            let of_unit: Vec<u32> = (book.devices.iter())
                .filter(|(_, device)| Some(device.unit) == number)
                .map(|(device, _)| *device)
                .collect();
            let erased = |id: Id, held: &Held| {
                id.0 == origin && held.over.is_some() && of_unit.contains(&held.device)
            };
            let gone: Vec<Id> = (book.actions.iter())
                .filter(|(id, held)| erased(**id, held))
                .map(|(id, _)| *id)
                .collect();
            book.actions.retain(|id, _| !gone.contains(id));
            book.flow.forget(|id| gone.contains(&id));
        }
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
    /// How many `Hello`s the core has not answered: each one that was said again is answered too.
    unanswered: u32,
    /// The last sign of life or `Hello`, to see whether it went.
    own: Option<Written>,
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

pub(crate) fn split(stream: StdUnixStream) -> Result<(Reader, Out), SessionError> {
    let (read, write) = UnixStream::from_std(stream)?.into_split();
    Ok((
        Reader {
            socket: read,
            decoder: Decoder::default(),
        },
        Out::start(write),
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
        let (mut sure, writer) = split(main)?;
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
        let (core, unanswered) = greet(&mut sure, &writer, &hello).await?;
        let now = Instant::now();
        let mut book = Book {
            units: BTreeMap::new(),
            devices: HashMap::new(),
            actions: HashMap::new(),
            early: HashMap::new(),
            clock: (0, now),
            run: 0,
            max_word: 0,
            away: false,
            sure: writer,
            flow: Flow::new(0),
        };
        book.core(&core)?;
        let alive_every = Duration::from_millis(u64::from(core.lost_after_ms.max(50)) / 4);
        Ok(Self {
            gives,
            reporter: Reporter {
                urgent: urgent_writer,
                book: Arc::new(Mutex::new(book)),
            },
            sure,
            urgent,
            waiting: VecDeque::new(),
            hello,
            greeted: now,
            unanswered,
            own: None,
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
                    // Empty: nothing is said of this one device.
                    description: String::new(),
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
                held_back: false,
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
            self.pay()?;
            if let Some(event) = self.waiting.pop_front() {
                return Ok(event);
            }
            let away = self.reporter.book().away;
            // Before the words that wait, so that many of them do not keep the sign of life back.
            if away && self.greeted.elapsed() >= HELLO_EVERY {
                self.greeted = Instant::now();
                if self.say_own(W::Hello(self.hello.clone()))? {
                    self.unanswered = self.unanswered.saturating_add(1);
                }
            } else if !away && self.said.elapsed() >= self.alive_every {
                self.said = Instant::now();
                self.say_own(W::Alive(wire::Alive::default()))?;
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
                W::Hello(core) => {
                    let same = core.run == self.reporter.book().run;
                    let echo = same && self.unanswered > 0;
                    self.unanswered = if same {
                        self.unanswered.saturating_sub(1)
                    } else {
                        0
                    };
                    if away {
                        self.rejoin(&core)?;
                    } else if !echo {
                        // The core began anew.
                        self.let_go()?;
                    }
                }
                W::Bye(bye) => return Err(SessionError::Refused(bye.text)),
                // Of the session that is gone.
                _ if away => {}
                word => self.hear(word, lane)?,
            }
        }
    }

    /// Says a sign of life or a `Hello`, unless the one before still waits to be written. Whether
    /// it was said.
    fn say_own(&mut self, word: W) -> Result<bool, SessionError> {
        let waits = self
            .own
            .as_mut()
            .is_some_and(|own| matches!(own.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        if !waits {
            self.own = Some(self.reporter.book().sure.queue(word)?);
        }
        Ok(!waits)
    }

    /// The session is over. Whoever asked for what runs is gone, so it stops, and every device is
    /// made safe; then a new session is asked for.
    fn let_go(&mut self) -> Result<(), SessionError> {
        let mut book = self.reporter.book();
        book.away = true;
        book.early.clear();
        let waiting = book
            .flow
            .waiting
            .iter()
            .filter_map(|(id, queued)| match queued {
                Queued::Piece(_) => Some(*id),
                Queued::Report(_) => None,
            });
        let unapplied = book.flow.unapplied.iter().map(|piece| piece.id);
        let left: Vec<Id> = waiting.chain(unapplied).collect();
        for id in left {
            book.cut(id);
        }
        book.flow.forget(|_| true);
        for (id, held) in &mut book.actions {
            if held.runs() && !held.stopping {
                held.stopping = true;
                self.waiting.push_back(Event::Stop {
                    sending: Sending {
                        key: key(*id)?,
                        retry: held.retry,
                    },
                    why: Why::SenderGone,
                });
            }
        }
        let mut devices: Vec<u32> = book.devices.keys().copied().collect();
        devices.sort_unstable();
        if !devices.is_empty() {
            self.waiting.push_back(Event::Lost { devices });
        }
        self.owed.clear();
        // The first one goes when the part has heard of the stops.
        self.greeted = Instant::now() - HELLO_EVERY;
        Ok(())
    }

    /// Takes up the session that the core has answered, and offers all units again.
    fn rejoin(&mut self, core: &wire::Hello) -> Result<(), SessionError> {
        self.alive_every = Duration::from_millis(u64::from(core.lost_after_ms.max(50)) / 4);
        let mut book = self.reporter.book();
        book.core(core)?;
        book.away = false;
        for device in book.devices.values_mut() {
            device.epoch = 0;
        }
        // What was told to stop for the loss may go on, and a stop of the core has to reach it.
        for held in book.actions.values_mut() {
            held.stopping = false;
        }
        let dropped: Vec<u32> = (book.actions.values())
            .filter(|held| held.dropped)
            .map(|held| held.device)
            .collect();
        for unit in book.units.values_mut() {
            let mut offer = unit.offer.clone();
            if let Some(said) = &mut offer.unit {
                said.mark = unit.mark;
            }
            for device in &mut offer.devices {
                if dropped.contains(&device.number) {
                    device.state = wire::DeviceState::Away.into();
                }
            }
            unit.waiting = VecDeque::from([true]);
            unit.held_back = true;
            self.owed.push_back(W::Register(offer));
        }
        Ok(())
    }

    /// Says what is owed.
    fn pay(&mut self) -> Result<(), SessionError> {
        let book = self.reporter.book();
        while let Some(word) = self.owed.pop_front() {
            book.sure.queue(word)?;
        }
        Ok(())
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
            W::Alive(alive) => {
                let mut book = self.reporter.book();
                // One that is read late does not set the clock back.
                book.clock = (book.now_us().max(alive.now_us), Instant::now());
            }
            W::Reached(reached) => self.applied(&reached)?,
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
                            retry: piece.retry,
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
        unit.held_back = false;
        // Another memory than the core knows: what was kept of it is dropped.
        let lost = unit.mark != 0 && unit.mark != registered.mark;
        unit.mark = registered.mark;
        let number = registered.unit;
        let mut devices = Vec::new();
        for (device, known) in &mut book.devices {
            if known.unit == number {
                // A halt that was heard first stays.
                known.epoch = known.epoch.max(registered.epoch);
                devices.push(*device);
            }
        }
        if lost {
            let mut busy = Vec::new();
            let mut gone = Vec::new();
            book.actions.retain(|id, held| {
                if !devices.contains(&held.device) {
                    return true;
                }
                gone.push(*id);
                held.dropped = held.runs();
                if held.dropped {
                    busy.push(held.device);
                }
                held.dropped
            });
            book.flow.forget(|id| gone.contains(&id));
            // What runs of the memory that is dropped keeps its device from being ready.
            if !busy.is_empty()
                && let Some(word) = book.states(number, &busy, true)
            {
                self.owed.push_back(word);
            }
        }
        if offered {
            let mark = Mark::from_bytes(&registered.mark.to_le_bytes())
                .map_err(|_| SessionError::Broken("a mark that is none"))?;
            self.waiting
                .push_back(Event::Registered { unit: name, mark });
        }
        Ok(())
    }

    fn applied(&mut self, reached: &wire::Reached) -> Result<(), SessionError> {
        let Some(name) = reached.key else {
            return Ok(());
        };
        let id = (name.origin, name.number);
        let mut book = self.reporter.book();
        book.flow.applied(id, reached.retry, reached.position);
        book.pump()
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
                // One that waits behind its pieces is on its way.
                if !self.reporter.book().flow.holds(id) {
                    self.report_later(id, retry, what);
                }
                Ok(())
            }
            Decided::Start(action) => {
                self.waiting.push_back(Event::Act(Action {
                    sending: Sending {
                        key: key(id)?,
                        retry: act.retry,
                    },
                    device: act.device,
                    action,
                    arguments: act.arguments.into(),
                    // 0 is no time to start by, not a time that is over.
                    start_before: Moment::of(match act.start_before_us {
                        0 => i64::MAX,
                        us => i64::try_from(us.saturating_mul(1000)).unwrap_or(i64::MAX),
                    }),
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
                begun: Begun::No,
                dropped: false,
                cut: false,
                over: None,
            });
            (
                held.over.clone().map(|what| (held.retry, what)),
                held.action.clone(),
            )
        };
        if let Some((retry, what)) = again {
            if !self.reporter.book().flow.holds(id) {
                self.report_later(id, retry, what);
            }
            return Ok(());
        }
        self.waiting.push_back(Event::Ask {
            sending: Sending {
                key: key(id)?,
                retry: ask.retry,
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
            book.flow.forget(|other| other == id);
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
                    // Of a sending that has not come, behind one that was refused.
                    Some(held) if one.retry > held.retry => {
                        if lane == Lane::Urgent {
                            book.early.insert(id, one.retry);
                        }
                    }
                    Some(held) if held.over.is_none() && !held.stopping => {
                        held.stopping = true;
                        self.waiting.push_back(Event::Stop {
                            sending: Sending {
                                key: key(id)?,
                                retry: held.retry,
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

/// Says `Hello` until the core answers with its own, which comes with how many more answers are to
/// come: the core answers each one that was said.
pub(crate) async fn greet(
    sure: &mut Reader,
    out: &Out,
    hello: &wire::Hello,
) -> Result<(wire::Hello, u32), SessionError> {
    let mut said = 0_u32;
    let answer = timeout(WELCOME_WITHIN, async {
        loop {
            out.send(W::Hello(hello.clone())).await?;
            said = said.saturating_add(1);
            if let Ok(word) = timeout(HELLO_EVERY, sure.next()).await {
                return word;
            }
        }
    });
    match answer.await.map_err(|_| SessionError::CoreLost)?? {
        Some(W::Hello(core)) => Ok((core, said.saturating_sub(1))),
        Some(W::Bye(bye)) => Err(SessionError::Refused(bye.text)),
        Some(_) => Err(SessionError::Broken("a word before the core's Hello")),
        None => Err(SessionError::CoreLost),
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
