//! The side of a brain in the words of the Link contract (docs/architecture/link.md).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, UNIX_EPOCH};

use adam_contract::body::v1beta1 as body;
use adam_contract::command::v1beta1 as command_present;
use adam_contract::core::v1beta1 as core_wire;
use adam_contract::files::v1beta1 as files_v1beta1;
use adam_contract::text::v1beta1 as text;
use adam_link as wire;
use adam_link::word::Word as W;
use bytes::Bytes;
use prost::Message;
use tokio::time::{Instant, sleep_until, timeout};

use super::{Activity, Attachment, Cause, Input, Inputted, News, Request, Told, Write};
use crate::brain::NotStored;
use crate::connection::Program;
use crate::connection::words::kinds::{self, Family};
use crate::connection::words::{
    BESIDE_DATA, Flow, Id, LEAST_WORD, LOST_AFTER, MAX_WORD, Out, Reader, VERSION, cut, greet, id,
    key, split, wire_key, written,
};
use crate::device::{Device, Limits, Observation, Seen, State, Use};
use crate::end::{End, Outcome, Why};
use crate::key::Key;
use crate::kinds::files;
use crate::moment::Moment;
use crate::session::SessionError;

/// Most inputs and most keys that one write names.
const MOST_NAMED: usize = 256;

/// Most bytes of one read of a file, as the kind `files` has it.
const MOST_READ: usize = 8 << 20;

/// A device as the core has said it so far.
#[derive(Debug)]
struct Said {
    unit: String,
    device: wire::Device,
}

#[derive(Debug)]
pub(super) struct Brain {
    /// The kinds that the part uses.
    uses: Vec<Arc<Family>>,
    sure: Reader,
    urgent: Reader,
    out: Out,
    /// What is said before all else.
    before: Out,
    /// The core's side, as its `Hello` said it.
    origin: u64,
    run: u64,
    /// The answers to `Hello` that are still to come.
    unanswered: u32,
    /// The core takes what a call of a model used.
    counts: bool,
    max_word: usize,
    clock: (u64, Instant),
    /// `Alive` is said by the loop that does the work and never beside it, so a brain that hangs
    /// is seen to.
    alive_every: Duration,
    heard: Instant,
    said: Instant,
    waiting: VecDeque<Told>,
    devices: BTreeMap<u32, Said>,
    /// The unit of the batch of devices that has not ended.
    unit: Option<String>,
    halted: bool,
    /// The parts of what comes in several words.
    recall: Vec<u8>,
    input: Vec<u8>,
    events: HashMap<(u32, u32), Vec<u8>>,
    /// The number of the next action, 0 before `Ready`.
    next_action: AtomicU64,
    /// The kind of the device of each action sent in this session.
    sent: Mutex<HashMap<Id, Arc<Family>>>,
    /// The reads of files whose content comes.
    reads: Mutex<HashMap<Id, Reading>>,
    flow: Mutex<Flow>,
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn moment(us: u64) -> Moment {
    Moment::of(i64::try_from(us.saturating_mul(1000)).unwrap_or(i64::MAX))
}

impl Brain {
    pub(super) async fn open(
        main: StdUnixStream,
        urgent: StdUnixStream,
        program: Program,
        uses: &[Use],
    ) -> Result<Self, SessionError> {
        let mut families: Vec<Arc<Family>> = Vec::new();
        let mut said = Vec::with_capacity(uses.len());
        for used in uses {
            let family = kinds::family(&used.kind).ok_or(SessionError::Misuse(
                "a kind that has no form in the Link contract",
            ))?;
            said.push(wire::Use {
                name: used.name.clone(),
                kind: family.name.clone(),
                holds: used.holds,
                can_lack: used.can_lack,
            });
            families.push(Arc::new(family));
        }
        let (mut sure, out) = split(main)?;
        let (urgent, before) = split(urgent)?;
        let hello = wire::Hello {
            versions: vec![VERSION],
            uses: said,
            max_word: MAX_WORD,
            lost_after_ms: u32::try_from(LOST_AFTER.as_millis()).unwrap_or(u32::MAX),
            room: MAX_WORD,
            can: vec![wire::Addition::Flow.into(), wire::Addition::Memory.into()],
            program: cut(format!("{} {}", program.name, program.version), 48),
            ..wire::Hello::default()
        };
        let (core, unanswered) = greet(&mut sure, &out, &hello).await?;
        if core.versions.first() != Some(&VERSION) {
            return Err(SessionError::Broken("a version that was not offered"));
        }
        if core.max_word < LEAST_WORD {
            return Err(SessionError::Broken("a largest word that is too small"));
        }
        let takes = core.can.contains(&wire::Addition::Flow.into());
        let counts = core.can.contains(&wire::Addition::Use.into());
        let now = Instant::now();
        Ok(Self {
            uses: families,
            sure,
            urgent,
            out,
            before,
            origin: core.origin,
            run: core.run,
            unanswered,
            counts,
            max_word: core.max_word as usize,
            clock: (core.now_us, now),
            alive_every: Duration::from_millis(u64::from(core.lost_after_ms.max(50)) / 4),
            heard: now,
            said: now,
            waiting: VecDeque::new(),
            devices: BTreeMap::new(),
            unit: None,
            halted: false,
            recall: Vec::new(),
            input: Vec::new(),
            events: HashMap::new(),
            next_action: AtomicU64::new(0),
            sent: Mutex::new(HashMap::new()),
            reads: Mutex::new(HashMap::new()),
            flow: Mutex::new(Flow::new(if takes { core.room as usize } else { 0 })),
        })
    }

