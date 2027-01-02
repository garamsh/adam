//! What the core keeps for a part that remembers: what it has to take in, and its own state, which the core never
//! reads. Nothing is told to the part that is not on the disk, and nothing is dropped before the state of the
//! part holds it.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{
    Cancel, Doing, Hello, Input as Said, Keep, KeepWhy, Kept as KeptWord, Ready, Recall, Report,
    input,
};
use sha2::{Digest, Sha256};

use crate::actions::{Open, Unstarted};
use crate::ends::Kept;
use crate::joins::Joined;
use crate::links::Breach;
use crate::{ActionId, Core, Lane, LinkId, Out, Record, Then, Ticket};

/// Most bytes of one thing that is said to a part.
const MOST_SAID: usize = 1 << 20;
/// Longest name of who said something, in bytes.
const MOST_SOURCE: usize = 256;
/// Longest key of something that is said, in bytes.
const MOST_KEY: usize = 128;
/// Most things that a part has not taken in yet. A halt goes beyond it.
const MOST_INPUTS: usize = 256;
/// Most bytes of all that a part has not taken in yet. With [`MOST_STATE`], [`MOST_RECORDS`] and
/// [`SMALLEST_WORD`] it keeps what a Hello is answered with below 13 MiB and 4,000 words, which a way has to hold.
const MOST_INPUT_BYTES: usize = 4 << 20;
/// For so many of the last inputs of a part the core knows the key when it comes again.
const MOST_KEYS: usize = 1_024;
/// Most bytes of the state of a part, which is its snapshot and the records after it.
const MOST_STATE: usize = 8 << 20;
/// Most records after the snapshot of a part.
const MOST_RECORDS: usize = 1_024;
/// A part that remembers takes words of this many bytes at least.
pub const SMALLEST_WORD: u32 = 8 << 10;
/// Most writes of its state that a part has under way.
const MOST_KEEPS: usize = 64;
/// How far the number of an action may be beyond the last that is on the disk. One further on goes to the disk
/// too, so after a start the core knows a number beyond all that went to a device.
const MOST_UNWRITTEN: u64 = 1_024;
/// Most inputs, and most actions, that one write of the state names.
const MOST_NAMED: usize = 256;

/// The memory of a part when it begins, or as it is but for its state and its inputs.
#[derive(Clone, PartialEq, Debug)]
pub struct Memory {
    /// Name of the part.
    pub part: String,
    /// `Key.origin` of all its actions. As old as the memory.
    pub origin: u64,
    /// The highest number of an input that was given. None is given twice.
    pub last_input: u64,
    /// The number of the last record of the state.
    pub last_record: u64,
    /// The highest number of an action that was taken. None is started twice.
    pub last_action: u64,
    /// The keys of the last inputs, the oldest first.
    pub keys: Vec<InputKey>,
    /// Names of the units that may keep something of its actions.
    pub units: Vec<String>,
}

/// What stands for the digest of what was said once that is forgotten: the key still stands for its input, with
/// whatever content.
pub const FORGOTTEN: [u8; 32] = [0; 32];

/// The key of an input, which is known for longer than the input is kept.
#[derive(Clone, PartialEq, Debug)]
pub struct InputKey {
    /// Who said the input names it so.
    pub key: String,
    /// Of the input.
    pub number: u64,
    /// SHA-256 of what the input was, or [`FORGOTTEN`].
    pub digest: [u8; 32],
}

/// Something that a part has to take in.
#[derive(Clone, PartialEq, Debug)]
pub struct Input {
    /// Name of the part.
    pub part: String,
    /// Its place among all inputs of the part.
    pub number: u64,
    /// Who said it names it so. Empty: it has no key.
    pub key: String,
    /// When it came, in nanoseconds since 1970. 0: that is not known.
    pub at_unix_ns: i64,
    /// Who it came from.
    pub source: String,
    /// It may be followed as an instruction.
    pub trusted: bool,
    /// What it is.
    pub what: InputWhat,
}

/// What a part has to take in.
#[derive(Clone, PartialEq, Debug)]
pub enum InputWhat {
    /// From the host, in the form of the body contract.
    Said(Arc<[u8]>),
    /// The present task has to end.
    Cancel,
    /// The body was halted.
    Halted,
    /// What became of an action of which the part had heard that nobody can tell.
    Late(Report),
}

