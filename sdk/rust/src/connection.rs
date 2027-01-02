//! A connection as a part writes it: it registers units, does the actions the core sends, and says
//! what became of them. [`Connection::next`] is called in the loop that does the part's work.

use adam_contract::plugin::v1beta1 as wire;
use adam_contract::plugin::v1beta1::{
    action_report::Report, core_to_plugin, open_answer::Answer, plugin_to_core,
};
use bytes::Bytes;
use prost::Message;

use crate::device::{Kind, Observation, Reach, Unit};
use crate::end::{End, Outcome, Reason};
use crate::frame::MAX_FRAME;
use crate::key::Key;
use crate::link::Link;
use crate::receive;
use crate::session::{self, CONTRACT, Clock, Outbox, Session, SessionError};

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
    /// The kinds it speaks, or, for a brain, can use.
    pub kinds: Vec<Kind>,
}

pub(crate) async fn join(
    link: Link,
    program: Program,
    role: wire::Role,
) -> Result<Session, SessionError> {
    let hello = wire::Hello {
        contract: CONTRACT.to_owned(),
        program: program.name,
        version: program.version,
        role: role.into(),
        kinds: program.kinds.iter().map(|k| k.0.version.clone()).collect(),
        features: Vec::new(),
    };
    let packages = program.kinds.iter().map(|kind| (*kind.0).clone());
    Session::join(link, hello, packages).await
}

/// One sending of an action: the key and the number of the time it was sent.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sending {
    /// The action's key.
    pub key: Key,
    /// 1 for the first time, and one more each time after.
    pub number: u32,
}

pub(crate) fn key(text: &str) -> Result<Key, SessionError> {
    text.parse()
        .map_err(|_| SessionError::Broken("a repeat key that is none"))
}

fn sending(repeat_key: &str, number: u32) -> Result<Sending, SessionError> {
    Ok(Sending {
        key: key(repeat_key)?,
        number,
    })
}

/// An action that passed the receiver's check.
#[derive(Clone, Debug)]
pub struct Action {
    /// Which sending of which action.
    pub sending: Sending,
    /// The device's number.
    pub device_number: u64,
    /// The device's name.
    pub device: String,
    /// The action type.
    pub action: String,
    /// The kind's message for it, serialized. The module of the kind reads it.
    pub arguments: Bytes,
    /// It may start until then, by the body's clock.
    pub expires_ns: i64,
    /// The sequence number of the event it was decided from. 0: none.
    pub observation: u64,
}

/// A piece of an output that flows, after its action and in order.
#[derive(Clone, Debug)]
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

/// A sending that the core asks about after a new start.
#[derive(Clone, Debug)]
pub struct Open {
    /// Which.
    pub sending: Sending,
    /// The device's name.
    pub device: String,
    /// The action type.
    pub action: String,
    /// When it runs, its output is sent from this offset on.
    pub output_from: u64,
}

/// What became of a sending that was asked about.
#[derive(Clone, Debug)]
pub enum Became {
    /// It ended so.
    Ended(End),
    /// It runs.
    Running,
    /// It never started and never will.
    NotStarted,
    /// Nobody can tell.
    Unknown,
}

/// What the core says to a connection.
#[derive(Debug)]
#[non_exhaustive]
pub enum Event {
    /// A unit is registered; one number for each of its devices, in their order.
    Registered {
        /// The unit.
        unit: String,
        /// The numbers.
        device_numbers: Vec<u64>,
        /// The epoch they begin with.
        epoch: u64,
    },
    /// The core did not take a unit.
    Refused {
        /// The unit.
        unit: String,
        /// Why, in one sentence.
        reason: String,
    },
    /// The core took a unit out.
    TakenOut {
        /// The unit.
        unit: String,
    },
    /// An action to do.
    Act(Action),
    /// A piece of an output that flows.
    Piece(Piece),
    /// An output takes no more pieces and stops now. It is reported to have ended so, with the
    /// position it got to.
    Cut {
        /// Which.
        sending: Sending,
        /// How it ends, without the position.
        end: End,
    },
    /// The body is halted. The part stops what its kind says and calls [`Connection::halt_done`].
    Halt {
        /// The new epoch.
        epoch: u64,
    },
    /// The holder of these devices is gone or another. Answered by [`Connection::halt_done`] too.
    Release {
        /// Their numbers.
        device_numbers: Vec<u64>,
        /// The new epoch.
        epoch: u64,
        /// Another brain has them now.
        handed_over: bool,
    },
    /// What became of these? Each is answered by [`Reporter::answer`].
    AskOpen {
        /// The unit.
        unit: String,
        /// Which.
        sendings: Vec<Open>,
    },
    /// Stop this one.
    Cancel {
        /// The unit.
        unit: String,
        /// Which.
        sending: Sending,
        /// It is stopped for a halt.
        halt: bool,
    },
    /// Send the output of this one again from an offset.
    Follow {
        /// The unit.
        unit: String,
        /// Which.
        sending: Sending,
        /// From where.
        from: u64,
    },
    /// The core lets go of these actions. Answered by [`Reporter::forgotten`].
    Forget {
        /// The unit.
        unit: String,
        /// Which.
        keys: Vec<Key>,
    },
    /// Everything of the keys that begin so is deleted. Answered by [`Reporter::erased`].
    Erase {
        /// The unit.
        unit: String,
        /// The beginning of the keys.
        prefix: String,
    },
}