    fn now_us(&self) -> u64 {
        let since = u64::try_from(self.clock.1.elapsed().as_micros()).unwrap_or(u64::MAX);
        self.clock.0.saturating_add(since)
    }

    pub(super) fn now(&self) -> Moment {
        moment(self.now_us())
    }

    pub(super) async fn next(&mut self) -> Result<Told, SessionError> {
        loop {
            if let Some(told) = self.waiting.pop_front() {
                return Ok(told);
            }
            if self.said.elapsed() >= self.alive_every {
                self.said = Instant::now();
                self.out.queue(W::Alive(wire::Alive::default()))?;
            }
            let word = tokio::select! {
                biased;
                word = self.urgent.next() => word?,
                word = self.sure.next() => word?,
                () = sleep_until(self.said + self.alive_every) => continue,
                () = sleep_until(self.heard + LOST_AFTER) => return Err(SessionError::CoreLost),
            };
            self.heard = Instant::now();
            self.hear(word.ok_or(SessionError::CoreLost)?)?;
        }
    }

    fn hear(&mut self, word: W) -> Result<(), SessionError> {
        match word {
            W::Bye(bye) => return Err(SessionError::Refused(bye.text)),
            // The answer to a Hello that was said again.
            W::Hello(core) if core.run == self.run && self.unanswered > 0 => {
                self.unanswered -= 1;
            }
            // The core began anew.
            W::Hello(_) => return Err(SessionError::CoreLost),
            W::Alive(alive) => self.clock = (self.now_us().max(alive.now_us), Instant::now()),
            W::Recall(recall) => {
                self.recall.extend_from_slice(&recall.data);
                if !recall.more {
                    let data = std::mem::take(&mut self.recall);
                    let number = recall.number;
                    self.waiting.push_back(if recall.snapshot {
                        Told::Snapshot {
                            last_record: number,
                            data,
                        }
                    } else {
                        Told::Record { number, data }
                    });
                }
            }
            W::Register(register) => self.devices(register),
            W::Event(event) => self.event(event),
            W::Input(input) => self.input(input)?,
            W::Ready(ready) => {
                self.next_action
                    .fetch_max(ready.next_action.max(1), Ordering::Relaxed);
                self.waiting.push_back(Told::Ready {
                    next_record: ready.next_record,
                });
                self.waiting.push_back(Told::CaughtUp);
            }
            W::Kept(kept) => self.kept(&kept),
            W::Report(report) => {
                if let (Some(name), Some(what)) = (report.key, report.what) {
                    let id = (name.origin, name.number);
                    let mut news = news(what);
                    if matches!(news, News::Ended(_) | News::NotStarted { .. }) {
                        locked(&self.sent).remove(&id);
                        // What was still to be given to it goes nowhere.
                        let mut flow = locked(&self.flow);
                        flow.forget(|other| other == id);
                        flow.pump(&self.out)?;
                        if let Some(reading) = locked(&self.reads).remove(&id)
                            && let News::Ended(end) = &mut news
                        {
                            reading.end(end);
                        }
                    }
                    self.waiting.push_back(Told::Action {
                        key: key(id)?,
                        news,
                    });
                }
            }
            W::Piece(piece) => self.piece(piece)?,
            W::Reached(reached) => {
                if let Some(name) = reached.key {
                    let id = (name.origin, name.number);
                    let mut flow = locked(&self.flow);
                    flow.applied(id, reached.retry, reached.position);
                    flow.pump(&self.out)?;
                    self.waiting.push_back(Told::Reached {
                        key: key(id)?,
                        position: reached.position,
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn family(&self, name: &str) -> Option<&Arc<Family>> {
        self.uses.iter().find(|family| family.name == name)
    }

    /// Takes one word of a batch of devices; the whole is told with the last one.
    fn devices(&mut self, register: wire::Register) {
        if let Some(unit) = register.unit {
            self.unit = Some(unit.name);
        }
        let unit = self.unit.clone().unwrap_or_default();
        for device in register.devices {
            if device.state() == wire::DeviceState::Gone {
                self.devices.remove(&device.number);
                continue;
            }
            let known = self.devices.entry(device.number).or_insert_with(|| Said {
                unit: unit.clone(),
                device: wire::Device::default(),
            });
            let said = &mut known.device;
            // A field that is not set again is as it was.
            said.number = device.number;
            said.state = device.state;
            said.generation = device.generation;
            said.epoch = device.epoch.max(said.epoch);
            if !device.name.is_empty() {
                said.name = device.name;
            }
            if !device.description.is_empty() {
                said.description = device.description;
            }
            said.kind = device.kind.or(said.kind.take());
            said.values = device.values.or(said.values.take());
            said.limits = device.limits.or(said.limits.take());
        }
        if register.more {
            return;
        }
        self.unit = None;
        let halted =
            (self.devices.values()).any(|known| known.device.state() == wire::DeviceState::Halted);
        if halted && !self.halted {
            self.waiting.push_back(Told::Halt);
        }
        self.halted = halted;
        let devices = self.devices.values().map(|known| self.device(known));
        let devices = devices.collect();
        self.waiting.push_back(Told::Devices(devices));
    }

    fn device(&self, known: &Said) -> Device {
        let said = &known.device;
        let kind = said.kind.as_ref().map_or("", |kind| kind.name.as_str());
        let family = self.family(kind);
        let limits = said.limits.clone().unwrap_or_default();
        let name = if known.unit.is_empty() {
            said.name.clone()
        } else {
            format!("{}.{}", known.unit, said.name)
        };
        Device {
            number: said.number,
            name,
            unit: known.unit.clone(),
            kind: family
                .and_then(|family| family.present)
                .unwrap_or(kind)
                .to_owned(),
            values: said.values.clone().unwrap_or_default().into(),
            limits: Limits::from_link(&limits),
            more_lasting: (limits.lasting.iter())
                .filter_map(|number| family?.action_name(*number).map(str::to_owned))
                .collect(),
            seen_on: String::new(),
            state: match said.state() {
                wire::DeviceState::Ready => State::Ready,
                wire::DeviceState::Taken => State::Taken,
                wire::DeviceState::Gone => State::Gone,
                wire::DeviceState::Halted => State::Halted,
                wire::DeviceState::Away | wire::DeviceState::Unspecified => State::Away,
            },
            description: said.description.clone(),
            epoch: said.epoch.into(),
        }
    }

    fn event(&mut self, event: wire::Event) {
        let at = (event.device, event.stream);
        self.events.entry(at).or_default().extend(&event.data);
        if event.more {
            return;
        }
        let data = self.events.remove(&at).unwrap_or_default();
        let stream = (self.devices.get(&event.device))
            .and_then(|known| known.device.kind.as_ref())
            .and_then(|kind| self.family(&kind.name))
            .and_then(|family| family.stream_name(event.stream));
        // Of a device or a stream that the part does not know, nothing can be read.
        let Some(stream) = stream else {
            return;
        };
        self.waiting.push_back(Told::Observed(Observation {
            device: event.device,
            stream: stream.to_owned(),
            sequence: event.sequence,
            happened: moment(event.at_us),
            generation: event.generation.into(),
            trusted: event.trusted,
            data: data.into(),
            lent: None,
            mark: event.at_us,
        }));
    }

    fn input(&mut self, input: wire::Input) -> Result<(), SessionError> {
        use wire::input::What;
        let what = match input.what {
            Some(What::Said(said)) => {
                self.input.extend(said);
                if input.more {
                    return Ok(());
                }
                let heard = std::mem::take(&mut self.input);
                let heard = text::Heard::decode(Bytes::from(heard))
                    .map_err(|_| SessionError::Broken("something said that is none"))?;
                let attachments = heard.attachments.into_iter().map(|one| Attachment {
                    media_type: one.media_type,
                    name: one.name,
                    data: one.data,
                });
                Some(Inputted::Said {
                    source: input.source,
                    trusted: input.trusted,
                    text: heard.text,
                    attachments: attachments.collect(),
                })
            }
            Some(What::Cancel(_)) => Some(Inputted::Cancel {
                reason: String::new(),
            }),
            Some(What::Halted(reason)) => Some(Inputted::Halted {
                by: input.source,
                reason,
            }),
            Some(What::Late(report)) => match (report.key, report.what) {
                (Some(name), Some(what)) => Some(Inputted::Late {
                    key: key((name.origin, name.number))?,
                    news: news(what),
                }),
                _ => None,
            },
            None => None,
        };
        // A form that is not known is taken in by its number like any other, or it comes for ever.
        let what = what.unwrap_or(Inputted::Cancel {
            reason: String::new(),
        });
        let at = u64::try_from(input.at_unix_ns)
            .ok()
            .filter(|ns| *ns > 0)
            .and_then(|ns| UNIX_EPOCH.checked_add(Duration::from_nanos(ns)));
        self.waiting.push_back(Told::Input(Input {
            number: input.number,
            at,
            what,
        }));
        Ok(())
    }

    fn kept(&mut self, kept: &wire::Kept) {
        let write = if kept.snapshot {
            Write::Snapshot(kept.number)
        } else {
            Write::Record(kept.number)
        };
        self.waiting.push_back(if kept.kept {
            Told::Stored(write)
        } else {
            let why = match kept.why() {
                wire::KeepWhy::NoRoom => NotStored::DiskFull,
                wire::KeepWhy::Number => NotStored::Number,
                wire::KeepWhy::OpenKey => NotStored::OpenKey,
                wire::KeepWhy::Unspecified => NotStored::Other,
            };
            Told::NotStored {
                write,
                why,
                reason: String::new(),
            }
        });
    }

    fn piece(&mut self, piece: wire::Piece) -> Result<(), SessionError> {
        let Some(name) = piece.key else {
            return Ok(());
        };
        let id = (name.origin, name.number);
        let count = match piece.count {
            0 => piece.data.len() as u64,
            count => u64::from(count),
        };
        let next_offset = piece.position.saturating_add(count);
        // It is the brain's now.
        self.out.queue(W::Reached(wire::Reached {
            key: Some(name),
            retry: piece.retry,
            position: next_offset,
        }))?;
        // The content of a file is given whole, with the end of the read.
        if let Some(reading) = locked(&self.reads).get_mut(&id) {
            reading.add(piece.position, &piece.data);
            return Ok(());
        }
        // Of an action that was sent before a new start the kind is not known here; of the common
        // kinds only a command gives pieces.
        let command = match locked(&self.sent).get(&id) {
            Some(family) => family.name == adam_kinds::command::KIND.name,
            None => self.family(adam_kinds::command::KIND.name).is_some(),
        };
        // What a command prints is the bytes themselves here, and a message in the module of the
        // kind.
        let data = Bytes::from(piece.data);
        let data = if command {
            command_present::Output { data }.encode_to_vec().into()
        } else {
            data
        };
        self.waiting.push_back(Told::Action {
            key: key(id)?,
            news: News::Output {
                stream: "output".to_owned(),
                offset: piece.position,
                next_offset,
                data,
            },
        });
        Ok(())
    }

    /// The name of an action as the contract has it, and the numbers after it are free.
    fn taken(&self, key: &Key) -> Result<wire::Key, SessionError> {
        let id = id(key)?;
        if id.0 == self.origin {
            self.next_action
                .fetch_max(id.1.saturating_add(1), Ordering::Relaxed);
        }
        Ok(wire_key(id))
    }

    pub(super) fn key(&self) -> Result<Key, SessionError> {
        let taken = self
            .next_action
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |next| {
                (next > 0).then(|| next.saturating_add(1))
            });
        let number = taken.map_err(|_| SessionError::Misuse("no name before Told::Ready"))?;
        key((self.origin, number))
    }

    fn say(&self, word: W) -> Result<(), SessionError> {
        let whole = wire::Word {
            word: Some(word.clone()),
        };
        if whole.encoded_len() > self.max_word {
            return Err(SessionError::Misuse("a word larger than the core takes"));
        }
        self.out.queue(word).map(drop)
    }

    pub(super) fn send(&self, request: Request) -> Result<(), SessionError> {
        let number = u32::try_from(request.device_number)
            .map_err(|_| SessionError::Misuse("a device that was not listed"))?;
        let family = (self.devices.get(&number))
            .and_then(|known| known.device.kind.as_ref())
            .and_then(|kind| self.family(&kind.name))
            .ok_or(SessionError::Misuse("a device that was not listed"))?;
        let action = family.action(&request.action).ok_or(SessionError::Misuse(
            "an action type that the kind does not have",
        ))?;
        let valid_us = u64::try_from(request.valid_for.as_micros()).unwrap_or(u64::MAX);
        let name = self.taken(&request.key)?;
        let id = (name.origin, name.number);
        let mut arguments = Vec::from(request.arguments);
        let mut content = None;
        if family.name == adam_kinds::files::KIND.name {
            if request.action == files::WRITE {
                let (said, bytes) = without_content(&arguments)?;
                if locked(&self.flow).room == 0 {
                    return Err(SessionError::Misuse("the core takes no pieces"));
                }
                arguments = said;
                content = Some(bytes);
            } else if request.action == files::READ {
                locked(&self.reads).insert(id, Reading::default());
            }
        }
        locked(&self.sent).insert(id, Arc::clone(family));
        self.say(W::Act(wire::Act {
            device: number,
            r#type: action,
            key: Some(name),
            arguments,
            seen_us: request.seen.map_or(0, Seen::sequence),
            epoch: u32::try_from(request.epoch).unwrap_or(u32::MAX),
            start_before_us: self.now_us().saturating_add(valid_us),
            ..wire::Act::default()
        }))?;
        let Some(content) = content else {
            return Ok(());
        };
        let count = u32::try_from(content.len())
            .map_err(|_| SessionError::Misuse("a file too large to write"))?;
        let piece = wire::Piece {
            key: Some(name),
            count,
            data: content.into(),
            last: true,
            ..wire::Piece::default()
        };
        let mut flow = locked(&self.flow);
        flow.add(id, piece, self.max_word)?;
        flow.pump(&self.out)
    }

    pub(super) fn cancel(&self, key: &Key) -> Result<(), SessionError> {
        let one = wire::StopOne {
            key: Some(self.taken(key)?),
            retry: 0,
        };
        let stop = wire::Stop {
            what: Some(wire::stop::What::One(one)),
            epoch: 0,
        };
        // Once before all else, and once behind all that was sent, which ends the wait of one
        // that has not come.
        self.before.queue(W::Stop(stop.clone()))?;
        self.say(W::Stop(stop))
    }

    pub(super) fn ask(&self, key: &Key, output_from: u64) -> Result<(), SessionError> {
        let ask = wire::Ask {
            key: Some(self.taken(key)?),
            from: output_from,
            ..wire::Ask::default()
        };
        self.say(W::Ask(ask))
    }

    pub(super) fn keep(
        &self,
        number: u64,
        snapshot: bool,
        data: &[u8],
        held: &[u64],
        settled: &[Key],
    ) -> Result<(), SessionError> {
        if held.len() > MOST_NAMED || settled.len() > MOST_NAMED {
            return Err(SessionError::Misuse("a write that names too much"));
        }
        let mut settles = Vec::with_capacity(settled.len());
        for key in settled {
            settles.push(wire_key(id(key)?));
        }
        let most = self.max_word.saturating_sub(BESIDE_DATA).max(1);
        let mut rest = data;
        let mut last = wire::Keep {
            number,
            snapshot,
            inputs: held.to_vec(),
            settles,
            ..wire::Keep::default()
        };
        // What the last word names goes with no data where both do not fit.
        let named = last.encoded_len();
        loop {
            if rest.len() + named + BESIDE_DATA <= self.max_word {
                last.data = rest.to_vec();
                return self.say(W::Keep(last));
            }
            let (part, after) = rest.split_at(rest.len().min(most));
            rest = after;
            self.say(W::Keep(wire::Keep {
                number,
                snapshot,
                data: part.to_vec(),
                more: true,
                ..wire::Keep::default()
            }))?;
            if rest.is_empty() {
                return self.say(W::Keep(last));
            }
        }
    }

    pub(super) fn send_piece(
        &self,
        key: &Key,
        position: u64,
        next_position: u64,
        data: Bytes,
        last: bool,
    ) -> Result<(), SessionError> {
        let name = self.taken(key)?;
        let count = u32::try_from(next_position.saturating_sub(position))
            .map_err(|_| SessionError::Misuse("a piece too large"))?;
        let piece = wire::Piece {
            key: Some(name),
            position,
            count,
            data: data.into(),
            last,
            ..wire::Piece::default()
        };
        let mut flow = locked(&self.flow);
        if flow.room == 0 {
            return Err(SessionError::Misuse("the core takes no pieces"));
        }
        flow.add((name.origin, name.number), piece, self.max_word)?;
        flow.pump(&self.out)
    }

    pub(super) fn report(
        &self,
        activity: Activity,
        message: &str,
        no_work: bool,
        cause: Option<Cause>,
    ) -> Result<(), SessionError> {
        use core_wire::BrainActivity as Wire;
        // The core takes a brain that is not busy for one with nothing to do.
        let busy = activity != Activity::Idle && !no_work;
        let activity = match activity {
            Activity::Idle => Wire::Idle,
            Activity::Working => Wire::Working,
            Activity::WaitingForModel => Wire::WaitingForModel,
            Activity::WaitingForDisk => Wire::WaitingForDisk,
            Activity::Stuck => Wire::Stuck,
        };
        let cause = match cause {
            None => text::Cause::Unspecified,
            Some(Cause::KeyRefused) => text::Cause::KeyRefused,
            Some(Cause::BalanceEmpty) => text::Cause::BalanceEmpty,
            Some(Cause::UsageLimit) => text::Cause::UsageLimit,
            Some(Cause::Other) => text::Cause::Other,
        };
        let shown = body::BrainState {
            brain: String::new(),
            activity: activity.into(),
            message: message.to_owned(),
            cause: cause.into(),
        };
        self.say(W::Doing(wire::Doing {
            busy,
            activity: shown.encode_to_vec(),
        }))
    }

    pub(super) fn used(&self, used: &core_wire::ModelUse) -> Result<(), SessionError> {
        if !self.counts {
            return Ok(());
        }
        let what = used.encode_to_vec();
        self.say(W::Used(wire::Used { what }))
    }

    pub(super) async fn close(self) {
        let bye = wire::Bye {
            why: wire::ByeWhy::Ending.into(),
            ..wire::Bye::default()
        };
        // An error says that the core is gone, and so that nobody waits for the word.
        if let Ok(wait) = self.out.queue(W::Bye(bye)) {
            let _ = timeout(Duration::from_secs(1), written(wait)).await;
        }
    }
}

/// The arguments of a `write` as the Link contract has them, and the content, which it takes in
/// pieces.
fn without_content(arguments: &[u8]) -> Result<(Vec<u8>, Bytes), SessionError> {
    let write = files_v1beta1::Write::decode(arguments)
        .map_err(|_| SessionError::Misuse("arguments that are no write"))?;
    let from = write.from.map(|from| match from {
        files_v1beta1::write::From::Digest(digest) => {
            adam_kinds::files::write::From::Digest(digest.into())
        }
        files_v1beta1::write::From::Absent(absent) => {
            adam_kinds::files::write::From::Absent(absent)
        }
    });
    let without = adam_kinds::files::Write {
        path: write.path,
        from,
        to: write.to.into(),
    };
    Ok((without.encode_to_vec(), write.content))
}

/// What came of the content of a file that is read.
#[derive(Debug, Default)]
struct Reading {
    content: Vec<u8>,
    /// A piece did not come, or there is more than a read holds.
    broken: bool,
}

impl Reading {
    fn add(&mut self, position: u64, data: &[u8]) {
        let fits = self.content.len() + data.len() <= MOST_READ;
        if position == self.content.len() as u64 && fits {
            self.content.extend_from_slice(data);
        } else {
            self.broken = true;
        }
    }

    /// Makes the end of the read into one that holds the content.
    fn end(self, end: &mut End) {
        if end.outcome != Outcome::Done {
            return;
        }
        let read = adam_kinds::files::ReadEnd::decode(end.detail.as_ref());
        match read {
            Ok(read) if !self.broken => {
                let whole = files::Content {
                    content: self.content.into(),
                    digest: read.digest.into(),
                    size: read.size,
                };
                end.detail = whole.encode();
            }
            _ => {
                end.outcome = Outcome::Failed;
                "the content of the file did not come whole".clone_into(&mut end.text);
                end.detail = Bytes::new();
            }
        }
    }
}

fn news(what: wire::report::What) -> News {
    use wire::report::What;
    match what {
        What::Sent(_) => News::Sent,
        What::Running(running) => News::Running {
            detail: running.detail.into(),
        },
        What::NotStarted(nothing) => News::NotStarted {
            why: why(nothing.why()),
            text: nothing.text,
        },
        What::Ended(ended) => {
            let outcome = match ended.outcome() {
                wire::Outcome::Done => Outcome::Done,
                wire::Outcome::Failed => Outcome::Failed,
                wire::Outcome::Stopped => Outcome::Stopped,
                wire::Outcome::Unspecified => Outcome::Unknown,
            };
            let mut end = End::new(outcome, why(ended.why()), ended.text.clone());
            end.at = (ended.at_us != 0).then(|| moment(ended.at_us));
            end.reached = ended.reached;
            end.detail = ended.detail.into();
            News::Ended(end)
        }
    }
}

fn why(why: wire::Why) -> Why {
    use wire::Why as W;
    match why {
        W::Unspecified => Why::Unspecified,
        W::Invalid => Why::Invalid,
        W::NoDevice => Why::NoDevice,
        W::NoType => Why::NoType,
        W::TooLarge => Why::TooLarge,
        W::OldEpoch => Why::OldEpoch,
        W::Late => Why::Late,
        W::Stale => Why::Stale,
        W::Taken => Why::Taken,
        W::Away => Why::Away,
        W::Halted => Why::Halted,
        W::Busy => Why::Busy,
        W::StoppedBefore => Why::StoppedBefore,
        W::NoRoom => Why::NoRoom,
        W::NotHeld => Why::NotHeld,
        W::Denied => Why::Denied,
        W::KeyUsed => Why::KeyUsed,
        W::NotArmed => Why::NotArmed,
        W::NotGuarded => Why::NotGuarded,
        W::Kind => Why::Kind,
        W::Stopped => Why::Stopped,
        W::Halt => Why::Halt,
        W::SenderGone => Why::SenderGone,
        W::Watchdog => Why::Watchdog,
        W::BadPiece => Why::BadPiece,
        W::Restarted => Why::Restarted,
        W::HandedOver => Why::HandedOver,
        W::NoAnswer => Why::NoAnswer,
        W::NoMemory => Why::NoMemory,
        W::PieceDenied => Why::PieceDenied,
    }
}
