//! What the core of a body decides, and nothing else. In go the words of the parts, the time, and the news that
//! something is on the disk. Out come the words to send, what to write, and whose session is over. Here is no
//! clock, no disk, no socket, no thread and no task, and no name of a kind.
//!
//! Whoever runs it calls [`Core::tick`] at least every 50 ms and carries out what [`Core::take`] gives, in its
//! order, after every call.
#![no_std]

extern crate alloc;

mod actions;
mod admit;
mod devices;
mod ends;
mod erase;
mod flows;
mod joins;
mod kind;
mod links;
mod memory;
mod pools;
mod record;
mod shape;
mod stops;
mod waits;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{Act, Ended, Key, NotStarted, Outcome, Reach, Report, Why, Word, report};

pub use devices::Shown;
pub use ends::End;
pub use erase::Erasure;
pub use joins::Joined;
pub use kind::{Action, Kind, PackageError, Pieces};
pub use memory::{FORGOTTEN, Input, InputKey, InputWhat, Memory, NotTaken, State, Taken};
pub use record::{ActionId, Opened, Record};
pub use stops::NotResumed;

use actions::Open;
use admit::Asking;
use devices::{Device, Unit};
use erase::Erasing;
use links::Link;
use memory::Remembered;
use pools::{Pool, Reading};
use waits::WRITE_AGAIN_US;

/// Names a way to a part, as who runs the core numbers them.
pub type LinkId = u32;

/// Names something that was given to be written.
pub type Ticket = u64;

/// How a way treats words that wait in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Lane {
    /// Before everything that waits. Never dropped.
    Urgent,
    /// In order, never dropped.
    Sure,
    /// A newer one of the same stream or of the same action takes its place.
    Newest,
    /// In order and bounded. What does not fit is dropped.
    Bounded,
    /// Dropped first, and counted.
    Log,
}

/// Something for who runs the core to do.
#[derive(Clone, PartialEq, Debug)]
pub enum Out {
    /// Send these words, all or none: what does not fit in one goes in several.
    Send {
        /// To whom.
        link: LinkId,
        /// Which session frames of a way that can lose bytes carry. 0: there is none.
        session: u32,
        /// How.
        lane: Lane,
        /// In this order.
        words: Vec<Word>,
    },
    /// Write this, in the order in which it comes, and say [`Core::written`] when it cannot be lost any more, or
    /// [`Core::not_written`].
    Write {
        /// Names it in the answer.
        ticket: Ticket,
        /// What to write.
        record: Record,
    },
    /// A device side has answered a halt or a release.
    Stopped {
        /// Who answered.
        link: LinkId,
        /// Actions that it could not make sure of.
        unsure: Vec<ActionId>,
        /// Numbers of devices that it could not make sure of.
        unsure_devices: Vec<u32>,
    },
    /// Whose memory the words that open this pool carry: of the word with the part's own number, which
    /// [`Core::heard`] was given only when its memory is what the contract asks. None: no later word names it.
    Memory {
        /// The core's number for the pool.
        pool: u32,
        /// The part that opened it, and its own number.
        of: Option<(LinkId, u32)>,
    },
    /// May this unit be registered? The answer is [`Core::may_register`]. Until then it is there for nobody. Asked
    /// anew in each session of the part. What was allowed holds until [`Out::Lost`] of this way.
    MayRegister {
        /// Names it in the answer.
        question: u64,
        /// Whose unit it is.
        link: LinkId,
        /// Name of the unit in the body.
        unit: String,
        /// Where its actions have their effect, by its own word.
        reach: Reach,
    },
    /// A part that remembers says what it does, for the host.
    Doing {
        /// Which part.
        link: LinkId,
        /// It works on a task.
        busy: bool,
        /// What it shows of it, in the form of the body contract.
        activity: Vec<u8>,
    },
    /// Something of an action that a host may want to read later. It comes before the [`Out::Write`] of the same
    /// call that belongs to it, so both can go to the disk in one write. Nothing waits for it.
    Event(Event),
    /// The session of a part is over. It can begin another one on the same way.
    Lost {
        /// Whose.
        link: LinkId,
        /// Why.
        why: Lost,
    },
}

