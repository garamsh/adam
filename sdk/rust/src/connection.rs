//! What a part that gives devices says and hears: it registers units, does the actions it is sent,
//! and says what became of them. [`Connection::next`] is called in the loop that does the part's
//! work.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::plugin::v1beta1 as wire;
use adam_contract::plugin::v1beta1::{
    action_report::Report, core_to_plugin, open_answer::Answer, plugin_to_core,
};
use bytes::Bytes;
use prost::Message;

use crate::device::{Kind, Mark, Observation, Reach, Seen, State, Unit};
use crate::end::{End, Outcome, Read, Why};
use crate::key::{Key, Origin};
use crate::link::{Link, Way};
use crate::moment::Moment;
use crate::session::{self, CONTRACT, Outbox, Session, SessionError};
use adam_sdk_old::frame::MAX_FRAME;
use adam_sdk_old::receive;

pub(crate) mod words;

/// What a message holds beside its content.
const BESIDE: usize = 4096;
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

pub(crate) async fn join(
    link: adam_sdk_old::link::Link,
    program: Program,
    role: wire::Role,
    kinds: &[Kind],
) -> Result<Session, SessionError> {
    let packages = kinds.iter().map(|kind| kind.present().cloned());
    let packages: Vec<_> = packages.collect::<Result<_, _>>()?;
    let hello = wire::Hello {
        contract: CONTRACT.to_owned(),
        program: program.name,
        version: program.version,
        role: role.into(),
        kinds: packages
            .iter()
            .map(|package| package.version.clone())
            .collect(),
        features: Vec::new(),
    };
    Session::join(link, hello, packages).await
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

pub(crate) fn key(text: &str) -> Result<Key, SessionError> {
    text.parse()
        .map_err(|_| SessionError::Broken("a repeat key that is none"))
}

fn sending(repeat_key: &str, retry: u32) -> Result<Sending, SessionError> {
    Ok(Sending {
        key: key(repeat_key)?,
        retry,
    })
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
    /// A unit was taken out.
    TakenOut {
        /// The unit.
        unit: String,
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

/// A unit that was offered and not answered.
#[derive(Debug)]
struct Offered {
    mark: Mark,
    devices: Vec<u32>,
    names: Vec<String>,
}

/// One registered device.
#[derive(Debug)]
struct Known {
    unit: String,
    name: String,
    /// The core's number.
    core: u64,
    state: State,
}

/// Why an answer is owed in other words than a report.
#[derive(Clone, Copy, Debug)]
enum Owed {
    /// It was asked about after a new start.
    Answer,
    /// Its output was asked for again; that it runs is known.
    Nothing,
}

/// What the part and the core have said, as far as the two words differ.
#[derive(Debug, Default)]
struct Book {
    offered: HashMap<String, VecDeque<Offered>>,
    /// By the part's number.
    devices: HashMap<u32, Known>,
    open: HashMap<Sending, (u32, String)>,
    owed: HashMap<Sending, Owed>,
    /// How an output that was cut off has ended.
    cut: HashMap<Sending, core_wire::End>,
}

impl Book {
    fn part_number(&self, core: u64) -> Option<u32> {
        let mut devices = self.devices.iter();
        devices.find_map(|(number, known)| (known.core == core).then_some(*number))
    }

    fn core_number(&self, part: u32) -> Result<u64, SessionError> {
        let known = self.devices.get(&part);
        let known = known.ok_or(SessionError::Misuse("a device that is not registered"))?;
        Ok(known.core)
    }

    fn named(&self, name: &str) -> Result<u32, SessionError> {
        let mut devices = self.devices.iter();
        devices
            .find_map(|(number, known)| (known.name == name).then_some(*number))
            .ok_or(SessionError::Broken("a device that was not offered"))
    }

    /// The sending is over.
    fn over(&mut self, sending: &Sending) -> Option<Owed> {
        self.open.remove(sending);
        self.cut.remove(sending);
        self.owed.remove(sending)
    }
}

/// Says to the core what became of things, from anywhere in the part.
///
/// Over [`Link::words`] a report and a piece of output are on their way when the call returns, not
/// yet written. A piece goes when the core has room for it, which it says to [`Connection::next`],
/// an end goes behind the pieces of its action, and [`Reporter::output`] waits only when some
/// mebibytes wait for room. So a part that prints that much does it beside the loop that calls
/// `next`. [`Connection::close`] waits for what can go; what still waits for room is dropped, and
/// the core asks for it in the next session. What a device observed, which is not kept, and the
/// words that say what a device is or became return once they are written.
#[derive(Clone, Debug)]
pub struct Reporter(Reports);

#[derive(Clone, Debug)]
enum Reports {
    Present(Present),
    Words(words::Reporter),
}

impl Reporter {
    /// The action started and goes on. `detail` is the kind's message for that, or empty.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn running(&self, sending: &Sending, detail: Bytes) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.running(sending, detail).await,
            Reports::Words(words) => words.running(sending, detail).await,
        }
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
        match &self.0 {
            Reports::Present(present) => {
                present
                    .output(sending, stream, offset, next_offset, data)
                    .await
            }
            Reports::Words(words) => {
                words
                    .output(sending, stream, offset, next_offset, data)
                    .await
            }
        }
    }

    /// Bytes of an output that flows, as they are, from `offset` on and of any length: what an
    /// action over [`Link::words`] gives. While there is no session they are left out. An action
    /// whose output has to arrive whole, as a file that is read, is then not said done: its end
    /// says that it was cut off.
    ///
    /// # Errors
    ///
    /// When the core is lost, or the link speaks today's contract, whose pieces are messages of
    /// their kind.
    pub async fn bytes(
        &self,
        sending: &Sending,
        offset: u64,
        data: Bytes,
    ) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(_) => Err(SessionError::Misuse(
                "bytes that the contract of today cannot say",
            )),
            Reports::Words(words) => {
                let next = offset.saturating_add(data.len() as u64);
                words.output(sending, "", offset, next, data).await
            }
        }
    }

    /// The action had started, and this is how it ended. An end too large to ever arrive goes out
    /// as one that nobody can tell, and says so.
    ///
    /// # Errors
    ///
    /// When the core is lost, the reason is one of an action that did not start, or the present
    /// contract cannot say this outcome with this reason. Nothing is sent then.
    pub async fn ended(&self, sending: &Sending, end: End) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.ended(sending, end).await,
            Reports::Words(words) => words.ended(sending, end).await,
        }
    }

    /// The sending did not start and never will. A promise and not a look: who cannot make sure
    /// ends it with [`Outcome::Unknown`].
    ///
    /// # Errors
    ///
    /// When the core is lost, or the present contract cannot carry it: it has room for `why` and
    /// `text` only with [`Why::Invalid`], [`Why::Stale`] and [`Why::Taken`], and then not in the
    /// answer to an [`Event::Ask`]. Otherwise it is [`Why::Unspecified`] with no text. Nothing is
    /// sent then.
    pub async fn not_started(
        &self,
        sending: &Sending,
        why: Why,
        text: impl Into<String>,
    ) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.not_started(sending, why, text).await,
            Reports::Words(words) => words.not_started(sending, why, text.into()).await,
        }
    }

    /// An output that flows has been applied up to this position.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn reached(&self, sending: &Sending, position: u64) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.reached(sending, position).await,
            Reports::Words(words) => words.reached(sending, position).await,
        }
    }

    /// From now on no action holds that was decided from what this device showed so far. Its next
    /// event has a higher generation.
    ///
    /// # Errors
    ///
    /// When the device is not registered.
    pub fn outdate(&self, device: u32) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.outdate(device),
            Reports::Words(words) => words.outdate(device),
        }
    }

    /// Says whether these devices can be used now. While a person has one every action on it is
    /// refused. The present contract says of a whole unit alone that it is away or gone, so those
    /// two are said of all devices of a unit at once.
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is not registered, the state is [`State::Halted`], or a
    /// unit would be away or gone in part.
    pub async fn state(&self, devices: &[u32], state: State) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.state(devices, state).await,
            Reports::Words(words) => words.state(devices, state).await,
        }
    }

    /// An event of a device.
    ///
    /// # Errors
    ///
    /// When the core is lost, the device is not registered, the event is too large, or it says
    /// what only the core says.
    pub async fn observe(&self, observation: Observation) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.observe(observation).await,
            Reports::Words(words) => words.observe(observation).await,
        }
    }

    /// What the unit kept of these actions is deleted.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn forgotten(&self, unit: &str, keys: &[Key]) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.forgotten(unit, keys).await,
            Reports::Words(words) => words.forgotten(unit, keys).await,
        }
    }

    /// Nothing is left of the actions of this brain.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn erased(&self, unit: &str, origin: &Origin) -> Result<(), SessionError> {
        match &self.0 {
            Reports::Present(present) => present.erased(unit, origin).await,
            Reports::Words(words) => words.erased(unit, origin).await,
        }
    }
}

