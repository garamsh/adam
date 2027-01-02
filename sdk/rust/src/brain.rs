//! What a part that uses devices says and hears: a brain takes up its state, hears what happened,
//! sends actions and writes down what it remembers. [`Brain::next`] is called in the loop that does
//! the part's work.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::plugin::v1beta1 as wire;
use adam_contract::plugin::v1beta1::{
    action_state, core_to_plugin, input, late_answer, plugin_to_core, state_refused, state_stored,
    state_write,
};
use adam_contract::text::v1beta1 as text_wire;
use bytes::Bytes;
use prost::Message;

use crate::connection::{self, Program, key};
use crate::device::{Device, Kind, Observation, Seen, State, Use};
use crate::end::{End, Read, Why};
use crate::key::{Key, Keys};
use crate::link::{Link, Way};
use crate::moment::Moment;
use crate::session::{self, Outbox, Session, SessionError};

mod words;

/// Most bytes of one part of a state.
const STATE_PART: usize = 8 << 20;
/// How long an action may wait before it starts, where the brain does not say.
const VALID_FOR: Duration = Duration::from_secs(10);

/// An action that a brain asks for.
#[derive(Clone, Debug)]
pub struct Request {
    key: Key,
    device_number: u64,
    device: String,
    epoch: u64,
    action: String,
    arguments: Bytes,
    seen: Option<Seen>,
    valid_for: Duration,
}

impl Request {
    /// Asks the action `action` of a device under a name. The same action is asked for again under
    /// the same name. `arguments` are the kind's message for it, serialized; a brain that may ask
    /// again keeps these bytes. The action holds for the device as it was handed in: after a halt
    /// or a release of it the action is not started, so `device` is the one the brain decided on.
    /// It may wait ten seconds before it starts.
    pub fn new(
        key: Key,
        device: &Device,
        action: impl Into<String>,
        arguments: impl Into<Bytes>,
    ) -> Self {
        Self {
            key,
            device_number: device.number.into(),
            device: device.name.clone(),
            epoch: device.epoch,
            action: action.into(),
            arguments: arguments.into(),
            seen: None,
            valid_for: VALID_FOR,
        }
    }

    /// What it was decided from.
    #[must_use]
    pub fn seen(mut self, seen: Seen) -> Self {
        self.seen = Some(seen);
        self
    }

    /// How long it may wait before it starts.
    #[must_use]
    pub fn valid_for(mut self, time: Duration) -> Self {
        self.valid_for = time;
        self
    }
}

/// A write to the state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// The record with this number.
    Record(u64),
    /// The snapshot that stands for all records up to this one.
    Snapshot(u64),
}

/// Why a write is not on the disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotStored {
    /// No room. The brain sends the same write again after a while and does nothing else.
    DiskFull,
    /// The number was used for other content, or is not the next. A fault of the brain.
    Number,
    /// A settled key is of an action that is open.
    OpenKey,
    /// None of these.
    Other,
}

/// What is heard of an action.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum News {
    /// It is on its way.
    Sent,
    /// It did not start, and this sending never will. Only after this may the same be asked for
    /// again without a risk of doing it twice. Of an action type that is safe to repeat the core
    /// may say this of one that ran.
    NotStarted {
        /// Why. [`Why::Unspecified`] where the present contract says none.
        why: Why,
        /// In one sentence, or empty.
        text: String,
    },
    /// It runs. `detail` is the kind's message for that.
    Running {
        /// Serialized, may be empty.
        detail: Bytes,
    },
    /// Not known yet; more follows.
    NotKnownYet,
    /// A piece of its output. Pieces may be missing when the brain is slow.
    Output {
        /// The kind's name for the stream.
        stream: String,
        /// Where it begins.
        offset: u64,
        /// Where it ends.
        next_offset: u64,
        /// The kind's message, serialized.
        data: Bytes,
    },
    /// It had started, or nobody can tell, and this is its end. Heard again after a new start until
    /// the name is settled.
    Ended(End),
}

impl News {
    fn of(end: core_wire::End) -> Self {
        match End::read(end) {
            Read::NotStarted { why, text } => Self::NotStarted { why, text },
            Read::Ended(end) => Self::Ended(end),
        }
    }

    fn not_started() -> Self {
        Self::NotStarted {
            why: Why::Unspecified,
            text: String::new(),
        }
    }
}