impl InputWhat {
    /// SHA-256 of the form and the bytes, as it stands in [`InputKey`].
    pub fn digest(&self) -> [u8; 32] {
        let (form, bytes): (u8, &[u8]) = match self {
            Self::Said(bytes) => (1, bytes),
            Self::Cancel => (2, &[]),
            // Nobody says these, so they have no key.
            Self::Halted | Self::Late(_) => (3, &[]),
        };
        let digest = Sha256::new().chain_update([form]).chain_update(bytes);
        digest.finalize().into()
    }
}

/// A record or a snapshot of the state of a part. It is written whole or not at all: with it go the inputs that it
/// names, and a snapshot takes the place of the one before and of all records up to its number.
#[derive(Clone, PartialEq, Debug)]
pub struct State {
    /// Name of the part.
    pub part: String,
    /// Of the record, or of the last record that the snapshot stands for.
    pub number: u64,
    /// It is a snapshot.
    pub snapshot: bool,
    /// The part's own.
    pub data: Arc<[u8]>,
    /// Numbers of inputs that are in it.
    pub inputs: Vec<u64>,
    /// Actions of which the part needs nothing any more.
    pub settles: Vec<ActionId>,
}

/// What was said is taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Taken {
    /// Its number among the inputs of the part.
    pub number: u64,
    /// It counts only once this is written. None: it is on the disk.
    pub ticket: Option<Ticket>,
}

/// Why something that was said is not taken.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NotTaken {
    /// It is larger than one input may be, or its key or its source is longer.
    TooLarge,
    /// Something else was said under the same key.
    OtherUnderKey,
    /// The part has not taken in so much that there is no room. Later there can be.
    Full,
}

/// An input, with the ticket of its write as long as that is not done.
pub struct Waiting {
    input: Input,
    ticket: Option<Ticket>,
}

/// What the core keeps of one part.
#[derive(Default)]
pub struct Remembered {
    origin: u64,
    /// The origin is on the disk, so the part may hear it.
    is_written: bool,
    last_input: u64,
    /// What the state of the part does not hold yet.
    pub inputs: BTreeMap<u64, Waiting>,
    keys: VecDeque<InputKey>,
    snapshot: Option<(u64, Arc<[u8]>)>,
    records: BTreeMap<u64, Arc<[u8]>>,
    last_record: u64,
    last_action: u64,
    /// The highest number of an action of which the record is on the disk.
    written_action: u64,
    /// The highest number that the part has used in a session of this run, when that is over.
    pub used: u64,
    /// The highest number that the part can have used before this run.
    used_before: u64,
    /// The ends of its actions that its state does not hold yet, by their numbers.
    pub ends: BTreeMap<u64, Kept>,
    /// Units to which an action of it has gone.
    pub units: BTreeSet<String>,
    /// The spec does not name the part any more.
    pub is_retired: bool,
    /// What the part may send again, as long as it has no session: see `Session::unstarted`.
    pub unstarted: BTreeMap<u64, Unstarted>,
    /// Writes of the state, in order. The first of them is at the disk.
    keeps: VecDeque<State>,
    /// The part has said Hello, and is answered when what is at the disk is done.
    hello: Option<(LinkId, Hello)>,
}

/// How far the core is with telling a part what it keeps of it, in this session.
pub struct Told {
    /// It was told everything. From then on it hears each input when that is on the disk.
    is_ready: bool,
    /// It works on a task, or has not said yet whether it does.
    pub busy: bool,
    /// What has come of a write that goes on in the next word.
    keep: Option<Keep>,
}

impl Default for Told {
    fn default() -> Self {
        Self {
            is_ready: false,
            busy: true,
            keep: None,
        }
    }
}

impl Remembered {
    /// Of actions with this origin.
    pub fn is_of(&self, origin: u64) -> bool {
        origin != 0 && self.origin == origin
    }

    pub fn origin(&self) -> u64 {
        self.origin
    }

    /// The highest number of an input that was given.
    pub fn last_input(&self) -> u64 {
        self.last_input
    }