/// [`Reporter`] in the contract of today.
#[derive(Clone, Debug)]
struct Present {
    outbox: Outbox,
    book: Arc<Mutex<Book>>,
}

impl Present {
    fn book(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn say(&self, message: plugin_to_core::Message) -> Result<(), SessionError> {
        self.outbox.send(message).await
    }

    async fn report(&self, sending: &Sending, report: Report) -> Result<(), SessionError> {
        let report = wire::ActionReport {
            repeat_key: sending.key.to_string(),
            sending: sending.retry,
            report: Some(report),
        };
        self.say(plugin_to_core::Message::ActionReport(report))
            .await
    }

    async fn answer(&self, sending: &Sending, answer: Answer) -> Result<(), SessionError> {
        let answer = wire::OpenAnswer {
            repeat_key: sending.key.to_string(),
            sending: sending.retry,
            answer: Some(answer),
        };
        self.say(plugin_to_core::Message::OpenAnswer(answer)).await
    }

    /// The action started and goes on. `detail` is the kind's message for that, or empty.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn running(&self, sending: &Sending, detail: Bytes) -> Result<(), SessionError> {
        let owed = self.book().owed.remove(sending);
        let running = wire::Running { detail };
        match owed {
            Some(Owed::Answer) => self.answer(sending, Answer::Running(running)).await,
            Some(Owed::Nothing) => Ok(()),
            None => self.report(sending, Report::Running(running)).await,
        }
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
        let piece = wire::OutputPiece {
            stream: stream.to_owned(),
            offset,
            data,
            next_offset,
        };
        self.report(sending, Report::Output(piece)).await
    }

