//! A brain as a part writes it: it takes up its state, hears what happened, sends actions and
//! writes down what it remembers. [`Brain::next`] is called in the loop that does the part's work.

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
use crate::device::{Device, Observation};
use crate::end::{End, Never, Started};
use crate::key::Key;
use crate::link::Link;
use crate::session::{self, Clock, Outbox, Session, SessionError};

/// Most bytes of one part of a state.
const STATE_PART: usize = 8 << 20;

/// An action that a brain asks for.
#[derive(Clone, Debug)]
pub struct Request {
    /// Its key. The same action is asked for again under the same key.
    pub key: Key,
    /// The device's number.
    pub device_number: u64,
    /// The device's name.
    pub device: String,
    /// The device's present epoch.
    pub epoch: u64,
    /// How long it may wait before it starts.
    pub valid_for_ms: u32,
    /// The action type.
    pub action: String,
    /// The kind's message for it, serialized. A brain that may ask again keeps these bytes.
    pub arguments: Bytes,
    /// The sequence number of the event it was decided from. 0: none.
    pub observation: u64,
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

/// Why the core did not take an action. It is not open and has no end, and the same key may be sent
/// again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(
    missing_docs,
    reason = "each is the contract's refusal of the same name"
)]
pub enum Refusal {
    Invalid,
    Gone,
    OldEpoch,
    NotHeld,
    NoSuchType,
    Halted,
    Away,
    TooManyOpen,
    DiskFull,
    KeyUsed,
    Denied,
    Other,
}

/// What is heard of an action.
#[derive(Clone, Debug)]
pub enum News {
    /// It is on its way.
    Accepted,
    /// The core did not take it.
    Refused {
        /// Why.
        refusal: Refusal,
        /// In one sentence.
        reason: String,
    },
    /// It runs. `detail` is the kind's message for that.
    Running {
        /// Serialized, may be empty.
        detail: Bytes,
    },
    /// Not known yet; more follows.
    NotKnownYet,
    /// It never left the core, or the connection said so; it may be sent. Of an action type that
    /// is safe to repeat this may be said of one that ran.
    NotStarted,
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
    /// It ended. Sent again after a new start until the key is settled.
    Ended(End),
}

impl News {
    /// The first question about an action: did it start? `None` where this news does not say.
    pub fn started(&self) -> Option<Started> {
        match self {
            Self::Refused { .. } => Some(Started::Never(Never::Refused)),
            Self::NotStarted => Some(Started::Never(Never::NotSent)),
            Self::Running { .. } | Self::Output { .. } => Some(Started::Yes),
            Self::Ended(end) => Some(end.started()),
            Self::Accepted | Self::NotKnownYet => None,
        }
    }
}

/// Something the brain has to write down. The core keeps it until a record names its number.
#[derive(Clone, Debug)]
pub struct Input {
    /// One more with each input of this brain.
    pub number: u64,
    /// When it was accepted.
    pub at_ns: i64,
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

/// What a call of a model cost.
#[derive(Clone, Debug, Default)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct ModelUse {
    pub model: String,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub call: String,
}

/// What the core says to a brain.
#[derive(Debug)]
#[non_exhaustive]
pub enum Told {
    /// The first word: how the brain's keys begin and the number its next record has.
    Start {
        /// Every key of the brain begins with it.
        key_prefix: String,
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
    /// All that was kept has been sent; now the brain takes up its open calls.
    CaughtUp,
    /// While halted, nothing is sent.
    BodyState {
        /// Whether the body is halted.
        halted: bool,
    },
    /// All devices there are for the brain. The list before no longer holds.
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
    /// The body is halted; answered by [`Brain::halt_done`].
    Halt {
        /// The new epoch.
        epoch: u64,
    },
    /// Devices were taken from the brain; answered by [`Brain::halt_done`] too.
    Release {
        /// Their numbers.
        device_numbers: Vec<u64>,
        /// The new epoch.
        epoch: u64,
        /// Another brain has them now.
        handed_over: bool,
    },
}

/// A brain's way to the core.
#[derive(Debug)]
pub struct Brain {
    session: Session,
    outbox: Outbox,
    /// The parts of a snapshot or a record that have come; nothing else comes in between.
    part: Vec<u8>,
}

impl Brain {
    /// Says hello and waits for the welcome.
    ///
    /// # Errors
    ///
    /// When the core does not take the part.
    pub async fn open(link: Link, program: Program) -> Result<Self, SessionError> {
        let session = connection::join(link, program, wire::Role::Brain).await?;
        let outbox = session.outbox();
        Ok(Self {
            session,
            outbox,
            part: Vec::new(),
        })
    }