/// What happened to an action.
#[derive(Clone, PartialEq, Debug)]
pub enum Event {
    /// The core has taken it, and sends it as soon as it may.
    Sent {
        /// Name of the part that sent it.
        by: String,
        /// Name of its unit.
        unit: String,
        /// Name of its device in the unit.
        device: String,
        /// Name of its type, as the kind of the device says it, also of a kind that the part brought.
        r#type: String,
        /// What it is, with how often it was sent before.
        act: Act,
    },
    /// It is over, or nobody can tell. Then it can come once more.
    Ended {
        /// Name of the part that sent it.
        by: String,
        /// Names it.
        id: ActionId,
        /// How.
        ended: Ended,
    },
    /// It never started, and will not under this sending.
    NotStarted {
        /// Name of the part that sent it.
        by: String,
        /// Names it.
        id: ActionId,
        /// Why.
        why: NotStarted,
    },
}

/// Why a session is over.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Lost {
    /// Nothing was heard of the part for the time it was given.
    Silent,
    /// It did not say in time that its devices have stopped, or what became of an action. It hangs.
    NoAnswer,
    /// It broke the contract. The sentence says how.
    Broken(String),
    /// It said `Bye`, or began anew.
    Left,
    /// What it uses does not fit what it was joined to, or the core speaks nothing that it speaks.
    DoesNotFit(String),
    /// What the part remembered is forgotten, and it has to begin anew.
    Forgotten,
    /// The kinds of the body are others now, and the part has to begin anew.
    NewKinds,
    /// Who runs the core closed the way.
    Closed,
}

/// The time. Who runs the core gives it with every call, and it never goes back.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Now {
    /// Microseconds since the core's run began, from 1 on.
    pub us: u64,
    /// Nanoseconds since 1970.
    pub unix_ns: i64,
}

/// What the spec says of a part.
#[derive(Clone, PartialEq, Debug)]
pub struct Part {
    /// `[a-z0-9-]`. Its units have it in front of theirs.
    pub name: String,
    /// Whose devices it uses.
    pub joined: Joined,
    /// The part is lost when nothing was heard of it for this long.
    pub lost_after_ms: u32,
    /// Nobody can tell what became of an action when its unit has been away for this long.
    pub away_after_ms: u32,
    /// Its way hands over open files, so large data can lie in shared memory.
    pub shares_memory: bool,
    /// The core keeps its state and what it has to take in, when the part says that it can have that.
    pub remembers: bool,
    /// Who runs the core is asked before a unit of it is registered ([`Out::MayRegister`]).
    pub asks_to_register: bool,
    /// Where its units act, at least. A unit that says less acts here all the same. Unspecified: as the unit says.
    pub reach: Reach,
    /// It may halt the body.
    pub may_halt: bool,
    /// Devices, as `<unit>.<device>`, that act without a guard for when their program dies.
    pub unguarded: Vec<String>,
    /// What of it may hold an instruction: streams, as `<unit>.<device>.<stream>`, and whole devices, as
    /// `<unit>.<device>`, with what their actions give. It does not hold while the part reads anything that may
    /// not.
    pub trusted: Vec<String>,
}

/// What holds for a run of the core.
#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// Names the run.
    pub run: u64,
    /// The largest word that the core takes, in bytes.
    pub max_word: u32,
    /// The largest event that the core puts together from several words, in bytes.
    pub max_event: u32,
    /// How many bytes of pieces the core holds of each part that are not applied yet.
    pub room: u32,
    /// How many parts can read a device at once, by the spec.
    pub readers: u32,
}

/// Gives 64 random bits, other ones each time and in each core: they name memories.
pub type Random = Box<dyn FnMut() -> u64 + Send>;

/// What follows when something is on the disk.
enum Then {
    /// The action may go to its device.
    Send(ActionId),
    /// The device may forget the action.
    Settle(ActionId),
    /// The halt outlives the core, and can be ended.
    Halt,
    /// The halt with this number is over.
    Resume(u64),
    /// It is used only once it can be found again.
    Unit(String),
    /// The part may hear its origin.
    Memory(String, u64),
    /// The units may erase what they keep of the first origin, and the part may hear the second.
    Forget(String, u64, u64),
    /// The device may forget the action, unless it keeps something of it.
    Ended(ActionId),
    /// The part may hear this input.
    Input(String, u64),
    /// The part has written its state.
    State(String),
    Nothing,
}