    /// The action had started, and this is how it ended. An end too large to ever arrive goes out
    /// as one that nobody can tell, and says so.
    ///
    /// # Errors
    ///
    /// When the core is lost, the reason is one of an action that did not start, or the present
    /// contract cannot say this outcome with this reason. Nothing is sent then.
    pub async fn ended(&self, sending: &Sending, end: End) -> Result<(), SessionError> {
        let cut = self.book().cut.get(sending).cloned();
        let mut wire = match cut {
            // An output that was cut off ends as the cut said, at the position it got to.
            Some(mut cut) if cut_why(&cut) == end.why => {
                cut.position = end.reached.or(Some(0));
                cut.detail = end.detail;
                cut.ended_ns = end.at.map_or(0, Moment::ns);
                if !end.text.is_empty() {
                    cut.message = end.text;
                }
                cut
            }
            _ => end.into_wire().ok_or(SessionError::Misuse(
                "an outcome and a reason that the contract cannot say together",
            ))?,
        };
        if wire.encoded_len() > MAX_FRAME - BESIDE {
            let large = "its end is too large to send";
            let unknown = End::new(Outcome::Unknown, Why::Unspecified, large);
            wire = unknown.into_wire().ok_or(SessionError::Misuse(large))?;
        }
        let owed = self.book().owed.get(sending).copied();
        let answer = match owed {
            // The answer that nobody can tell has no room for more than that.
            Some(Owed::Answer) if wire.outcome() == core_wire::Outcome::Uncertain => {
                if !wire.message.is_empty() || !wire.detail.is_empty() {
                    return Err(SessionError::Misuse(
                        "the answer to a question says nothing beside that nobody can tell",
                    ));
                }
                Some(Answer::Unknown(wire::Unknown {}))
            }
            Some(Owed::Answer) => Some(Answer::Ended(wire.clone())),
            _ => None,
        };
        self.book().over(sending);
        match answer {
            Some(answer) => self.answer(sending, answer).await,
            None => self.report(sending, Report::Ended(wire)).await,
        }
    }