    /// The body's clock.
    pub fn clock(&self) -> Clock {
        self.session.clock()
    }

    /// The next thing the core says, a halt before all else. A call that is dropped before it ends
    /// loses nothing.
    ///
    /// # Errors
    ///
    /// When the core is lost or broke the contract.
    pub async fn next(&mut self) -> Result<Told, SessionError> {
        loop {
            let told = match self.session.next().await? {
                session::Event::Halt { epoch } => Some(Told::Halt { epoch }),
                session::Event::Release {
                    device_numbers,
                    epoch,
                    handed_over,
                } => Some(Told::Release {
                    device_numbers,
                    epoch,
                    handed_over,
                }),
                session::Event::Lent(event, lent) => {
                    Some(Told::Observed(Observation::from_wire(event, Some(lent))))
                }
                session::Event::Message(said) => self.hear(said)?,
                session::Event::Act(_) | session::Event::Piece(_) | session::Event::Cut(_) => {
                    return Err(SessionError::Broken("an action for a brain"));
                }
            };
            if let Some(told) = told {
                return Ok(told);
            }
        }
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
                key_prefix: start.key_prefix,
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
            Said::BodyState(body) => Told::BodyState {
                halted: body.halted,
            },
            Said::DeviceList(list) => {
                Told::Devices(list.devices.into_iter().map(Device::from_wire).collect())
            }
            Said::StreamEvent(event) => Told::Observed(Observation::from_wire(event, None)),
            Said::Input(input) => match inputted(input)? {
                Some(input) => Told::Input(input),
                None => return Ok(None),
            },
            Said::ActionAccepted(accepted) => {
                return action(&accepted.repeat_key, News::Accepted);
            }
            Said::ActionRefused(refused) => {
                let news = News::Refused {
                    refusal: refusal(refused.refusal()),
                    reason: refused.reason,
                };
                return action(&refused.repeat_key, news);
            }
            Said::ActionState(state) => {
                use action_state::State;
                let news = match state.state {
                    Some(State::Ended(end)) => News::Ended(End::from_wire(end)),
                    Some(State::Running(running)) => News::Running {
                        detail: running.detail,
                    },
                    Some(State::NotKnownYet(_)) => News::NotKnownYet,
                    Some(State::NotStarted(_)) => News::NotStarted,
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
                let news = News::Ended(End::from_wire(end.end.unwrap_or_default()));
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
            observation: request.observation,
        };
        self.say(plugin_to_core::Message::SendAction(wire::SendAction {
            content: content.encode_to_vec().into(),
            run_id: self.session.welcome().run_id.clone(),
            device_number: request.device_number,
            epoch: request.epoch,
            valid_for_ms: request.valid_for_ms,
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

    /// Says what a call of a model cost, after the record with its answer is stored.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn model_used(&self, cost: ModelUse) -> Result<(), SessionError> {
        let cost = core_wire::ModelUse {
            model: cost.model,
            input_tokens: cost.input_tokens,
            cache_write_tokens: cost.cache_write_tokens,
            cache_read_tokens: cost.cache_read_tokens,
            output_tokens: cost.output_tokens,
            call: cost.call,
        };
        let report = wire::ModelUseReport { r#use: Some(cost) };
        self.say(plugin_to_core::Message::ModelUseReport(report))
            .await
    }

    /// The brain sends nothing more from before the halt or the release.
    ///
    /// # Errors
    ///
    /// When the core is lost.
    pub async fn halt_done(&mut self, epoch: u64) -> Result<(), SessionError> {
        self.session.halt_done(epoch).await
    }

    /// Sends what waits, for at most a second, and closes the link.
    pub async fn close(self) {
        self.session.close().await;
    }
}

fn refusal(wire: wire::Refusal) -> Refusal {
    use wire::Refusal as W;
    match wire {
        W::Invalid => Refusal::Invalid,
        W::Gone => Refusal::Gone,
        W::OldEpoch => Refusal::OldEpoch,
        W::NotHeld => Refusal::NotHeld,
        W::NoSuchType => Refusal::NoSuchType,
        W::Halted => Refusal::Halted,
        W::Away => Refusal::Away,
        W::TooManyOpen => Refusal::TooManyOpen,
        W::DiskFull => Refusal::DiskFull,
        W::KeyUsed => Refusal::KeyUsed,
        W::Denied => Refusal::Denied,
        W::Unspecified => Refusal::Other,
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
                Some(late_answer::Answer::Ended(end)) => News::Ended(End::from_wire(end)),
                Some(late_answer::Answer::Running(running)) => News::Running {
                    detail: running.detail,
                },
                Some(late_answer::Answer::NotStarted(_)) => News::NotStarted,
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
        at_ns: input.at_ns,
        what,
    }))
}