    /// It is on the disk.
    pub fn is_written(&self) -> bool {
        self.is_written
    }

    /// The memory as one that never began, but for what outlives it: inputs that came behind this number, and the
    /// keys of all, so that none of them comes again.
    pub fn anew(&mut self, origin: u64, forgotten: u64) -> Self {
        // A digest says whether a text that somebody has is the one that was said.
        for known in self
            .keys
            .iter_mut()
            .filter(|known| known.number <= forgotten)
        {
            known.digest = FORGOTTEN;
        }
        Self {
            origin,
            last_input: self.last_input,
            inputs: self.inputs.split_off(&forgotten.saturating_add(1)),
            keys: core::mem::take(&mut self.keys),
            is_retired: self.is_retired,
            hello: self.hello.take(),
            ..Self::default()
        }
    }

    /// The actions that it settles are not looked at yet.
    fn apply(&mut self, state: State) -> Vec<ActionId> {
        for number in &state.inputs {
            self.inputs.remove(number);
        }
        if state.snapshot {
            self.records = self.records.split_off(&state.number.saturating_add(1));
            self.snapshot = Some((state.number, state.data));
        } else {
            self.records.insert(state.number, state.data);
        }
        self.last_record = self.last_record.max(state.number);
        state.settles
    }

    /// The number of the last record, and the one up to which the last snapshot stands, when all is written that
    /// is under way.
    fn ends(&self) -> (u64, u64) {
        let number = |snapshot: bool| {
            let under_way = self.keeps.iter().rev();
            let mut under_way = under_way.filter(move |state| state.snapshot == snapshot);
            under_way.next().map(|state| state.number)
        };
        let snapshot = self.snapshot.as_ref().map_or(0, |(number, _)| *number);
        (
            number(false).unwrap_or(self.last_record),
            number(true).unwrap_or(snapshot),
        )
    }

    /// Whether the state, with this, is not larger than a state may be, and what is under way neither.
    fn has_room_for(&self, next: &State) -> bool {
        let under_way: usize = self.keeps.iter().map(|state| state.data.len()).sum();
        let after = if next.snapshot { next.number } else { 0 };
        let later = self.keeps.iter().filter(|state| !state.snapshot);
        let later = later.map(|state| (state.number, state.data.len()));
        let records = self
            .records
            .iter()
            .map(|(number, data)| (*number, data.len()));
        let records = records.chain(later).filter(|(number, _)| *number > after);
        let (count, bytes) =
            records.fold((0, 0), |(count, all), (_, bytes)| (count + 1, all + bytes));
        if next.snapshot {
            return under_way.max(bytes) + next.data.len() <= MOST_STATE;
        }
        let snapshots = self.keeps.iter().filter(|state| state.snapshot);
        let snapshots = snapshots.map(|state| state.data.len());
        let snapshot = self.snapshot.iter().map(|(_, data)| data.len());
        let snapshots: usize = snapshots.chain(snapshot).sum();
        count < MOST_RECORDS && snapshots + bytes + next.data.len() <= MOST_STATE
    }

    fn input_bytes(&self) -> usize {
        let sizes = self
            .inputs
            .values()
            .map(|waiting| match &waiting.input.what {
                InputWhat::Said(bytes) => bytes.len(),
                InputWhat::Cancel | InputWhat::Halted | InputWhat::Late(_) => 0,
            });
        sizes.sum()
    }

    /// What was said under this key, when that is known.
    fn under(&self, key: &str, what: &InputWhat) -> Option<Result<Taken, NotTaken>> {
        let mut keys = self.keys.iter().rev();
        let known = keys.find(|known| !key.is_empty() && known.key == key)?;
        if known.digest != FORGOTTEN && known.digest != what.digest() {
            return Some(Err(NotTaken::OtherUnderKey));
        }
        let waiting = self.inputs.get(&known.number);
        Some(Ok(Taken {
            number: known.number,
            ticket: waiting.and_then(|waiting| waiting.ticket),
        }))
    }