    /// The sending did not start and never will. A promise and not a look: who cannot make sure
    /// ends it with [`Outcome::Unknown`].
    ///
    /// # Errors
    ///
    /// When the core is lost, or the present contract cannot carry it: it has room for `why` and
    /// `text` only with [`Why::Invalid`], [`Why::Stale`] and [`Why::Taken`], and then not in the
    /// answer to an [`Event::Ask`]. Otherwise it is [`Why::Unspecified`] with no text. Nothing is
    /// sent then.
    pub async fn not_started(
        &self,
        sending: &Sending,
        why: Why,
        text: impl Into<String>,
    ) -> Result<(), SessionError> {
        let text = text.into();
        let reason = match why {
            Why::Invalid => Some(core_wire::EndReason::Invalid),
            Why::Stale => Some(core_wire::EndReason::Stale),
            Why::Taken => Some(core_wire::EndReason::Taken),
            Why::Unspecified if text.is_empty() => None,
            _ => {
                return Err(SessionError::Misuse(
                    "a reason of no start that the contract cannot say",
                ));
            }
        };
        let asked = matches!(self.book().owed.get(sending), Some(Owed::Answer));
        if asked && reason.is_some() {
            return Err(SessionError::Misuse(
                "the answer to a question has no room for a reason",
            ));
        }
        self.book().over(sending);
        let nothing = wire::NotStarted {};
        match reason {
            _ if asked => self.answer(sending, Answer::NotStarted(nothing)).await,
            Some(reason) => {
                let end = core_wire::End {
                    outcome: core_wire::Outcome::Failed.into(),
                    reason: reason.into(),
                    message: text,
                    ..core_wire::End::default()
                };
                self.report(sending, Report::Ended(end)).await
            }
            None => self.report(sending, Report::NotStarted(nothing)).await,
        }
    }