/// The deciding part of the core of one body.
pub struct Core {
    settings: Settings,
    random: Random,
    kinds: Vec<Arc<Kind>>,
    now: Now,
    out: Vec<Out>,
    links: BTreeMap<LinkId, Link>,
    /// The parts that the spec names.
    parts: BTreeSet<String>,
    units: BTreeMap<String, Unit>,
    /// Units that are not registered yet, since the answer is not there.
    asking: Vec<Asking>,
    last_question: u64,
    /// By the number that the core gave them.
    devices: BTreeMap<u32, Device>,
    last_device: u32,
    open: BTreeMap<ActionId, Open>,
    last_place: u64,
    /// By the core's own number.
    pools: BTreeMap<u32, Pool>,
    last_pool: u32,
    /// By who reads, the device and the stream.
    readings: BTreeMap<(LinkId, u32, u32), Reading>,
    epoch: u32,
    /// Parts that have had something to read that may not hold an instruction. What they say may not either.
    misled: BTreeSet<String>,
    halts: u64,
    /// Who halted it last, and why.
    halt_by: String,
    halt_reason: String,
    /// What nobody confirmed to have stopped for a halt. Not on the disk: it is found anew while the body is
    /// halted.
    unconfirmed: BTreeMap<ActionId, &'static str>,
    /// Number of the last halt that is over.
    resumed: u64,
    /// The units that were refused, by name, with the way of who asked and why.
    refused: BTreeMap<String, (LinkId, String)>,
    /// What is kept of each part that remembers, by its name.
    memories: BTreeMap<String, Remembered>,
    /// What is forgotten and not erased everywhere.
    erasing: Vec<Erasing>,
    tickets: BTreeMap<Ticket, Then>,
    last_ticket: Ticket,
    /// What the disk did not take and has to.
    again: Vec<(Ticket, Record)>,
    again_at_us: u64,
}

impl Core {
    /// Begins from what the disk holds, in the order in which it was written. `kinds` are the ones that the
    /// body brings, which can be trusted.
    pub fn new(
        settings: Settings,
        kinds: Vec<Kind>,
        random: Random,
        now: Now,
        records: impl IntoIterator<Item = Record>,
    ) -> Self {
        let mut core = Self {
            settings,
            random,
            kinds: kinds.into_iter().map(Arc::new).collect(),
            now,
            out: Vec::new(),
            links: BTreeMap::new(),
            parts: BTreeSet::new(),
            units: BTreeMap::new(),
            asking: Vec::new(),
            last_question: 0,
            devices: BTreeMap::new(),
            last_device: 0,
            open: BTreeMap::new(),
            last_place: 0,
            pools: BTreeMap::new(),
            last_pool: 0,
            readings: BTreeMap::new(),
            epoch: 1,
            misled: BTreeSet::new(),
            halts: 0,
            halt_by: String::new(),
            halt_reason: String::new(),
            unconfirmed: BTreeMap::new(),
            resumed: 0,
            refused: BTreeMap::new(),
            memories: BTreeMap::new(),
            erasing: Vec::new(),
            tickets: BTreeMap::new(),
            last_ticket: 0,
            again: Vec::new(),
            again_at_us: 0,
        };
        for record in records {
            core.restore(record);
        }
        core.begin_numbers();
        core.stop_what_nobody_leads();
        core.list_unanswered();
        core
    }