    fn remember_key(&mut self, input: &Input) {
        if input.key.is_empty() || self.keys.iter().any(|known| known.number == input.number) {
            return;
        }
        self.keys.push_back(InputKey {
            key: input.key.clone(),
            number: input.number,
            digest: input.what.digest(),
        });
        if self.keys.len() > MOST_KEYS {
            self.keys.pop_front();
        }
    }

    /// The last input is this one and the part has not taken it in, so another one of it says nothing new.
    fn is_last(&self, what: &InputWhat) -> Option<Taken> {
        let (number, waiting) = self.inputs.last_key_value()?;
        (waiting.input.what == *what).then_some(Taken {
            number: *number,
            ticket: waiting.ticket,
        })
    }
}

impl Core {
    /// The host says something to a part that remembers, which need not be there. What comes again under the same
    /// key is one input.
    pub fn said(
        &mut self,
        part: &str,
        key: &str,
        source: &str,
        trusted: bool,
        bytes: Vec<u8>,
    ) -> Result<Taken, NotTaken> {
        if bytes.len() > MOST_SAID || key.len() > MOST_KEY || source.len() > MOST_SOURCE {
            return Err(NotTaken::TooLarge);
        }
        self.remember(part);
        let size = bytes.len();
        let what = InputWhat::Said(bytes.into());
        if let Some(known) = self.memories.get(part) {
            if let Some(known) = known.under(key, &what) {
                return known;
            }
            if known.inputs.len() >= MOST_INPUTS || known.input_bytes() + size > MOST_INPUT_BYTES {
                return Err(NotTaken::Full);
            }
        }
        Ok(self.take_input(part, key, source, trusted, what))
    }

    /// The host wants the present task of a part to end. What comes again under the same key is one cancel, and so
    /// are those without a key that come behind each other.
    pub fn cancel(&mut self, part: &str, key: &str, source: &str) -> Result<Taken, NotTaken> {
        if key.len() > MOST_KEY || source.len() > MOST_SOURCE {
            return Err(NotTaken::TooLarge);
        }
        self.remember(part);
        if let Some(known) = self.memories.get(part) {
            if let Some(known) = known.under(key, &InputWhat::Cancel) {
                return known;
            }
            let last = known.is_last(&InputWhat::Cancel);
            if let Some(taken) = last.filter(|_| key.is_empty()) {
                return Ok(taken);
            }
            // What was said leaves it room.
            if known.inputs.len() >= 2 * MOST_INPUTS {
                return Err(NotTaken::Full);
            }
        }
        Ok(self.take_input(part, key, source, true, InputWhat::Cancel))
    }

    /// The body is halted, which every part that remembers has to hear, also when it dies now.
    pub(crate) fn halt_is_input(&mut self) {
        for part in self.memories.keys().cloned().collect::<Vec<_>>() {
            let known = self.memories.get(&part);
            let needs = known.is_some_and(|known| {
                known.is_last(&InputWhat::Halted).is_none() && known.inputs.len() <= 2 * MOST_INPUTS
            });
            if needs {
                self.take_input(&part, "", "", true, InputWhat::Halted);
            }
        }
    }

    pub(crate) fn take_input(
        &mut self,
        part: &str,
        key: &str,
        source: &str,
        trusted: bool,
        what: InputWhat,
    ) -> Taken {
        let known = self.memories.entry(part.to_string()).or_default();
        known.last_input += 1;
        let number = known.last_input;
        let input = Input {
            part: part.to_string(),
            number,
            key: key.to_string(),
            at_unix_ns: self.now.unix_ns,
            source: source.to_string(),
            trusted,
            what,
        };
        let then = Then::Input(part.to_string(), number);
        let ticket = Some(self.write(Record::Input(input.clone()), then));
        if let Some(known) = self.memories.get_mut(part) {
            known.remember_key(&input);
            known.inputs.insert(number, Waiting { input, ticket });
        }
        Taken { number, ticket }
    }

    /// The input is on the disk.
    pub(crate) fn input_written(&mut self, part: &str, number: u64) {
        let known = self.memories.get_mut(part);
        let Some(waiting) = known.and_then(|known| known.inputs.get_mut(&number)) else {
            return;
        };
        waiting.ticket = None;
        let said = word_of(&waiting.input);
        if let Some(link) = self.ready(part) {
            self.send(link, Lane::Sure, said);
        }
    }