    /// An output that flows has been applied up to this position.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn reached(&self, sending: &Sending, position: u64) -> Result<(), SessionError> {
        let report = Report::Reached(wire::Reached { position });
        self.report(sending, report).await
    }

    /// From now on no action holds that was decided from what this device showed so far. Its next
    /// event has a higher generation.
    ///
    /// # Errors
    ///
    /// When the device is not registered.
    pub fn outdate(&self, device: u32) -> Result<(), SessionError> {
        let core = self.book().core_number(device)?;
        self.outbox.outdate(core);
        Ok(())
    }

    /// Says whether these devices can be used now. While a person has one every action on it is
    /// refused. The present contract says of a whole unit alone that it is away or gone, so those
    /// two are said of all devices of a unit at once.
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is not registered, the state is [`State::Halted`], or a
    /// unit would be away or gone in part.
    pub async fn state(&self, devices: &[u32], state: State) -> Result<(), SessionError> {
        if state == State::Halted {
            return Err(SessionError::Misuse("only the core halts"));
        }
        let mut taken = Vec::new();
        let mut freed = Vec::new();
        let mut units: HashMap<String, (State, State)> = HashMap::new();
        {
            let mut book = self.book();
            for number in devices {
                book.core_number(*number)?;
            }
            for number in devices {
                let Some(known) = book.devices.get(number) else {
                    continue;
                };
                let (unit, core, before) = (known.unit.clone(), known.core, known.state);
                let mut others = book.devices.iter();
                let split =
                    matches!(state, State::Away | State::Gone) || matches!(before, State::Away);
                let whole = others.all(|(other, known)| {
                    known.unit != unit || devices.contains(other) || known.state == state
                });
                if split && !whole {
                    return Err(SessionError::Misuse("a unit away or gone in part"));
                }
                if state == State::Taken {
                    taken.push(core);
                } else if before == State::Taken {
                    freed.push(core);
                }
                units.insert(unit, (before, state));
            }
            for number in devices {
                if let Some(known) = book.devices.get_mut(number) {
                    known.state = state;
                }
            }
            if state == State::Gone {
                book.devices.retain(|_, known| known.state != State::Gone);
            }
        }
        self.outbox.taken(&taken, true);
        self.outbox.taken(&freed, false);
        for (unit, (before, now)) in units {
            let message = match (before, now) {
                (_, State::Gone) => plugin_to_core::Message::WithdrawUnit(wire::WithdrawUnit {
                    unit,
                    reason: String::new(),
                }),
                (State::Away, State::Away) => continue,
                (_, State::Away) | (State::Away, _) => {
                    plugin_to_core::Message::UnitReach(wire::UnitReach {
                        unit,
                        reachable: now != State::Away,
                    })
                }
                _ => continue,
            };
            self.say(message).await?;
        }
        Ok(())
    }

    /// An event of a device.
    ///
    /// # Errors
    ///
    /// When the core is lost, the device is not registered, the event is too large, or it says
    /// what only the core says.
    pub async fn observe(&self, observation: Observation) -> Result<(), SessionError> {
        if observation.trusted || observation.lent.is_some() {
            return Err(SessionError::Misuse(
                "a device does not say what is trusted, nor lend what it sees",
            ));
        }
        let core = self.book().core_number(observation.device)?;
        let piece = wire::StreamPiece {
            event: Some(observation.into_wire(core)),
        };
        self.say(plugin_to_core::Message::StreamPiece(piece)).await
    }

    /// What the unit kept of these actions is deleted.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn forgotten(&self, unit: &str, keys: &[Key]) -> Result<(), SessionError> {
        let forgotten = wire::ActionsForgotten {
            unit: unit.to_owned(),
            repeat_keys: keys.iter().map(Key::to_string).collect(),
        };
        let forgotten = plugin_to_core::Message::ActionsForgotten(forgotten);
        self.say(forgotten).await
    }

    /// Nothing is left of the actions of this brain.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn erased(&self, unit: &str, origin: &Origin) -> Result<(), SessionError> {
        let erased = wire::ActionsErased {
            unit: unit.to_owned(),
            key_prefix: origin.as_prefix().to_owned(),
        };
        self.say(plugin_to_core::Message::ActionsErased(erased))
            .await
    }
}

fn cut_why(cut: &core_wire::End) -> Why {
    let mut cut = cut.clone();
    // It took pieces, so it had started.
    cut.position.get_or_insert(0);
    match End::read(cut) {
        Read::Ended(end) => end.why,
        Read::NotStarted { why, .. } => why,
    }
}

/// The way of a part that gives devices to the core.
#[derive(Debug)]
pub struct Connection(Carried);