/// Something the brain has to write down. The core keeps it until a record names its number.
#[derive(Clone, Debug)]
pub struct Input {
    /// One more with each input of this brain.
    pub number: u64,
    /// When it was accepted, by the clock of the wall; `None` when the machine did not know it.
    pub at: Option<SystemTime>,
    /// What it is.
    pub what: Inputted,
}

/// What an input is.
#[derive(Clone, Debug)]
pub enum Inputted {
    /// The host said something.
    Said {
        /// Who it comes from, in the host's words.
        source: String,
        /// Whether it may be an instruction.
        trusted: bool,
        /// What was said.
        text: String,
        /// What came with it.
        attachments: Vec<Attachment>,
    },
    /// The host asks to stop the present task.
    Cancel {
        /// One sentence, or empty.
        reason: String,
    },
    /// The body was halted.
    Halted {
        /// `host`, or the name of a plugin.
        by: String,
        /// One sentence, or empty.
        reason: String,
    },
    /// What became of an action that ended uncertain. Its end stays as it is.
    Late {
        /// Which.
        key: Key,
        /// [`News::Ended`], [`News::Running`] or [`News::NotStarted`].
        news: News,
    },
}

/// A file or a picture that came with something said.
#[derive(Clone, Debug)]
pub struct Attachment {
    /// Its media type.
    pub media_type: String,
    /// Its name.
    pub name: String,
    /// Its content.
    pub data: Bytes,
}

/// What a brain is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    missing_docs,
    reason = "each is the contract's activity of the same name"
)]
pub enum Activity {
    Idle,
    Working,
    WaitingForModel,
    WaitingForDisk,
    Stuck,
}

/// Why the API of a model takes no requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's cause of the same name")]
pub enum Cause {
    KeyRefused,
    BalanceEmpty,
    UsageLimit,
    Other,
}

/// What one call of a model used, in tokens as the provider counted them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelUse {
    /// The model's name as the spec lists it.
    pub model: String,
    /// Read without the cache.
    pub input: u64,
    /// Written to the cache.
    pub cache_write: u64,
    /// Read from the cache.
    pub cache_read: u64,
    /// Of the answer.
    pub output: u64,
}

impl ModelUse {
    /// With a name for the call that no other one gets.
    fn named(self) -> Result<core_wire::ModelUse, SessionError> {
        let mut name = [0; 16];
        getrandom::fill(&mut name)
            .map_err(|_| SessionError::Misuse("the system gives no random bytes"))?;
        Ok(core_wire::ModelUse {
            model: self.model,
            input_tokens: self.input,
            cache_write_tokens: self.cache_write,
            cache_read_tokens: self.cache_read,
            output_tokens: self.output,
            call: format!("{:032x}", u128::from_le_bytes(name)),
        })
    }
}

/// What the core says to a brain.
#[derive(Debug)]
#[non_exhaustive]
pub enum Told {
    /// The first word: how the brain names its actions and the number its next record has.
    Start {
        /// Makes the names of its actions.
        keys: Keys,
        /// The number of the next record.
        next_record: u64,
    },
    /// The snapshot, whole.
    Snapshot {
        /// The last record it stands for.
        last_record: u64,
        /// Its content.
        data: Vec<u8>,
    },
    /// One record after the snapshot, whole, in the order of the numbers.
    Record {
        /// Its number.
        number: u64,
        /// Its content.
        data: Vec<u8>,
    },
    /// Over the Link contract, right before [`Told::CaughtUp`]: the number of the next record.
    Ready {
        /// The number of the next record.
        next_record: u64,
    },
    /// All that was kept has been sent; now the brain takes up its open calls.
    CaughtUp,
    /// All devices there are for the brain. The list before no longer holds. While the body is
    /// halted each is [`State::Halted`] and nothing is sent.
    Devices(Vec<Device>),
    /// An event of a device.
    Observed(Observation),
    /// Something to write down.
    Input(Input),
    /// Something of an action.
    Action {
        /// Which.
        key: Key,
        /// What.
        news: News,
    },
    /// A write is on the disk.
    Stored(Write),
    /// A write is not on the disk, and nothing of it was kept.
    NotStored {
        /// Which.
        write: Write,
        /// Why.
        why: NotStored,
        /// In one sentence.
        reason: String,
    },
    /// How far a connection has applied an output that flows to it.
    Reached {
        /// The action that opened the output.
        key: Key,
        /// Up to here.
        position: u64,
    },
    /// A piece of an output that flows was not passed on.
    PieceRefused {
        /// The action.
        key: Key,
        /// Where the piece began.
        position: u64,
        /// In one sentence.
        reason: String,
    },
    /// The body is halted. Nothing decided before is sent after the next [`Brain::next`].
    Halt,
    /// Devices were taken from the brain. Nothing decided before for them is sent after the next
    /// [`Brain::next`].
    Release {
        /// Their numbers.
        devices: Vec<u32>,
        /// Another brain has them now.
        handed_over: bool,
    },
}