/// Says to the core what became of things, from anywhere in the part.
#[derive(Clone, Debug)]
pub struct Reporter(Outbox);

impl Reporter {
    async fn report(&self, sending: &Sending, report: Report) -> Result<(), SessionError> {
        let report = wire::ActionReport {
            repeat_key: sending.key.to_string(),
            sending: sending.number,
            report: Some(report),
        };
        let report = plugin_to_core::Message::ActionReport(report);
        self.0.send(report).await
    }

    /// The action started and goes on. `detail` is the kind's message for that, or empty.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn running(&self, sending: &Sending, detail: Bytes) -> Result<(), SessionError> {
        let running = wire::Running { detail };
        self.report(sending, Report::Running(running)).await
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

    /// The action ended. An end too large to ever arrive is reported as uncertain, and says so.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn ended(&self, sending: &Sending, end: End) -> Result<(), SessionError> {
        let mut wire = end.into_wire();
        if wire.encoded_len() > MAX_FRAME - BESIDE {
            let large = "its end is too large to send";
            wire = End::new(Outcome::Uncertain, Reason::Unknown, large).into_wire();
        }
        self.report(sending, Report::Ended(wire)).await
    }

    /// The sending did not start and never will.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn not_started(&self, sending: &Sending) -> Result<(), SessionError> {
        let report = Report::NotStarted(wire::NotStarted {});
        self.report(sending, report).await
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
    pub fn outdate(&self, device_number: u64) {
        self.0.outdate(device_number);
    }

    /// A person has these devices from now on, or has let go of them. While one has them every
    /// action on them is refused.
    pub fn taken(&self, device_numbers: &[u64], by_a_person: bool) {
        self.0.taken(device_numbers, by_a_person);
    }

    /// An event of a device.
    ///
    /// # Errors
    ///
    /// When the core is lost or the event is too large.
    pub async fn observe(&self, observation: Observation) -> Result<(), SessionError> {
        let piece = wire::StreamPiece {
            event: Some(observation.into_wire()),
        };
        let piece = plugin_to_core::Message::StreamPiece(piece);
        self.0.send(piece).await
    }

    /// The answer about one sending of [`Event::AskOpen`].
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn answer(&self, sending: &Sending, became: Became) -> Result<(), SessionError> {
        let answer = match became {
            Became::Ended(end) => Answer::Ended(end.into_wire()),
            Became::Running => Answer::Running(wire::Running::default()),
            Became::NotStarted => Answer::NotStarted(wire::NotStarted {}),
            Became::Unknown => Answer::Unknown(wire::Unknown {}),
        };
        let answer = wire::OpenAnswer {
            repeat_key: sending.key.to_string(),
            sending: sending.number,
            answer: Some(answer),
        };
        let answer = plugin_to_core::Message::OpenAnswer(answer);
        self.0.send(answer).await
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
        self.0.send(forgotten).await
    }

    /// Nothing is left of the keys that begin so.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn erased(&self, unit: &str, prefix: &str) -> Result<(), SessionError> {
        let erased = wire::ActionsErased {
            unit: unit.to_owned(),
            key_prefix: prefix.to_owned(),
        };
        let erased = plugin_to_core::Message::ActionsErased(erased);
        self.0.send(erased).await
    }

    /// Whether the unit can be reached now.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn reachable(&self, unit: &str, reachable: bool) -> Result<(), SessionError> {
        let reach = wire::UnitReach {
            unit: unit.to_owned(),
            reachable,
        };
        self.0.send(plugin_to_core::Message::UnitReach(reach)).await
    }

    /// The part gives a unit up.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn withdraw(&self, unit: &str, reason: &str) -> Result<(), SessionError> {
        let unit = wire::WithdrawUnit {
            unit: unit.to_owned(),
            reason: reason.to_owned(),
        };
        let unit = plugin_to_core::Message::WithdrawUnit(unit);
        self.0.send(unit).await
    }
}

/// A connection toward the core.
#[derive(Debug)]
pub struct Connection {
    session: Session,
    kinds: Vec<Kind>,
}