#[derive(Debug)]
enum Carried {
    Present(Box<PresentConnection>),
    Words(Box<words::Connection>),
}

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
        Ok(Self(match link.0 {
            Way::Present(link) => {
                let present = PresentConnection::open(*link, program, gives).await?;
                Carried::Present(Box::new(present))
            }
            Way::Words(main, urgent) => {
                let words = words::Connection::open(main, urgent, program, &gives).await?;
                Carried::Words(Box::new(words))
            }
        }))
    }

    /// Reports from anywhere. No halt is seen while a report waits, so a part that says much does
    /// it in another task than [`Connection::next`].
    pub fn reporter(&self) -> Reporter {
        match &self.0 {
            Carried::Present(present) => present.reporter(),
            Carried::Words(words) => Reporter(Reports::Words(words.reporter())),
        }
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        match &self.0 {
            Carried::Present(present) => present.now(),
            Carried::Words(words) => words.now(),
        }
    }

    /// Registers a unit. The answer is an [`Event::Registered`] or an [`Event::Refused`].
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is of a kind that the part did not say it gives, or its
    /// number is 0 or another one's.
    pub async fn register(&mut self, unit: Unit) -> Result<(), SessionError> {
        match &mut self.0 {
            Carried::Present(present) => present.register(unit).await,
            Carried::Words(words) => words.register(unit).await,
        }
    }

    /// The next thing the core says, a halt before all else. A call that is dropped before it ends
    /// loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Event, SessionError> {
        match &mut self.0 {
            Carried::Present(present) => present.next().await,
            Carried::Words(words) => words.next().await,
        }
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
    /// with an action or without one. Only the Link contract can say that.
    ///
    /// # Errors
    ///
    /// When the core is lost, or a device is named to a core of today's contract.
    pub async fn stopped_unsure_of(
        &mut self,
        epoch: u64,
        unsure: Unsure,
        devices: &[u32],
    ) -> Result<(), SessionError> {
        match &mut self.0 {
            Carried::Present(present) if devices.is_empty() => present.stopped(epoch, unsure).await,
            Carried::Present(_) => Err(SessionError::Misuse(
                "the contract of today cannot name a device that did not confirm",
            )),
            Carried::Words(words) => words.stopped(epoch, unsure, devices).await,
        }
    }

    /// Halts the body, where the spec lets this part.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn request_halt(&mut self, reason: &str) -> Result<(), SessionError> {
        match &mut self.0 {
            Carried::Present(present) => present.request_halt(reason).await,
            Carried::Words(words) => words.request_halt(reason).await,
        }
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        match self.0 {
            Carried::Present(present) => present.close().await,
            Carried::Words(words) => words.close().await,
        }
    }
}

/// [`Connection`] in the contract of today.
#[derive(Debug)]
struct PresentConnection {
    session: Session,
    gives: Vec<Kind>,
    reporter: Present,
    /// Events that came in one message and wait for their turn.
    waiting: VecDeque<Event>,
}

