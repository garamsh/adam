//! What a part that gives devices says and hears: it registers units, does the actions it is sent,
//! and says what became of them. [`Connection::next`] is called in the loop that does the part's
//! work.

use bytes::Bytes;

use crate::device::{Kind, Mark, Observation, Seen, State, Unit};
use crate::end::{End, Why};
use crate::key::{Key, Origin};
use crate::link::Link;
use crate::moment::Moment;
use crate::session::SessionError;

pub(crate) mod words;

/// Most bytes of one piece of output.
pub(crate) const PIECE: usize = 1 << 20;

/// What a part says of itself when it connects.
#[derive(Clone, Debug)]
pub struct Program {
    /// The program's name.
    pub name: String,
    /// Its version.
    pub version: String,
}

/// One sending of an action, which is what is answered.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sending {
    key: Key,
    retry: u32,
}

impl Sending {
    /// The action's name.
    pub fn key(&self) -> &Key {
        &self.key
    }

    /// Which sending of the action it is, from 1.
    pub fn number(&self) -> u32 {
        // The Link counts the sendings before this one.
        self.retry.saturating_add(1)
    }
}

/// An action that passed the receiver's check.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Action {
    /// Which sending of which action.
    pub sending: Sending,
    /// The part's number of the device.
    pub device: u32,
    /// The action type.
    pub action: String,
    /// The kind's message for it, serialized. The module of the kind reads it.
    pub arguments: Bytes,
    /// It does not start after this.
    pub start_before: Moment,
    /// What it was decided from, where it says.
    pub seen: Option<Seen>,
}

/// A piece of an output that flows, after its action and in order.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Piece {
    /// The sending that opened the output.
    pub sending: Sending,
    /// Where it begins, in the kind's unit.
    pub position: u64,
    /// Where it ends.
    pub next_position: u64,
    /// The kind's message, serialized.
    pub data: Bytes,
    /// No more pieces follow.
    pub last: bool,
}

/// The actions and devices that are not confirmed to have stopped.
#[derive(Clone, Debug, Default)]
pub struct Unsure {
    /// Actions, each with why.
    pub actions: Vec<(Key, String)>,
}

/// What a part that gives devices hears.
#[derive(Debug)]
#[non_exhaustive]
pub enum Event {
    /// A unit is registered.
    Registered {
        /// The unit.
        unit: String,
        /// The mark to keep from now on, beside the memory of its actions. Where it is another one
        /// than the part had, that memory is of no use any more. Nothing is started before it is
        /// written down.
        mark: Mark,
    },
    /// A unit is not taken.
    Refused {
        /// The unit.
        unit: String,
        /// Why, in one sentence.
        reason: String,
    },
    /// The core is not heard of any more: the part makes these devices safe by itself, also those
    /// that do nothing. Nothing answers it. Where [`Connection::next`] fails, the same holds of all
    /// devices.
    Lost {
        /// Their numbers.
        devices: Vec<u32>,
    },
    /// An action to do. One whose key the part remembers having run is answered with what it
    /// remembers, and does not run again: after a new start the core may send it once more, which
    /// only the part's memory shows.
    Act(Action),
    /// A piece of an output that flows.
    Piece(Piece),
    /// Stop this one, and say how it ended with [`Reporter::ended`].
    Stop {
        /// Which.
        sending: Sending,
        /// Why.
        why: Why,
    },
    /// The body is halted. The part stops what its kind says and calls [`Connection::stopped`].
    Halt {
        /// The new epoch.
        epoch: u64,
    },
    /// Who used these devices is gone or another. Answered by [`Connection::stopped`] too.
    Release {
        /// Their numbers.
        devices: Vec<u32>,
        /// The new epoch.
        epoch: u64,
        /// Another one has them now.
        handed_over: bool,
    },
    /// What became of this one? Answered by [`Reporter::running`], [`Reporter::ended`] or
    /// [`Reporter::not_started`]; who cannot tell ends it with [`Outcome::Unknown`].
    Ask {
        /// Which.
        sending: Sending,
        /// The number of its device.
        device: u32,
        /// The action type.
        action: String,
        /// When it runs, its output is sent from this position on.
        output_from: u64,
    },
    /// These actions are let go of. Answered by [`Reporter::forgotten`].
    Forget {
        /// The unit.
        unit: String,
        /// Which.
        keys: Vec<Key>,
    },
    /// Everything kept of one brain's actions is deleted. Answered by [`Reporter::erased`].
    Erase {
        /// The unit.
        unit: String,
        /// Whose.
        origin: Origin,
    },
}

/// Says to the core what became of things, from anywhere in the part.
///
/// A report and a piece of output are on their way when the call returns, not yet written. A piece goes when the core has room for it, which it says to [`Connection::next`],
/// an end goes behind the pieces of its action, and [`Reporter::output`] waits only when some
/// mebibytes wait for room. So a part that prints that much does it beside the loop that calls
/// `next`. [`Connection::close`] waits for what can go; what still waits for room is dropped, and
/// the core asks for it in the next session. What a device observed, which is not kept, and the
/// words that say what a device is or became return once they are written.
#[derive(Clone, Debug)]
pub struct Reporter(words::Reporter);