    fn restore(&mut self, record: Record) {
        match record {
            Record::Unit {
                unit,
                mark,
                devices,
            } => self.restore_unit(unit, mark, devices),
            Record::Forgotten(unit) => {
                self.units.remove(&unit);
                self.devices.retain(|_, device| device.unit != unit);
            }
            Record::Opened(opened) => {
                self.action_opened(opened.id, &opened.unit);
                self.restore_action(opened);
            }
            Record::Stopped(id) => {
                if let Some(open) = self.open.get_mut(&id) {
                    open.stop = true;
                }
            }
            Record::Settled(id) => {
                self.open.remove(&id);
            }
            Record::Unknown { id, is_settled } => self.restore_unknown(id, is_settled),
            Record::Ended(end) => self.restore_end(end),
            Record::Forget { memory, erasure } => self.restore_forgotten(memory, erasure),
            Record::Erase(erasure) => self.restore_erasure(erasure),
            Record::Erased { unit, origin } => self.restore_erased(&unit, origin),
            Record::Halted { number, by, reason } => {
                // One that the disk did not take at first can come behind a later one.
                if number >= self.halts {
                    (self.halts, self.halt_by, self.halt_reason) = (number, by, reason);
                }
                self.open.values_mut().for_each(|open| open.stop = true);
            }
            Record::Memory(memory) => self.restore_memory(memory),
            Record::Input(input) => self.restore_input(input),
            Record::State(state) => self.restore_state(state),
            Record::Resumed(number) => self.resumed = self.resumed.max(number),
        }
    }

    /// The fewest records that make the state that is on the disk or on its way there, for who writes the disk
    /// anew and shorter.
    pub fn records(&self) -> Vec<Record> {
        let mut all: Vec<Record> = self
            .units
            .keys()
            .filter_map(|unit| self.unit_record(unit))
            .collect();
        let kept = self.open.iter().filter(|(_, open)| open.is_kept());
        all.extend(
            kept.clone()
                .filter_map(|(id, open)| self.opened_record(*id, open)),
        );
        // A halt stops all that is before it, so the single stops come after.
        if self.halts > 0 {
            let halted = Record::Halted {
                number: self.halts,
                by: self.halt_by.clone(),
                reason: self.halt_reason.clone(),
            };
            all.insert(0, halted);
            all.insert(1, Record::Resumed(self.resumed));
        }
        all.extend(
            kept.clone()
                .filter(|(_, open)| open.stop)
                .map(|(id, _)| Record::Stopped(*id)),
        );
        all.extend(
            kept.filter(|(id, open)| open.is_unknown() && self.remembers(**id))
                .map(|(id, open)| Record::Unknown {
                    id: *id,
                    is_settled: open.is_settled,
                }),
        );
        all.extend(self.memory_records());
        all.extend(self.erasure_records());
        all
    }

    /// What there is to do, in this order. Empty when everything was given out.
    ///
    /// What is to be written comes last, so that no stop waits for a disk. What may go out only after a write comes
    /// when that is [`Core::written`].
    pub fn take(&mut self) -> Vec<Out> {
        let mut out = core::mem::take(&mut self.out);
        out.sort_by_key(|one| matches!(one, Out::Write { .. }));
        out
    }

    /// Whether the body is halted, and the number of the last halt.
    pub fn halted(&self) -> Option<u64> {
        (self.halts > self.resumed).then_some(self.halts)
    }

    /// Whether the body is idle. It is not as long as an action is open, something has to get to the disk, or a part
    /// that remembers is not there, has something to take in or works on a task. An action of which nobody can
    /// tell does not count, since that may never end.
    pub fn is_idle(&self) -> bool {
        let nothing_runs = self.open.values().all(Open::is_unknown);
        self.tickets.is_empty() && nothing_runs && self.nobody_thinks()
    }

    /// Actions that may still do something.
    pub fn open(&self) -> impl Iterator<Item = ActionId> {
        self.open.keys().copied()
    }

    /// The actions that were sent, of which neither an end nor that they did not start was heard.
    pub fn unended(&self) -> impl Iterator<Item = ActionId> {
        let some = self.open.iter().filter(|(_, open)| open.is_unended());
        some.map(|(id, _)| *id)
    }