impl Connection {
    /// Says hello and waits for the welcome.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(link: Link, program: Program) -> Result<Self, SessionError> {
        let kinds = program.kinds.clone();
        let session = join(link, program, wire::Role::Connection).await?;
        Ok(Self { session, kinds })
    }

    /// The core's run, which a part may keep with what it remembers.
    pub fn run_id(&self) -> &str {
        &self.session.welcome().run_id
    }

    /// The body's clock.
    pub fn clock(&self) -> Clock {
        self.session.clock()
    }

    /// Reports from anywhere. No halt is seen while a report waits, so a part that says much does
    /// it in another task than [`Connection::next`].
    pub fn reporter(&self) -> Reporter {
        Reporter(self.session.outbox())
    }

    /// Registers a unit. The answer is an [`Event::Registered`] or an [`Event::Refused`].
    ///
    /// # Errors
    ///
    /// When the core is lost, or a device is of a kind that the part did not say it speaks.
    pub async fn register(&mut self, unit: Unit) -> Result<(), SessionError> {
        let mut devices = Vec::with_capacity(unit.devices.len());
        for offer in unit.devices {
            let mut kinds = self.kinds.iter();
            let kind = kinds
                .find(|kind| kind.name() == offer.kind)
                .ok_or(SessionError::Broken("a kind that the part did not name"))?;
            devices.push(wire::DeviceOffer {
                name: offer.name,
                kind: Some(kind.0.version.clone()),
                values: offer.values,
                limits: Some(offer.limits.into_wire()),
                more_lasting: offer.more_lasting,
                seen_on: offer.seen_on,
                generation: offer.generation,
            });
        }
        let reach = match unit.reach {
            Reach::InBox => wire::Reach::InBox,
            Reach::Elsewhere => wire::Reach::Elsewhere,
            Reach::ThisMachine => wire::Reach::ThisMachine,
        };
        let identity = adam_contract::core::v1beta1::Identity {
            own: unit.own,
            mark: unit.mark,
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
            let event = self.session.next().await?;
            if let Some(event) = translate(event)? {
                return Ok(event);
            }
        }
    }

    /// Every action of the devices has stopped, except these, each with why that is not confirmed.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn halt_done(
        &mut self,
        epoch: u64,
        unconfirmed: Vec<(Key, String)>,
    ) -> Result<(), SessionError> {
        let unconfirmed = unconfirmed.into_iter().map(|(key, reason)| {
            adam_contract::core::v1beta1::UnconfirmedStop {
                repeat_key: key.to_string(),
                reason,
            }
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

pub(crate) fn action(action: receive::Action) -> Result<Action, SessionError> {
    Ok(Action {
        sending: sending(&action.repeat_key, action.sending)?,
        device_number: action.device_number,
        device: action.device,
        action: action.r#type,
        arguments: action.arguments,
        expires_ns: action.expires_ns,
        observation: action.observation,
    })
}

/// `None` for what a connection has nothing to do with.
fn translate(event: session::Event) -> Result<Option<Event>, SessionError> {
    use core_to_plugin::Message as Said;
    Ok(Some(match event {
        session::Event::Halt { epoch } => Event::Halt { epoch },
        session::Event::Release {
            device_numbers,
            epoch,
            handed_over,
        } => Event::Release {
            device_numbers,
            epoch,
            handed_over,
        },
        session::Event::Act(act) => Event::Act(action(act)?),
        session::Event::Piece(piece) => Event::Piece(Piece {
            sending: sending(&piece.repeat_key, piece.sending)?,
            position: piece.position,
            next_position: piece.next_position,
            data: piece.data,
            last: piece.last,
        }),
        session::Event::Cut(cut) => Event::Cut {
            sending: sending(&cut.repeat_key, cut.sending)?,
            end: End::from_wire(cut.end),
        },
        session::Event::Lent(..) => return Ok(None),
        session::Event::Message(said) => match said {
            Said::UnitRegistered(unit) => Event::Registered {
                unit: unit.unit,
                device_numbers: unit.device_numbers,
                epoch: unit.epoch,
            },
            Said::UnitRefused(unit) => Event::Refused {
                unit: unit.unit,
                reason: unit.reason,
            },
            Said::UnitTakenOut(unit) => Event::TakenOut { unit: unit.unit },
            Said::AskOpen(ask) => {
                let mut sendings = Vec::with_capacity(ask.sendings.len());
                for open in ask.sendings {
                    sendings.push(Open {
                        sending: sending(&open.repeat_key, open.sending)?,
                        device: open.device,
                        action: open.r#type,
                        output_from: open.output_from,
                    });
                }
                Event::AskOpen {
                    unit: ask.unit,
                    sendings,
                }
            }
            Said::CancelSending(cancel) => Event::Cancel {
                sending: sending(&cancel.repeat_key, cancel.sending)?,
                unit: cancel.unit,
                halt: cancel.halt,
            },
            Said::FollowOutput(follow) => Event::Follow {
                sending: sending(&follow.repeat_key, follow.sending)?,
                unit: follow.unit,
                from: follow.from_offset,
            },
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
                prefix: erase.key_prefix,
            },
            _ => return Ok(None),
        },
    }))
}