impl Reporter {
    /// The action started and goes on. `detail` is the kind's message for that, or empty.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn running(&self, sending: &Sending, detail: Bytes) -> Result<(), SessionError> {
        self.0.running(sending, detail).await
    }

    /// One piece of what a running action puts out, at most 1 MiB. `offset` and `next_offset` count
    /// in the kind's unit; `data` is the kind's message for the stream. Output of any length goes
    /// through the module of the kind, which cuts it.
    ///
    /// # Errors
    ///
    /// When the core is lost or the piece is too large.
    pub async fn output(
        &self,
        sending: &Sending,
        stream: &str,
        offset: u64,
        next_offset: u64,
        data: Bytes,
    ) -> Result<(), SessionError> {
        self.0
            .output(sending, stream, offset, next_offset, data)
            .await
    }

    /// Bytes of an output that flows, as they are, from `offset` on and of any length. While there
    /// is no session they are left out. An action
    /// whose output has to arrive whole, as a file that is read, is then not said done: its end
    /// says that it was cut off.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn bytes(
        &self,
        sending: &Sending,
        offset: u64,
        data: Bytes,
    ) -> Result<(), SessionError> {
        let next = offset.saturating_add(data.len() as u64);
        self.0.output(sending, "", offset, next, data).await
    }

    /// The action had started, and this is how it ended. An end too large to ever arrive goes out
    /// as one that nobody can tell, and says so.
    ///
    /// # Errors
    ///
    /// When the core is lost, or the reason is one of an action that did not start. Nothing is
    /// sent then.
    pub async fn ended(&self, sending: &Sending, end: End) -> Result<(), SessionError> {
        self.0.ended(sending, end).await
    }

    /// The sending did not start and never will. A promise and not a look: who cannot make sure
    /// ends it with [`Outcome::Unknown`].
    ///
    /// # Errors
    ///
    /// When the core is lost, the reason is one of an action that had started, or the sending was
    /// said to run. Nothing is sent then.
    pub async fn not_started(
        &self,
        sending: &Sending,
        why: Why,
        text: impl Into<String>,
    ) -> Result<(), SessionError> {
        self.0.not_started(sending, why, text.into()).await
    }

    /// An output that flows has been applied up to this position.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn reached(&self, sending: &Sending, position: u64) -> Result<(), SessionError> {
        self.0.reached(sending, position).await
    }

    /// From now on no action holds that was decided from what this device showed so far. Its next
    /// event has a higher generation.
    ///
    /// # Errors
    ///
    /// When the device is not registered.
    pub fn outdate(&self, device: u32) -> Result<(), SessionError> {
        self.0.outdate(device)
    }

    /// Says whether these devices can be used now. While a person has one every action on it is
    /// refused.
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is not registered, or the state is [`State::Halted`].
    pub async fn state(&self, devices: &[u32], state: State) -> Result<(), SessionError> {
        self.0.state(devices, state).await
    }

    /// An event of a device.
    ///
    /// # Errors
    ///
    /// When the core is lost, the device is not registered, the event is too large, or it says
    /// what only the core says.
    pub async fn observe(&self, observation: Observation) -> Result<(), SessionError> {
        self.0.observe(observation).await
    }

    /// What the unit kept of these actions is deleted.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn forgotten(&self, unit: &str, keys: &[Key]) -> Result<(), SessionError> {
        self.0.forgotten(unit, keys).await
    }

    /// Nothing is left of the actions of this brain.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn erased(&self, unit: &str, origin: &Origin) -> Result<(), SessionError> {
        self.0.erased(unit, origin).await
    }
}

/// The way of a part that gives devices to the core.
#[derive(Debug)]
pub struct Connection(words::Connection);

impl Connection {
    /// Says hello and waits for the welcome. `gives` are the kinds of the devices the part has.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(
        link: Link,
        program: Program,
        gives: Vec<Kind>,
    ) -> Result<Self, SessionError> {
        let words = words::Connection::open(link.main, link.urgent, program, &gives).await?;
        Ok(Self(words))
    }

    /// Reports from anywhere. No halt is seen while a report waits, so a part that says much does
    /// it in another task than [`Connection::next`].
    pub fn reporter(&self) -> Reporter {
        Reporter(self.0.reporter())
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        self.0.now()
    }

    /// Registers a unit. The answer is an [`Event::Registered`] or an [`Event::Refused`].
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is of a kind that the part did not say it gives, or its
    /// number is 0 or another one's.
    pub async fn register(&mut self, unit: Unit) -> Result<(), SessionError> {
        self.0.register(unit).await
    }

    /// The next thing the core says, a halt before all else. A call that is dropped before it ends
    /// loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Event, SessionError> {
        self.0.next().await
    }

    /// Every action of the devices has stopped, except the ones it is not sure of. The answer to an
    /// [`Event::Halt`] and an [`Event::Release`].
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn stopped(&mut self, epoch: u64, unsure: Unsure) -> Result<(), SessionError> {
        self.stopped_unsure_of(epoch, unsure, &[]).await
    }

    /// As [`Connection::stopped`], and names the devices that did not confirm that they are still,
    /// with an action or without one.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn stopped_unsure_of(
        &mut self,
        epoch: u64,
        unsure: Unsure,
        devices: &[u32],
    ) -> Result<(), SessionError> {
        self.0.stopped(epoch, unsure, devices).await
    }

    /// Halts the body, where the spec lets this part.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn request_halt(&mut self, reason: &str) -> Result<(), SessionError> {
        self.0.request_halt(reason).await
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        self.0.close().await;
    }
}