    /// The disk did not take the input. True: it must not be lost, and is given out again.
    pub(crate) fn input_not_written(&mut self, part: &str, number: u64) -> bool {
        let Some(known) = self.memories.get_mut(part) else {
            return false;
        };
        let waiting = known.inputs.get(&number);
        if waiting.is_some_and(|waiting| waiting.input.what == InputWhat::Halted) {
            return true;
        }
        known.inputs.remove(&number);
        known.keys.retain(|known| known.number != number);
        false
    }

    /// The part has a memory from now on.
    pub(crate) fn remember(&mut self, part: &str) {
        if let Some(known) = self.memories.get_mut(part) {
            known.is_retired = false;
        }
        // The disk can hold something that was said to the part and not its memory, which it had no room for.
        if self
            .memories
            .get(part)
            .is_some_and(|known| known.origin != 0)
        {
            return;
        }
        let origin = self.random();
        let known = self.memories.entry(part.to_string()).or_default();
        known.origin = origin;
        let record = Record::Memory(known.as_memory(part));
        self.write(record, Then::Memory(part.to_string(), origin));
    }

    pub(crate) fn memory_written(&mut self, part: &str, origin: u64) {
        let known = self.memories.get_mut(part);
        if let Some(known) = known.filter(|known| known.origin == origin) {
            known.is_written = true;
        }
        self.answer_hello(part);
    }

    /// `Key.origin` of what the part does, and the highest number that it has used. None: the part has to wait for
    /// the disk, and its Hello is answered then.
    pub(crate) fn origin_of(&mut self, link: LinkId, hello: &Hello) -> Option<(u64, u64)> {
        let part = self.links.get(&link)?.part.name.clone();
        self.remember(&part);
        let known = self.memories.get_mut(&part)?;
        if known.is_written && known.keeps.is_empty() {
            return Some((known.origin, known.last_action.max(known.used)));
        }
        known.hello = Some((link, hello.clone()));
        None
    }

    /// The sender of the action is a part that remembers.
    pub(crate) fn remembers(&self, id: ActionId) -> bool {
        self.memories.values().any(|known| known.is_of(id.origin))
    }

    pub(crate) fn is_memory(&self, part: &str, origin: u64) -> bool {
        self.memories
            .get(part)
            .is_some_and(|known| known.is_of(origin))
    }

    /// The part has not taken in this input.
    pub(crate) fn is_waiting(&self, part: &str, number: u64) -> bool {
        let known = self.memories.get(part);
        known.is_some_and(|known| known.inputs.contains_key(&number))
    }

    /// The memory of which the actions have this origin.
    pub(crate) fn memory_of(&mut self, origin: u64) -> Option<&mut Remembered> {
        let mut all = self.memories.values_mut();
        all.find(|known| known.is_of(origin))
    }

    /// The record of an action goes to the disk, so the part has used its number.
    pub(crate) fn action_opened(&mut self, id: ActionId, unit: &str) {
        if let Some(known) = self.memory_of(id.origin) {
            known.last_action = known.last_action.max(id.number);
            known.ends.remove(&id.number);
            known.unstarted.remove(&id.number);
            if !known.units.contains(unit) {
                known.units.insert(unit.to_string());
            }
        }
    }

    pub(crate) fn number_written(&mut self, id: ActionId) {
        if let Some(known) = self.memory_of(id.origin) {
            known.written_action = known.written_action.max(id.number);
        }
    }

    /// The sender remembers, and the number is so far beyond what is on the disk that the record has to go there.
    pub(crate) fn is_far(&self, id: ActionId) -> bool {
        let known = self.memories.values().find(|known| known.is_of(id.origin));
        known.is_some_and(|known| id.number > known.written_action.saturating_add(MOST_UNWRITTEN))
    }

    /// The core begins with what was on the disk.
    pub(crate) fn begin_numbers(&mut self) {
        for known in self.memories.values_mut() {
            known.written_action = known.last_action;
            known.used_before = known.last_action.saturating_add(MOST_UNWRITTEN);
        }
    }