impl PresentConnection {
    /// Says hello and waits for the welcome. `gives` are the kinds of the devices the part has.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(
        link: adam_sdk_old::link::Link,
        program: Program,
        gives: Vec<Kind>,
    ) -> Result<Self, SessionError> {
        let session = join(link, program, wire::Role::Connection, &gives).await?;
        let reporter = Present {
            outbox: session.outbox(),
            book: Arc::default(),
        };
        Ok(Self {
            session,
            gives,
            reporter,
            waiting: VecDeque::new(),
        })
    }

    /// The present moment on the body's clock.
    pub fn now(&self) -> Moment {
        Moment::of(self.session.clock().now_ns())
    }

    /// Reports from anywhere. No halt is seen while a report waits, so a part that says much does
    /// it in another task than [`Connection::next`].
    pub fn reporter(&self) -> Reporter {
        Reporter(Reports::Present(self.reporter.clone()))
    }

    /// Registers a unit. The answer is an [`Event::Registered`] or an [`Event::Refused`].
    ///
    /// # Errors
    ///
    /// When the core is lost, a device is of a kind that the part did not say it gives, or its
    /// number is 0 or another one's.
    pub async fn register(&mut self, unit: Unit) -> Result<(), SessionError> {
        let full = |name: &str| match unit.name.as_str() {
            "" => name.to_owned(),
            unit => format!("{unit}.{name}"),
        };
        let mut devices = Vec::with_capacity(unit.devices.len());
        let mut numbers = Vec::with_capacity(unit.devices.len());
        for offer in &unit.devices {
            let mut gives = self.gives.iter();
            let kind = gives
                .find(|kind| kind.name() == offer.kind)
                .ok_or(SessionError::Misuse("a kind that the part did not name"))?;
            let book = self.reporter.book();
            let used = book.devices.get(&offer.number);
            if offer.number == 0
                || numbers.contains(&offer.number)
                || used.is_some_and(|known| known.unit != unit.name)
            {
                return Err(SessionError::Misuse("a device number that is not free"));
            }
            numbers.push(offer.number);
            devices.push(wire::DeviceOffer {
                name: full(&offer.name),
                kind: Some(kind.present()?.version.clone()),
                values: offer.values.clone(),
                limits: Some(offer.limits.clone().into_wire()),
                more_lasting: offer.more_lasting.clone(),
                seen_on: match offer.seen_on.as_str() {
                    "" => String::new(),
                    on => full(on),
                },
                generation: offer.generation,
            });
        }
        let reach = match unit.reach {
            Reach::InBox => wire::Reach::InBox,
            Reach::Elsewhere => wire::Reach::Elsewhere,
            Reach::ThisMachine => wire::Reach::ThisMachine,
        };
        let mark = match unit.mark.clone() {
            Some(mark) => mark,
            None => Mark::new_random().ok_or(SessionError::Misuse("no random bytes"))?,
        };
        let own = String::from_utf8(unit.own).map_err(|_| {
            SessionError::Misuse("an identity that is not text, from a part in a box")
        })?;
        let names = devices.iter().map(|device| device.name.clone()).collect();
        let offered = Offered {
            mark: mark.clone(),
            devices: numbers,
            names,
        };
        self.reporter
            .book()
            .offered
            .entry(unit.name.clone())
            .or_default()
            .push_back(offered);
        let identity = core_wire::Identity {
            own,
            mark: mark.into_bytes(),
        };
        let register = wire::RegisterUnit {
            unit: unit.name,
            identity: Some(identity),
            devices,
            reach: reach.into(),
        };
        self.session.register(register).await
    }

    /// The next thing the core says, a halt before all else. A call that is dropped before it ends
    /// loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Event, SessionError> {
        loop {
            if let Some(event) = self.waiting.pop_front() {
                return Ok(event);
            }
            let event = self.session.next().await?;
            let mut book = self.reporter.book();
            translate(&mut book, &mut self.waiting, event)?;
        }
    }

    /// Every action of the devices has stopped, except the ones it is not sure of. The answer to an
    /// [`Event::Halt`] and an [`Event::Release`].
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn stopped(&mut self, epoch: u64, unsure: Unsure) -> Result<(), SessionError> {
        let unconfirmed =
            unsure
                .actions
                .into_iter()
                .map(|(key, reason)| core_wire::UnconfirmedStop {
                    repeat_key: key.to_string(),
                    reason,
                });
        self.session
            .halt_done_except(epoch, unconfirmed.collect())
            .await
    }

    /// Halts the body, where the spec lets this part.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn request_halt(&mut self, reason: &str) -> Result<(), SessionError> {
        self.session.request_halt(reason).await
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        self.session.close().await;
    }
}