/// A brain's way to the core, over either contract.
///
/// Over [`Link::words`], what differs from a link of the present contract:
///
/// - The state and the devices come first, then [`Told::Ready`] where [`Told::Start`] would be,
///   and [`Told::CaughtUp`].
/// - An action's name comes from [`Brain::key`].
/// - A halt is heard as [`Told::Halt`] beside the devices that are [`State::Halted`];
///   [`Told::Release`] is not said, and the devices say what the brain holds.
/// - [`Brain::next`] fails with [`SessionError::CoreLost`] when the core is silent or begins anew.
/// - The core takes the brain for lost when [`Brain::next`] is not waited on: a brain waits on it
///   beside whatever else it waits on, such as the answer of a model.
#[derive(Debug)]
pub struct Brain(Carried);

#[derive(Debug)]
enum Carried {
    Present(Box<Present>),
    Words(Box<words::Brain>),
}

impl Brain {
    /// Says hello and waits for the welcome. `uses` are the kinds the part reads or acts on.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(link: Link, program: Program, uses: Vec<Use>) -> Result<Self, SessionError> {
        Ok(Self(match link.0 {
            Way::Words(main, urgent) => Carried::Words(Box::new(
                words::Brain::open(main, urgent, program, &uses).await?,
            )),
            way @ Way::Present(_) => {
                Carried::Present(Box::new(Present::open(Link(way), program, uses).await?))
            }
        }))
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        match &self.0 {
            Carried::Present(brain) => brain.now(),
            Carried::Words(brain) => brain.now(),
        }
    }

    /// The next thing the core says, a halt before all else. A call after a [`Told::Halt`] or a
    /// [`Told::Release`] first tells the core that nothing from before it is sent any more. A call
    /// that is dropped before it ends loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Told, SessionError> {
        match &mut self.0 {
            Carried::Present(brain) => brain.next().await,
            Carried::Words(brain) => brain.next().await,
        }
    }

    /// A name that no action has had, for a new one. The brain writes it down before it sends the
    /// action under it. After a new start it sends or asks under the names that it wrote down
    /// before it takes a new one, which keeps them from being given out again.
    ///
    /// # Errors
    ///
    /// Before [`Told::Ready`], and over the present contract, whose names come from
    /// [`Told::Start`].
    pub fn key(&self) -> Result<Key, SessionError> {
        match &self.0 {
            Carried::Present(_) => Err(SessionError::Misuse(
                "the names of this link come from Told::Start",
            )),
            Carried::Words(brain) => brain.key(),
        }
    }

    /// Asks for an action.
    ///
    /// # Errors
    ///
    /// When the core is lost or the action is too large.
    pub async fn send(&self, request: Request) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.send(request).await,
            Carried::Words(brain) => brain.send(request),
        }
    }

    /// Asks that an action stop.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn cancel(&self, key: &Key) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.cancel(key).await,
            Carried::Words(brain) => brain.cancel(key),
        }
    }

    /// Asks what became of an action; its output comes again from `output_from` when it runs.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn ask(&self, key: &Key, output_from: u64) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.ask(key, output_from).await,
            Carried::Words(brain) => brain.ask(key, output_from),
        }
    }

    /// Writes a record of any size. `held` are the inputs that it holds and `settled` the keys of
    /// actions it is done with, at most 256 of each over the Link contract. A [`Told::Stored`] or
    /// a [`Told::NotStored`] answers; no other write is sent before.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn write_record(
        &self,
        number: u64,
        data: &[u8],
        held: &[u64],
        settled: &[Key],
    ) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.write_record(number, data, held, settled).await,
            Carried::Words(brain) => brain.keep(number, false, data, held, settled),
        }
    }

    /// Writes a snapshot of any size that stands for all records up to `up_to`.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn write_snapshot(&self, up_to: u64, data: &[u8]) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.write_snapshot(up_to, data).await,
            Carried::Words(brain) => brain.keep(up_to, true, data, &[], &[]),
        }
    }

    /// Sends one piece of the output that flows to the action under `key`, at most 1 MiB.
    ///
    /// # Errors
    ///
    /// When the core is lost or the piece is too large.
    pub async fn send_piece(
        &self,
        key: &Key,
        position: u64,
        next_position: u64,
        data: Bytes,
        last: bool,
    ) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => {
                brain
                    .send_piece(key, position, next_position, data, last)
                    .await
            }
            Carried::Words(brain) => brain.send_piece(key, position, next_position, data, last),
        }
    }

    /// Says what the brain is doing, once after [`Told::CaughtUp`] and then with each change.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn report(
        &self,
        activity: Activity,
        message: &str,
        no_work: bool,
        cause: Option<Cause>,
    ) -> Result<(), SessionError> {
        match &self.0 {
            Carried::Present(brain) => brain.report(activity, message, no_work, cause).await,
            Carried::Words(brain) => brain.report(activity, message, no_work, cause),
        }
    }

    /// Says what one call of a model used, once for each call, also for one that brought no answer. It comes before the
    /// write of the answer. A core that does not take it is not told.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn used(&self, used: ModelUse) -> Result<(), SessionError> {
        let used = used.named()?;
        match &self.0 {
            Carried::Present(brain) => {
                let report = wire::ModelUseReport { r#use: Some(used) };
                brain
                    .say(plugin_to_core::Message::ModelUseReport(report))
                    .await
            }
            Carried::Words(brain) => brain.used(&used),
        }
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        match self.0 {
            Carried::Present(brain) => brain.close().await,
            Carried::Words(brain) => brain.close().await,
        }
    }
}