    /// A time has come for something that was waited for. To be called at least every 50 ms.
    pub fn tick(&mut self, now: Now) {
        self.now = now;
        self.tick_links();
        self.tick_asking();
        self.tick_actions();
        self.tick_erasing();
        if !self.again.is_empty() && now.us >= self.again_at_us {
            for (ticket, record) in core::mem::take(&mut self.again) {
                let record = match record {
                    Record::Forget { memory, erasure } => match self.newer_memory(&memory) {
                        None => Record::Forget { memory, erasure },
                        // The older memory must not come behind the newer one.
                        Some(true) => Record::Erase(erasure),
                        // Nothing is erased of a memory that the disk would still bring back.
                        Some(false) => {
                            self.again
                                .push((ticket, Record::Forget { memory, erasure }));
                            self.again_at_us = now.us + WRITE_AGAIN_US;
                            continue;
                        }
                    },
                    record => record,
                };
                // By now the action can be over and another sending of it on the disk, and the unit can be back.
                let is_old = match &record {
                    Record::Stopped(id) => !self.open.get(id).is_some_and(|open| open.stop),
                    Record::Forgotten(unit) => self.units.contains_key(unit),
                    Record::Unknown { id, .. } => !self.open.get(id).is_some_and(Open::is_unknown),
                    Record::Ended(end) => self.kept(end.id).is_none_or(|kept| kept.end != *end),
                    Record::Memory(memory) => !self.is_memory(&memory.part, memory.origin),
                    Record::Input(input) => !self.is_waiting(&input.part, input.number),
                    _ => false,
                };
                if is_old {
                    self.tickets.remove(&ticket);
                    continue;
                }
                self.out.push(Out::Write { ticket, record });
            }
        }
    }

    /// What was given to be written is on the disk.
    pub fn written(&mut self, ticket: Ticket) {
        match self.tickets.remove(&ticket) {
            Some(Then::Send(id)) => self.action_written(id),
            Some(Then::Settle(id)) => self.settle(id),
            Some(Then::Resume(number)) => self.resume_now(number),
            Some(Then::Memory(part, origin)) => self.memory_written(&part, origin),
            Some(Then::Forget(part, before, origin)) => {
                self.forget_written(&part, before, origin);
            }
            Some(Then::Ended(id)) => self.end_written(id),
            Some(Then::Input(part, number)) => self.input_written(&part, number),
            Some(Then::State(part)) => self.state_written(&part),
            Some(Then::Unit(_) | Then::Halt | Then::Nothing) | None => {}
        }
    }

    /// The disk did not take it. An action that waits for it is not started. What must not be lost is given out
    /// again after a while, under the same ticket.
    pub fn not_written(&mut self, ticket: Ticket, record: Record) {
        match self.tickets.remove(&ticket) {
            Some(Then::Send(id)) => {
                self.not_started(id, Why::NoRoom, "the core could not write it down")
            }
            Some(Then::Resume(_)) | None => {}
            // Without its record the core would not know its actions again.
            Some(Then::Unit(unit)) => self.unit_not_written(&unit),
            Some(Then::State(part)) => self.state_not_written(&part),
            Some(Then::Input(part, number)) if !self.input_not_written(&part, number) => {}
            Some(
                then @ (Then::Settle(_)
                | Then::Halt
                | Then::Memory(..)
                | Then::Forget(..)
                | Then::Ended(_)
                | Then::Input(..)
                | Then::Nothing),
            ) => {
                self.tickets.insert(ticket, then);
                self.again.push((ticket, record));
                self.again_at_us = self.now.us + WRITE_AGAIN_US;
            }
        }
    }

    fn write(&mut self, record: Record, then: Then) -> Ticket {
        self.last_ticket += 1;
        let ticket = self.last_ticket;
        self.tickets.insert(ticket, then);
        self.out.push(Out::Write { ticket, record });
        ticket
    }

    fn random(&mut self) -> u64 {
        loop {
            let bits = (self.random)();
            if bits != 0 {
                return bits;
            }
        }
    }
}

fn word(word: W) -> Word {
    Word { word: Some(word) }
}

fn report_of(id: ActionId, retry: u32, what: report::What) -> W {
    W::Report(Report {
        key: Some(Key::from(id)),
        retry,
        what: Some(what),
    })
}

fn ended(outcome: Outcome, why: Why, text: &str) -> report::What {
    report::What::Ended(Ended {
        outcome: outcome.into(),
        why: why.into(),
        text: text.into(),
        ..Ended::default()
    })
}