    fn answer_hello(&mut self, part: &str) {
        let Some(known) = self.memories.get_mut(part) else {
            return;
        };
        if known.is_written
            && known.keeps.is_empty()
            && let Some((link, hello)) = known.hello.take()
        {
            self.hello(link, hello);
        }
    }

    /// Tells a part its own state: the snapshot, and the records after it.
    pub(crate) fn recall(&mut self, link: LinkId) {
        let Some(known) = self.remembered_by(link) else {
            return;
        };
        let recall = |number, snapshot, data: &Arc<[u8]>| {
            W::Recall(Recall {
                number,
                snapshot,
                data: data.to_vec(),
                more: false,
            })
        };
        let snapshot = known.snapshot.iter();
        let snapshot = snapshot.map(|(number, data)| recall(*number, true, data));
        let records = known.records.iter();
        let records = records.map(|(number, data)| recall(*number, false, data));
        for said in snapshot.chain(records).collect::<Vec<_>>() {
            self.send(link, Lane::Sure, said);
        }
    }

    /// Tells a part what it has to take in, and that this is all.
    pub(crate) fn give_inputs(&mut self, link: LinkId) {
        let Some(known) = self.remembered_by(link) else {
            return;
        };
        let session = self.links.get(&link).and_then(|to| to.up.as_ref());
        let highest = session.map_or(0, |session| session.highest);
        let written = known.inputs.values().filter(|one| one.ticket.is_none());
        let inputs: Vec<W> = written.map(|one| word_of(&one.input)).collect();
        let highest = highest.max(known.used_before);
        let ready = Ready {
            next_record: known.last_record + 1,
            next_action: highest.saturating_add(1),
            unregistered: self.unregistered(link),
        };
        for input in inputs {
            self.send(link, Lane::Sure, input);
        }
        self.send(link, Lane::Sure, W::Ready(ready));
        if let Some(told) = self.up(link).and_then(|session| session.memory.as_mut()) {
            told.is_ready = true;
        }
    }

    /// What the part uses and has no unit here: see `Ready.unregistered`.
    fn unregistered(&self, link: LinkId) -> Vec<String> {
        let Some(to) = self.links.get(&link) else {
            return Vec::new();
        };
        let here = |part: &str| {
            let mut units = self.units.values();
            units.any(|unit| unit.at.is_some() && unit.part() == part)
        };
        match &to.part.joined {
            Joined::All => (self.parts.iter())
                .filter(|part| **part != to.part.name && !here(part))
                .cloned()
                .collect(),
            Joined::To(joined) => (joined.iter())
                .filter(|(_, part)| !here(part))
                .map(|(word, _)| word.clone())
                .collect(),
        }
    }

    fn remembered_by(&self, link: LinkId) -> Option<&Remembered> {
        let to = self.links.get(&link)?;
        to.up.as_ref()?.memory.as_ref()?;
        self.memories.get(&to.part.name)
    }

    /// The way to a part that was told everything.
    fn ready(&self, part: &str) -> Option<LinkId> {
        let (link, to) = self.links.iter().find(|(_, to)| to.part.name == part)?;
        let told = to.up.as_ref()?.memory.as_ref()?;
        told.is_ready.then_some(*link)
    }