/// A brain's way over the present contract.
#[derive(Debug)]
struct Present {
    session: Session,
    outbox: Outbox,
    /// The parts of a snapshot or a record that have come; nothing else comes in between.
    part: Vec<u8>,
    /// The devices as the core last listed them, and whether the body is halted.
    devices: Vec<Device>,
    halted: bool,
    /// The epoch of a halt or a release that the brain has heard and the core has not been told.
    stopping: Option<u64>,
}

impl Present {
    /// Says hello and waits for the welcome. `uses` are the kinds the part reads or acts on.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(link: Link, program: Program, uses: Vec<Use>) -> Result<Self, SessionError> {
        let mut kinds: Vec<Kind> = Vec::with_capacity(uses.len());
        for used in uses {
            if kinds.iter().all(|kind| kind.name() != used.kind.name()) {
                kinds.push(used.kind);
            }
        }
        let link = link.present()?;
        let session = connection::join(link, program, wire::Role::Brain, &kinds).await?;
        let outbox = session.outbox();
        Ok(Self {
            session,
            outbox,
            part: Vec::new(),
            devices: Vec::new(),
            halted: false,
            stopping: None,
        })
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        Moment::of(self.session.clock().now_ns())
    }

    /// The next thing the core says, a halt before all else. A call after a [`Told::Halt`] or a
    /// [`Told::Release`] first tells the core that nothing from before it is sent any more. A call
    /// that is dropped before it ends loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Told, SessionError> {
        self.answer_stop().await?;
        loop {
            let told = match self.session.next().await? {
                session::Event::Halt { epoch } => {
                    self.stopping = Some(epoch);
                    Some(Told::Halt)
                }
                session::Event::Release {
                    device_numbers,
                    epoch,
                    handed_over,
                } => {
                    self.stopping = Some(epoch);
                    let numbers = device_numbers.into_iter();
                    Some(Told::Release {
                        devices: numbers.filter_map(|n| n.try_into().ok()).collect(),
                        handed_over,
                    })
                }
                session::Event::Lent(event, lent) => {
                    Some(Told::Observed(observed(event, Some(lent))?))
                }
                session::Event::Message(said) => self.hear(said)?,
                session::Event::Act(_) | session::Event::Piece(_) | session::Event::Cut(_) => {
                    return Err(SessionError::Broken("an action for a brain"));
                }
                _ => return Err(SessionError::Broken("an event that is not known")),
            };
            if let Some(told) = told {
                return Ok(told);
            }
        }
    }

    async fn answer_stop(&mut self) -> Result<(), SessionError> {
        if let Some(epoch) = self.stopping {
            self.session.halt_done(epoch).await?;
            self.stopping = None;
        }
        Ok(())
    }

    fn listed(&self) -> Told {
        let mut devices = self.devices.clone();
        if self.halted {
            for device in &mut devices {
                device.state = State::Halted;
            }
        }
        Told::Devices(devices)
    }

    /// Takes in one part, and gives the whole with the last one.
    fn assemble(&mut self, part: Option<wire::StatePart>) -> Option<Vec<u8>> {
        let part = part.unwrap_or_default();
        self.part.extend_from_slice(&part.data);
        part.last.then(|| std::mem::take(&mut self.part))
    }

    fn hear(&mut self, said: core_to_plugin::Message) -> Result<Option<Told>, SessionError> {
        use core_to_plugin::Message as Said;
        let action = |repeat_key: &str, news| -> Result<Option<Told>, SessionError> {
            Ok(Some(Told::Action {
                key: key(repeat_key)?,
                news,
            }))
        };
        Ok(Some(match said {
            Said::BrainStart(start) => Told::Start {
                keys: Keys::of(&start.key_prefix),
                next_record: start.next_record,
            },
            Said::StateSnapshot(snapshot) => {
                let last_record = snapshot.last_record;
                let whole = self.assemble(snapshot.part);
                return Ok(whole.map(|data| Told::Snapshot { last_record, data }));
            }
            Said::StateRecord(record) => {
                let number = record.number;
                let whole = self.assemble(record.part);
                return Ok(whole.map(|data| Told::Record { number, data }));
            }
            Said::CaughtUp(_) => Told::CaughtUp,
            Said::BodyState(body) => {
                let changed = self.halted != body.halted;
                self.halted = body.halted;
                if !changed || self.devices.is_empty() {
                    return Ok(None);
                }
                self.listed()
            }
            Said::DeviceList(list) => {
                let devices = list.devices.into_iter().map(Device::from_wire);
                let devices = devices.collect::<Option<_>>();
                self.devices = devices.ok_or(SessionError::Broken("a device number too large"))?;
                self.listed()
            }
            Said::StreamEvent(event) => Told::Observed(observed(event, None)?),
            Said::Input(input) => match inputted(input)? {
                Some(input) => Told::Input(input),
                None => return Ok(None),
            },
            Said::ActionAccepted(accepted) => {
                return action(&accepted.repeat_key, News::Sent);
            }
            Said::ActionRefused(refused) => {
                let news = News::NotStarted {
                    why: refusal(refused.refusal()),
                    text: refused.reason,
                };
                return action(&refused.repeat_key, news);
            }
            Said::ActionState(state) => {
                use action_state::State;
                let news = match state.state {
                    Some(State::Ended(end)) => News::of(end),
                    Some(State::Running(running)) => News::Running {
                        detail: running.detail,
                    },
                    Some(State::NotKnownYet(_)) => News::NotKnownYet,
                    Some(State::NotStarted(_)) => News::not_started(),
                    None => return Ok(None),
                };
                return action(&state.repeat_key, news);
            }
            Said::ActionOutput(output) => {
                let piece = output.piece.unwrap_or_default();
                let news = News::Output {
                    stream: piece.stream,
                    offset: piece.offset,
                    next_offset: piece.next_offset,
                    data: piece.data,
                };
                return action(&output.repeat_key, news);
            }
            Said::ActionEnd(end) => {
                let news = News::of(end.end.unwrap_or_default());
                return action(&end.repeat_key, news);
            }
            Said::StateStored(stored) => {
                use state_stored::What;
                match stored.what {
                    Some(What::Record(number)) => Told::Stored(Write::Record(number)),
                    Some(What::SnapshotUpTo(up_to)) => Told::Stored(Write::Snapshot(up_to)),
                    None => return Ok(None),
                }
            }
            Said::StateRefused(refused) => {
                use state_refused::What;
                let why = match refused.refusal() {
                    wire::StateRefusal::DiskFull => NotStored::DiskFull,
                    wire::StateRefusal::Number => NotStored::Number,
                    wire::StateRefusal::OpenKey => NotStored::OpenKey,
                    wire::StateRefusal::Unspecified => NotStored::Other,
                };
                let write = match refused.what {
                    Some(What::Record(number)) => Write::Record(number),
                    Some(What::SnapshotUpTo(up_to)) => Write::Snapshot(up_to),
                    None => return Ok(None),
                };
                Told::NotStored {
                    write,
                    why,
                    reason: refused.reason,
                }
            }
            Said::OutputReached(reached) => Told::Reached {
                key: key(&reached.repeat_key)?,
                position: reached.position,
            },
            Said::PieceRefused(refused) => Told::PieceRefused {
                key: key(&refused.repeat_key)?,
                position: refused.position,
                reason: refused.reason,
            },
            _ => return Ok(None),
        }))
    }

    async fn say(&self, message: plugin_to_core::Message) -> Result<(), SessionError> {
        self.outbox.send(message).await
    }

    /// Asks for an action.
    ///
    /// # Errors
    ///
    /// When the core is lost or the action is too large.
    pub async fn send(&self, request: Request) -> Result<(), SessionError> {
        let content = core_wire::ActionContent {
            device: request.device,
            r#type: request.action,
            arguments: request.arguments,
            observation: request.seen.map_or(0, Seen::sequence),
        };
        let valid_for_ms = u32::try_from(request.valid_for.as_millis())
            .map_err(|_| SessionError::Misuse("a time to wait too long to say"))?;
        self.say(plugin_to_core::Message::SendAction(wire::SendAction {
            content: content.encode_to_vec().into(),
            run_id: self.session.welcome().run_id.clone(),
            device_number: request.device_number,
            epoch: request.epoch,
            valid_for_ms,
            repeat_key: request.key.to_string(),
        }))
        .await
    }

    /// Asks that an action stop.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn cancel(&self, key: &Key) -> Result<(), SessionError> {
        let cancel = wire::CancelAction {
            repeat_key: key.to_string(),
        };
        self.say(plugin_to_core::Message::CancelAction(cancel))
            .await
    }

    /// Asks what became of an action; its output comes again from `output_from` when it runs.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn ask(&self, key: &Key, output_from: u64) -> Result<(), SessionError> {
        let ask = wire::AskAction {
            repeat_key: key.to_string(),
            output_from,
        };
        self.say(plugin_to_core::Message::AskAction(ask)).await
    }

    /// Writes a record of any size. `held` are the inputs that it holds and `settled` the keys of
    /// actions it is done with. A [`Told::Stored`] or a [`Told::NotStored`] answers; no other
    /// write is sent before.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn write_record(
        &self,
        number: u64,
        data: &[u8],
        held: &[u64],
        settled: &[Key],
    ) -> Result<(), SessionError> {
        let what = state_write::What::Record(number);
        self.write(what, data, held, settled).await
    }

    /// Writes a snapshot of any size that stands for all records up to `up_to`.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn write_snapshot(&self, up_to: u64, data: &[u8]) -> Result<(), SessionError> {
        let what = state_write::What::SnapshotUpTo(up_to);
        self.write(what, data, &[], &[]).await
    }

    async fn write(
        &self,
        what: state_write::What,
        data: &[u8],
        held: &[u64],
        settled: &[Key],
    ) -> Result<(), SessionError> {
        let mut rest = data;
        loop {
            let (part, after) = rest.split_at(rest.len().min(STATE_PART));
            rest = after;
            let last = rest.is_empty();
            let write = wire::StateWrite {
                what: Some(what),
                part: Some(wire::StatePart {
                    data: Bytes::copy_from_slice(part),
                    last,
                }),
                // With the last part alone.
                held_inputs: if last { held.to_vec() } else { Vec::new() },
                settled_keys: if last {
                    settled.iter().map(Key::to_string).collect()
                } else {
                    Vec::new()
                },
            };
            self.say(plugin_to_core::Message::StateWrite(write)).await?;
            if last {
                return Ok(());
            }
        }
    }

    /// Sends one piece of the output that flows to the action under `key`, at most 1 MiB.
    ///
    /// # Errors
    ///
    /// When the core is lost or the piece is too large.
    pub async fn send_piece(
        &self,
        key: &Key,
        position: u64,
        next_position: u64,
        data: Bytes,
        last: bool,
    ) -> Result<(), SessionError> {
        let piece = core_wire::Piece {
            position,
            next_position,
            data,
            last,
        };
        self.say(plugin_to_core::Message::SendPiece(wire::SendPiece {
            repeat_key: key.to_string(),
            piece: Some(piece),
        }))
        .await
    }

    /// Says what the brain is doing, once after [`Told::CaughtUp`] and then with each change.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn report(
        &self,
        activity: Activity,
        message: &str,
        no_work: bool,
        cause: Option<Cause>,
    ) -> Result<(), SessionError> {
        use core_wire::BrainActivity as Wire;
        let activity = match activity {
            Activity::Idle => Wire::Idle,
            Activity::Working => Wire::Working,
            Activity::WaitingForModel => Wire::WaitingForModel,
            Activity::WaitingForDisk => Wire::WaitingForDisk,
            Activity::Stuck => Wire::Stuck,
        };
        let cause = match cause {
            None => text_wire::Cause::Unspecified,
            Some(Cause::KeyRefused) => text_wire::Cause::KeyRefused,
            Some(Cause::BalanceEmpty) => text_wire::Cause::BalanceEmpty,
            Some(Cause::UsageLimit) => text_wire::Cause::UsageLimit,
            Some(Cause::Other) => text_wire::Cause::Other,
        };
        self.say(plugin_to_core::Message::BrainReport(wire::BrainReport {
            activity: activity.into(),
            message: message.to_owned(),
            no_work,
            cause: cause.into(),
        }))
        .await
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(mut self) {
        // An error says that the core is gone, and so that nobody waits for the answer.
        let _ = self.answer_stop().await;
        self.session.close().await;
    }
}