fn action(book: &mut Book, action: receive::Action) -> Result<Action, SessionError> {
    let sending = sending(&action.repeat_key, action.sending)?;
    let device = book.part_number(action.device_number);
    let device = device.ok_or(SessionError::Broken("an action for no device"))?;
    book.open
        .insert(sending.clone(), (device, action.r#type.clone()));
    Ok(Action {
        sending,
        device,
        action: action.r#type,
        arguments: action.arguments,
        start_before: Moment::of(action.expires_ns),
        seen: Seen::of(action.observation),
    })
}

/// Puts what a part has to hear of this into `waiting`.
fn translate(
    book: &mut Book,
    waiting: &mut VecDeque<Event>,
    event: session::Event,
) -> Result<(), SessionError> {
    use core_to_plugin::Message as Said;
    let heard = match event {
        session::Event::Halt { epoch } => Event::Halt { epoch },
        session::Event::Release {
            device_numbers,
            epoch,
            handed_over,
        } => {
            let numbers = device_numbers.into_iter();
            Event::Release {
                devices: numbers.filter_map(|core| book.part_number(core)).collect(),
                epoch,
                handed_over,
            }
        }
        session::Event::Act(act) => Event::Act(action(book, act)?),
        session::Event::Piece(piece) => Event::Piece(Piece {
            sending: sending(&piece.repeat_key, piece.sending)?,
            position: piece.position,
            next_position: piece.next_position,
            data: piece.data,
            last: piece.last,
        }),
        session::Event::Cut(cut) => {
            let sending = sending(&cut.repeat_key, cut.sending)?;
            let why = cut_why(&cut.end);
            book.cut.insert(sending.clone(), cut.end);
            Event::Stop { sending, why }
        }
        session::Event::Lent(..) => return Ok(()),
        session::Event::Message(said) => match said {
            Said::UnitRegistered(unit) => {
                let offered = book.offered.get_mut(&unit.unit);
                let offered = offered.and_then(VecDeque::pop_front);
                let offered = offered.ok_or(SessionError::Broken("a unit that was not offered"))?;
                book.devices.retain(|_, known| known.unit != unit.unit);
                let numbered = offered.devices.into_iter().zip(offered.names);
                for ((number, name), core) in numbered.zip(unit.device_numbers) {
                    let known = Known {
                        unit: unit.unit.clone(),
                        name,
                        core,
                        state: State::Ready,
                    };
                    book.devices.insert(number, known);
                }
                Event::Registered {
                    unit: unit.unit,
                    mark: offered.mark,
                }
            }
            Said::UnitRefused(unit) => {
                if let Some(offered) = book.offered.get_mut(&unit.unit) {
                    offered.pop_front();
                }
                Event::Refused {
                    unit: unit.unit,
                    reason: unit.reason,
                }
            }
            Said::UnitTakenOut(unit) => {
                book.devices.retain(|_, known| known.unit != unit.unit);
                Event::TakenOut { unit: unit.unit }
            }
            Said::AskOpen(ask) => {
                for open in ask.sendings {
                    let sending = sending(&open.repeat_key, open.sending)?;
                    let device = book.named(&open.device)?;
                    book.open
                        .insert(sending.clone(), (device, open.r#type.clone()));
                    book.owed.insert(sending.clone(), Owed::Answer);
                    waiting.push_back(Event::Ask {
                        sending,
                        device,
                        action: open.r#type,
                        output_from: open.output_from,
                    });
                }
                return Ok(());
            }
            Said::CancelSending(cancel) => Event::Stop {
                sending: sending(&cancel.repeat_key, cancel.sending)?,
                why: if cancel.halt { Why::Halt } else { Why::Stopped },
            },
            Said::FollowOutput(follow) => {
                let sending = sending(&follow.repeat_key, follow.sending)?;
                // Of one that this part does not have there is nothing to send.
                let Some((device, action)) = book.open.get(&sending).cloned() else {
                    return Ok(());
                };
                book.owed.insert(sending.clone(), Owed::Nothing);
                Event::Ask {
                    sending,
                    device,
                    action,
                    output_from: follow.from_offset,
                }
            }
            Said::ForgetActions(forget) => Event::Forget {
                unit: forget.unit,
                keys: forget
                    .repeat_keys
                    .iter()
                    .map(|text| key(text))
                    .collect::<Result<_, _>>()?,
            },
            Said::EraseActions(erase) => Event::Erase {
                unit: erase.unit,
                origin: Origin::of(&erase.key_prefix),
            },
            _ => return Ok(()),
        },
        _ => return Err(SessionError::Broken("an event that is not known")),
    };
    waiting.push_back(heard);
    Ok(())
}