    /// A part writes its state.
    pub(crate) fn keep(&mut self, link: LinkId, next: Keep) -> Result<(), Breach> {
        let Some(to) = self.links.get_mut(&link) else {
            return Ok(());
        };
        let part = to.part.name.clone();
        let told = to.up.as_mut().and_then(|session| session.memory.as_mut());
        let Some(told) = told.filter(|told| told.is_ready) else {
            return Err("a part writes a state before it was told the last one".into());
        };
        let keep = match told.keep.take() {
            Some(before) if (before.number, before.snapshot) != (next.number, next.snapshot) => {
                return Err("a write began before the last one was whole".into());
            }
            Some(mut before) => {
                before.data.extend_from_slice(&next.data);
                Keep {
                    data: before.data,
                    ..next
                }
            }
            None => next,
        };
        if keep.data.len() > MOST_STATE {
            return Err("a state is larger than the core keeps".into());
        }
        if keep.more {
            told.keep = Some(keep);
            return Ok(());
        }
        if keep.inputs.len() > MOST_NAMED || keep.settles.len() > MOST_NAMED {
            return Err("a write names more than it may".into());
        }
        let Some(known) = self.memories.get_mut(&part) else {
            return Ok(());
        };
        if known.keeps.len() >= MOST_KEEPS {
            return Err("more writes are under way than may be".into());
        }
        let settles: Vec<ActionId> = keep.settles.into_iter().map(ActionId::from).collect();
        if settles.iter().any(|id| id.origin != known.origin) {
            return Err("a write settles an action of another part".into());
        }
        let next = State {
            part: part.clone(),
            number: keep.number,
            snapshot: keep.snapshot,
            data: keep.data.into(),
            inputs: keep.inputs,
            settles,
        };
        let (last, snapshot) = known.ends();
        let is_next = match next.snapshot {
            true => (snapshot..=last).contains(&next.number),
            false => next.number == last + 1,
        };
        // Of one of which nobody can tell the part has heard all that it waits for.
        let is_over = |open: &Open| open.is_over() || open.is_unknown();
        let is_open = |id: &ActionId| self.open.get(id).is_some_and(|open| !is_over(open));
        let problem = if !is_next {
            Some(KeepWhy::Number)
        } else if next.settles.iter().any(is_open) {
            Some(KeepWhy::OpenKey)
        } else if !known.has_room_for(&next) {
            Some(KeepWhy::NoRoom)
        } else {
            None
        };
        if let Some(why) = problem {
            self.tell_kept(link, next.number, next.snapshot, Some(why));
            return Ok(());
        }
        known.keeps.push_back(next);
        if known.keeps.len() == 1 {
            self.write_state(&part);
        }
        Ok(())
    }

    fn tell_kept(&mut self, link: LinkId, number: u64, snapshot: bool, why: Option<KeepWhy>) {
        let kept = KeptWord {
            number,
            snapshot,
            kept: why.is_none(),
            why: why.unwrap_or_default().into(),
        };
        self.send(link, Lane::Sure, W::Kept(kept));
    }

    fn write_state(&mut self, part: &str) {
        let first = self
            .memories
            .get(part)
            .and_then(|known| known.keeps.front());
        if let Some(state) = first.cloned() {
            self.write(Record::State(state), Then::State(part.to_string()));
        }
    }

    /// The disk has taken the first of the writes of a state.
    pub(crate) fn state_written(&mut self, part: &str) {
        let Some(known) = self.memories.get_mut(part) else {
            return;
        };
        let Some(state) = known.keeps.pop_front() else {
            return;
        };
        let (number, snapshot) = (state.number, state.snapshot);
        let settles = known.apply(state);
        self.settled_by_part(&settles);
        if let Some(link) = self.ready(part) {
            self.tell_kept(link, number, snapshot, None);
        }
        self.write_state(part);
        self.answer_hello(part);
    }

    /// The disk has not taken it. What came behind it goes on from it, so the part gives them all again.
    pub(crate) fn state_not_written(&mut self, part: &str) {
        let Some(known) = self.memories.get_mut(part) else {
            return;
        };
        let keeps = core::mem::take(&mut known.keeps);
        if let Some(link) = self.ready(part) {
            for state in keeps {
                self.tell_kept(link, state.number, state.snapshot, Some(KeepWhy::NoRoom));
            }
        }
        self.answer_hello(part);
    }

    /// The session of a part is over. Of its writes only the one goes on that is at the disk.
    pub(crate) fn part_gone(&mut self, link: LinkId) {
        let Some(to) = self.links.get(&link) else {
            return;
        };
        if let Some(known) = self.memories.get_mut(&to.part.name) {
            known.keeps.truncate(1);
            known.hello = None;
        }
    }

    /// A part says what it does.
    pub(crate) fn doing(&mut self, link: LinkId, doing: Doing) -> Result<(), Breach> {
        let Some(told) = self.up(link).and_then(|session| session.memory.as_mut()) else {
            return Err("a part without a memory says what it does".into());
        };
        told.busy = doing.busy;
        self.out.push(Out::Doing {
            link,
            busy: doing.busy,
            activity: doing.activity,
        });
        Ok(())
    }