fn observed(
    event: core_wire::StreamEvent,
    lent: Option<crate::pool::Lent>,
) -> Result<Observation, SessionError> {
    Observation::from_wire(event, lent).ok_or(SessionError::Broken("a device number too large"))
}

fn refusal(wire: wire::Refusal) -> Why {
    use wire::Refusal as W;
    match wire {
        W::Invalid => Why::Invalid,
        W::Gone => Why::NoDevice,
        W::OldEpoch => Why::OldEpoch,
        W::NotHeld => Why::NotHeld,
        W::NoSuchType => Why::NoType,
        W::Halted => Why::Halted,
        W::Away => Why::Away,
        W::TooManyOpen => Why::Busy,
        W::DiskFull => Why::NoRoom,
        W::KeyUsed => Why::KeyUsed,
        W::Denied => Why::Denied,
        W::Unspecified => Why::Unspecified,
    }
}

fn inputted(input: wire::Input) -> Result<Option<Input>, SessionError> {
    let Some(what) = input.what else {
        return Ok(None);
    };
    let what = match what {
        input::What::Said(said) => {
            let trusted = said.trust() == core_wire::Trust::Trusted;
            let heard = said.heard.unwrap_or_default();
            let attachments = heard.attachments.into_iter().map(|one| Attachment {
                media_type: one.media_type,
                name: one.name,
                data: one.data,
            });
            Inputted::Said {
                source: said.source,
                trusted,
                text: heard.text,
                attachments: attachments.collect(),
            }
        }
        input::What::Cancel(cancel) => Inputted::Cancel {
            reason: cancel.reason,
        },
        input::What::Halted(halted) => Inputted::Halted {
            by: halted.by,
            reason: halted.reason,
        },
        input::What::LateAnswer(late) => {
            let news = match late.answer {
                Some(late_answer::Answer::Ended(end)) => News::of(end),
                Some(late_answer::Answer::Running(running)) => News::Running {
                    detail: running.detail,
                },
                Some(late_answer::Answer::NotStarted(_)) => News::not_started(),
                None => return Ok(None),
            };
            Inputted::Late {
                key: key(&late.repeat_key)?,
                news,
            }
        }
    };
    Ok(Some(Input {
        number: input.number,
        at: u64::try_from(input.at_ns)
            .ok()
            .filter(|ns| *ns > 0)
            .and_then(|ns| UNIX_EPOCH.checked_add(Duration::from_nanos(ns))),
        what,
    }))
}
