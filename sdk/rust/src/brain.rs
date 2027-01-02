//! What a part that uses devices says and hears: a brain takes up its state, hears what happened,
//! sends actions and writes down what it remembers. [`Brain::next`] is called in the loop that does
//! the part's work.

use std::time::{Duration, SystemTime};

use bytes::Bytes;

use crate::connection::Program;
use crate::device::{Device, Observation, Seen, Use};
use crate::end::{End, Why};
use crate::key::Key;
use crate::link::Link;
use crate::moment::Moment;
use crate::session::SessionError;

mod words;

/// How long an action may wait before it starts, where the brain does not say.
const VALID_FOR: Duration = Duration::from_secs(10);

/// An action that a brain asks for.
#[derive(Clone, Debug)]
pub struct Request {
    key: Key,
    device_number: u64,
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
        /// Why.
        why: Why,
        /// In one sentence, or empty.
        text: String,
    },
    /// It runs. `detail` is the kind's message for that.
    Running {
        /// Serialized, may be empty.
        detail: Bytes,
    },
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

/// What the core says to a brain.
#[derive(Debug)]
#[non_exhaustive]
pub enum Told {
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
    /// Right before [`Told::CaughtUp`]: the number of the next record.
    Ready {
        /// The number of the next record.
        next_record: u64,
        /// What the brain uses and no part had registered yet, as the spec names it. Empty from a core that
        /// does not say.
        unregistered: Vec<String>,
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
    /// The body is halted, and each device is [`State::Halted`].
    Halt,
}

/// A brain's way to the core.
///
/// - The state and the devices come first, then [`Told::Ready`] and [`Told::CaughtUp`].
/// - An action's name comes from [`Brain::key`].
/// - A halt is heard as [`Told::Halt`] beside the devices that are [`State::Halted`]; the devices
///   say what the brain holds.
/// - [`Brain::next`] fails with [`SessionError::CoreLost`] when the core is silent or begins anew.
/// - The core takes the brain for lost when [`Brain::next`] is not waited on: a brain waits on it
///   beside whatever else it waits on, such as the answer of a model.
#[derive(Debug)]
pub struct Brain(words::Brain);

impl Brain {
    /// Says hello and waits for the welcome. `uses` are the kinds the part reads or acts on.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(link: Link, program: Program, uses: Vec<Use>) -> Result<Self, SessionError> {
        let words = words::Brain::open(link.main, link.urgent, program, &uses).await?;
        Ok(Self(words))
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        self.0.now()
    }

    /// The next thing the core says, a halt before all else. A call that is dropped before it ends
    /// loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Told, SessionError> {
        self.0.next().await
    }

    /// A name that no action has had, for a new one. The brain writes it down before it sends the
    /// action under it. After a new start it sends or asks under the names that it wrote down
    /// before it takes a new one, which keeps them from being given out again.
    ///
    /// # Errors
    ///
    /// Before [`Told::Ready`].
    pub fn key(&self) -> Result<Key, SessionError> {
        self.0.key()
    }

    /// Asks for an action.
    ///
    /// # Errors
    ///
    /// When the core is lost or the action is too large.
    pub async fn send(&self, request: Request) -> Result<(), SessionError> {
        self.0.send(request)
    }

    /// Asks that an action stop.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn cancel(&self, key: &Key) -> Result<(), SessionError> {
        self.0.cancel(key)
    }

    /// Asks what became of an action; its output comes again from `output_from` when it runs.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn ask(&self, key: &Key, output_from: u64) -> Result<(), SessionError> {
        self.0.ask(key, output_from)
    }

    /// Writes a record of any size. `held` are the inputs that it holds and `settled` the keys of
    /// actions it is done with, at most 256 of each. A [`Told::Stored`] or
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
        self.0.keep(number, false, data, held, settled)
    }

    /// Writes a snapshot of any size that stands for all records up to `up_to`.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn write_snapshot(&self, up_to: u64, data: &[u8]) -> Result<(), SessionError> {
        self.0.keep(up_to, true, data, &[], &[])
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
        self.0.send_piece(key, position, next_position, data, last)
    }

    /// Says what the brain is doing, once after [`Told::CaughtUp`] and then with each change. The core is
    /// told only whether the brain is busy: `message` and `cause` are shown by no host in this release.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn report(
        &self,
        activity: Activity,
        _message: &str,
        no_work: bool,
        _cause: Option<Cause>,
    ) -> Result<(), SessionError> {
        self.0.report(activity, no_work)
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        self.0.close().await;
    }
}