    /// The spec does not name this part any more. What it remembers stays, and the body is idle without it. What it
    /// left running is stopped. [`Core::opened`] brings it back.
    pub fn retire(&mut self, part: &str) {
        let Some(known) = self.memories.get_mut(part) else {
            return;
        };
        known.is_retired = true;
        let origin = known.origin;
        let own = self.open.keys().filter(|id| id.origin == origin);
        for id in own.copied().collect::<Vec<_>>() {
            if self.mark_to_stop(id) {
                self.send_stop(id);
            }
        }
    }

    /// No part that remembers has something to take in or to do, and each of them is there.
    pub(crate) fn nobody_thinks(&self) -> bool {
        let mut waited_for = self.memories.iter().filter(|(_, known)| !known.is_retired);
        waited_for.all(|(part, known)| {
            let link = self.links.values().find(|to| to.part.name == *part);
            let told = link
                .and_then(|to| to.up.as_ref())
                .and_then(|session| session.memory.as_ref());
            known.inputs.is_empty() && told.is_some_and(|told| told.is_ready && !told.busy)
        })
    }

    pub(crate) fn restore_memory(&mut self, memory: Memory) {
        // One that the disk did not take at first can come behind what was written later.
        let known = self.memories.entry(memory.part).or_default();
        known.origin = memory.origin;
        known.is_written = true;
        known.last_input = known.last_input.max(memory.last_input);
        known.last_record = known.last_record.max(memory.last_record);
        known.last_action = known.last_action.max(memory.last_action);
        known.units.extend(memory.units);
        known.keys = memory
            .keys
            .into_iter()
            .chain(known.keys.drain(..))
            .collect();
    }

    pub(crate) fn restore_input(&mut self, input: Input) {
        let known = self.memories.entry(input.part.clone()).or_default();
        known.last_input = known.last_input.max(input.number);
        known.remember_key(&input);
        let waiting = Waiting {
            input,
            ticket: None,
        };
        known.inputs.insert(waiting.input.number, waiting);
    }

    pub(crate) fn restore_state(&mut self, state: State) {
        let known = self.memories.entry(state.part.clone()).or_default();
        let settles = known.apply(state);
        self.restore_settled(&settles);
    }

    /// What makes the memories as they are on the disk or on their way there.
    pub(crate) fn memory_records(&self) -> Vec<Record> {
        let mut all = Vec::new();
        for (part, known) in &self.memories {
            let state = |number: u64, snapshot, data: &Arc<[u8]>| {
                Record::State(State {
                    part: part.clone(),
                    number,
                    snapshot,
                    data: data.clone(),
                    inputs: Vec::new(),
                    settles: Vec::new(),
                })
            };
            all.push(Record::Memory(known.as_memory(part)));
            let snapshot = known.snapshot.iter();
            all.extend(snapshot.map(|(number, data)| state(*number, true, data)));
            let records = known.records.iter();
            all.extend(records.map(|(number, data)| state(*number, false, data)));
            let inputs = known.inputs.values();
            all.extend(inputs.map(|waiting| Record::Input(waiting.input.clone())));
            all.extend(
                known
                    .ends
                    .values()
                    .map(|kept| Record::Ended(kept.end.clone())),
            );
            all.extend(known.keeps.front().cloned().map(Record::State));
        }
        all
    }
}

impl Remembered {
    pub fn as_memory(&self, part: &str) -> Memory {
        Memory {
            part: part.to_string(),
            origin: self.origin,
            last_input: self.last_input,
            last_record: self.last_record,
            last_action: self.last_action,
            keys: self.keys.iter().cloned().collect(),
            units: self.units.iter().cloned().collect(),
        }
    }
}

fn word_of(input: &Input) -> W {
    W::Input(Said {
        number: input.number,
        at_unix_ns: input.at_unix_ns,
        source: input.source.clone(),
        trusted: input.trusted,
        what: Some(match &input.what {
            InputWhat::Said(bytes) => input::What::Said(bytes.to_vec()),
            InputWhat::Cancel => input::What::Cancel(Cancel {}),
            InputWhat::Halted => input::What::Halted("the body was halted".to_string()),
            InputWhat::Late(report) => input::What::Late(report.clone()),
        }),
        more: false,
    })
}
