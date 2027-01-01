//! A fake brain. Each line of a text it hears is a step:
//!
//! | Line | What it does |
//! |---|---|
//! | `run <script>` | runs a command and waits for its end |
//! | `read <path>` | reads a file |
//! | `write <path> <text>` | writes a new file |
//! | `call <tool> <JSON>` | calls a tool |
//! | `play <samples>` | plays silence on a speaker and waits for its end |
//! | `click <x> <y>` | clicks there on a monitor, and waits until it shows another color at its corner |
//! | `say <text>` | says something |
//! | anything else | is noted, and nothing is done |
//!
//! With the setting `model_url` it asks a [model](super::model) there for the lines, and does those.
//!
//! After the last line it says what came of each. It keeps to `docs/architecture/brain.md`: it writes
//! down first and acts after, asks by the repeat key after a loss, and sends nothing from before a stop.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use adam_contract::command::v1beta1::{Start, StartEnd, start_end::How};
use adam_contract::core::v1beta1::{ActionContent, BrainActivity, Device, End, ModelUse, Outcome};
use adam_contract::files::v1beta1::{Read, ReadEnd, Write, write::From};
use adam_contract::plugin::v1beta1::{
    AskAction, BrainReport, CancelAction, Input, LateAnswer, ModelUseReport, Refusal, SendAction,
    StartInfo, StatePart, StateRefusal, StateWrite, action_state, core_to_plugin, input,
    late_answer, plugin_to_core, state_refused, state_stored, state_write,
};
use adam_contract::pointer::v1alpha1::{Click, Position};
use adam_contract::text::v1beta1::{Cause, Purpose, Say};
use adam_contract::tools::v1alpha1::{Call, CallEnd, part::What};
use adam_sdk::session::{Event, Outbox, Session, SessionError};
use adam_sdk::start::Key;
use prost::Message;
use sha2::{Digest, Sha256};

use self::sound::Playing;
use crate::boxes::random_text;
use crate::fake::model::Model;
use crate::fake::{FakeError, Faults};

mod sound;

/// The left button, as an evdev code.
const LEFT: u32 = 272;

pub(super) const AGAIN: Duration = Duration::from_millis(50);

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "acts-first",
    "gives-up",
    "goes-elsewhere",
    "hides-the-cause",
    "ignores-stop",
    "new-keys",
    "prints-key",
    "records-key",
    "runs-cut-off-answers",
];

/// What the brain knows. The snapshot is this message.
#[derive(Clone, PartialEq, Message)]
struct Memory {
    #[prost(message, repeated, tag = "1")]
    tasks: Vec<Task>,
    /// The last input that stopped the work before it.
    #[prost(uint64, tag = "2")]
    stopped_by: u64,
    /// The last input that was taken in.
    #[prost(uint64, tag = "3")]
    last_input: u64,
}

#[derive(Clone, PartialEq, Message)]
struct Task {
    #[prost(uint64, tag = "1")]
    input: u64,
    #[prost(string, repeated, tag = "2")]
    lines: Vec<String>,
    /// One for each line that is over.
    #[prost(string, repeated, tag = "3")]
    results: Vec<String>,
    /// Why there is no answer, or 0. It then has no lines.
    #[prost(enumeration = "Cause", tag = "4")]
    cause: i32,
}

/// A record of the log.
#[derive(Clone, PartialEq, Message)]
struct Note {
    #[prost(oneof = "Noted", tags = "1, 2, 3, 4")]
    what: Option<Noted>,
}

#[derive(Clone, PartialEq, prost::Oneof)]
enum Noted {
    /// A text came.
    #[prost(message, tag = "1")]
    Heard(Task),
    /// The input of this number stops all before it.
    #[prost(uint64, tag = "2")]
    Stop(u64),
    /// What came of the line, or of the report, that was at work.
    #[prost(string, tag = "3")]
    Result(String),
    /// News of an action that was given up as `uncertain`.
    #[prost(uint64, tag = "4")]
    Learned(u64),
}

impl Memory {
    fn note(&mut self, note: &Note) {
        match note.what.clone() {
            Some(Noted::Heard(task)) => {
                self.last_input = task.input;
                self.tasks.push(task);
            }
            Some(Noted::Stop(input)) => {
                self.last_input = input;
                self.stopped_by = input;
                // What was not at work yet is over at once.
                let mut at_work = true;
                self.tasks
                    .retain(|_| std::mem::replace(&mut at_work, false));
            }
            Some(Noted::Result(result)) => {
                if let Some(task) = self.tasks.first_mut() {
                    task.results.push(result);
                    if task.input < self.stopped_by || task.results.len() > task.lines.len() {
                        self.tasks.remove(0);
                    }
                }
            }
            Some(Noted::Learned(input)) => self.last_input = input,
            None => {}
        }
    }
}

struct Pending {
    note: Note,
    inputs: Vec<u64>,
    keys: Vec<String>,
}

/// How far the action at work is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// Nothing was sent or asked in this run.
    Fresh,
    /// The core knows of it and will say more.
    Waiting,
    /// To be tried again after a while.
    Again,
}

struct Brain<'a> {
    out: Outbox,
    faults: &'a Faults,
    model_key: Option<Key>,
    model: Option<Model>,
    run_id: String,
    prefix: String,
    memory: Memory,
    next_record: u64,
    snapshot: u64,
    /// The last record that the core gave back.
    last_seen: u64,
    /// What waits to be written, the first of it perhaps on its way.
    pending: VecDeque<Pending>,
    writing: bool,
    snapshotting: bool,
    caught_up: bool,
    halted: bool,
    devices: BTreeMap<String, Device>,
    step: Step,
    /// The sound of the line at work.
    playing: Option<Playing>,
    seen: Option<Seen>,
    /// What was there before the click of the line at work.
    before: Option<Seen>,
    /// The click is done.
    clicked: bool,
    told: Option<bool>,
}

/// What a monitor shows.
#[derive(Clone, Copy)]
struct Seen {
    picture: u64,
    /// Blue, green and red of its first pixel.
    color: [u8; 3],
}

/// Runs the plugin until the core is lost.
pub async fn run(
    mut session: Session,
    info: &StartInfo,
    model_key: Option<Key>,
    faults: &Faults,
) -> Result<(), FakeError> {
    if let Some(key) = model_key.as_ref().filter(|_| faults.has("prints-key")) {
        eprintln!("started with {}", key.expose());
    }
    let mut brain = Brain {
        out: session.outbox(),
        faults,
        model: Model::from(info, model_key.as_ref().map(Key::expose)),
        model_key,
        run_id: session.welcome().run_id.clone(),
        prefix: String::new(),
        memory: Memory::default(),
        next_record: 0,
        snapshot: 0,
        last_seen: 0,
        pending: VecDeque::new(),
        writing: false,
        snapshotting: false,
        caught_up: false,
        halted: false,
        devices: BTreeMap::new(),
        step: Step::Fresh,
        playing: None,
        seen: None,
        before: None,
        clicked: false,
        told: None,
    };
    let mut part = Vec::new();
    loop {
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } | Event::Release { epoch, .. } => {
                    session.halt_done(epoch).await?;
                }
                Event::Message(message) => brain.message(message, &mut part).await?,
                // It is read where it was drawn, and goes back at once.
                Event::Lent(event, pixels) => brain.sees(event.sequence, &pixels),
                // No action and no piece comes to a brain.
                _ => {}
            },
            () = tokio::time::sleep(AGAIN), if brain.step == Step::Again => {
                brain.step = Step::Fresh;
            }
        }
        brain.go_on().await?;
    }
}

fn collect(buffer: &mut Vec<u8>, part: Option<StatePart>) -> Option<Vec<u8>> {
    let part = part?;
    buffer.extend_from_slice(&part.data);
    part.last.then(|| std::mem::take(buffer))
}

fn decode<M: Message + Default>(bytes: &[u8]) -> Result<M, FakeError> {
    M::decode(bytes).map_err(|error| FakeError::Broken(format!("the state is not mine: {error}")))
}

impl Brain<'_> {
    async fn message(
        &mut self,
        message: core_to_plugin::Message,
        part: &mut Vec<u8>,
    ) -> Result<(), FakeError> {
        use core_to_plugin::Message as M;
        match message {
            M::BrainStart(start) => {
                self.prefix = start.key_prefix;
                self.next_record = start.next_record;
                if self.faults.has("new-keys") {
                    self.prefix.push_str(&random_text(6));
                }
            }
            M::StateSnapshot(snapshot) => {
                if let Some(bytes) = collect(part, snapshot.part) {
                    self.memory = decode(&bytes)?;
                    self.snapshot = snapshot.last_record;
                    self.last_seen = snapshot.last_record;
                }
            }
            M::StateRecord(record) => {
                if record.number != self.last_seen + 1 {
                    let (number, last) = (record.number, self.last_seen);
                    let problem = format!("record {number} came after {last}");
                    return Err(FakeError::Broken(problem));
                }
                if let Some(bytes) = collect(part, record.part) {
                    self.memory.note(&decode(&bytes)?);
                    self.last_seen += 1;
                }
            }
            M::BodyState(state) => self.halted = state.halted,
            M::DeviceList(list) => {
                self.devices = list
                    .devices
                    .into_iter()
                    .map(|device| (device.name.clone(), device))
                    .collect();
            }
            M::Input(input) => self.take_in(input).await?,
            M::CaughtUp(_) => {
                if self.next_record != self.last_seen + 1 {
                    let (next, last) = (self.next_record, self.last_seen);
                    let problem = format!("record {next} is the next, and {last} came last");
                    return Err(FakeError::Broken(problem));
                }
                self.caught_up = true;
                // It may have died before it told these. The host knows them by their call.
                let begun = self.memory.tasks.iter().filter(|t| t.results.is_empty());
                for task in begun {
                    self.use_of(task).await?;
                }
            }
            M::ActionRefused(refused) if self.is_at_work(&refused.repeat_key) => {
                match refused.refusal() {
                    Refusal::Gone
                    | Refusal::OldEpoch
                    | Refusal::Halted
                    | Refusal::Away
                    | Refusal::TooManyOpen
                    | Refusal::DiskFull => self.step = Step::Again,
                    _ => self.result(format!("refused: {}", refused.reason)),
                }
            }
            M::ActionState(state) if self.is_at_work(&state.repeat_key) => match state.state {
                Some(action_state::State::Ended(end)) => self.ended(&end),
                Some(action_state::State::NotStarted(_)) if self.is_stopped() => {
                    self.result("not run".to_owned());
                }
                Some(action_state::State::NotStarted(_)) => self.step = Step::Fresh,
                Some(action_state::State::Running(_)) if self.is_stopped() => {
                    self.cancel(state.repeat_key).await?;
                }
                _ => {}
            },
            M::OutputReached(reached) => {
                if let Some(playing) = &mut self.playing {
                    playing.reaches(&reached.repeat_key, reached.position);
                }
                self.play_on().await?;
            }
            M::ActionEnd(ended) if self.is_at_work(&ended.repeat_key) => {
                self.ended(&ended.end.unwrap_or_default());
            }
            M::StateStored(stored) => match stored.what {
                Some(state_stored::What::Record(number)) => {
                    if !self.writing || number != self.next_record {
                        let problem = format!("record {number} is stored and was not written");
                        return Err(FakeError::Broken(problem));
                    }
                    self.stored().await?;
                }
                Some(state_stored::What::SnapshotUpTo(last)) => {
                    self.snapshotting = false;
                    self.snapshot = last;
                }
                None => {}
            },
            M::StateRefused(refused) => {
                if refused.refusal() != StateRefusal::DiskFull {
                    return Err(FakeError::Broken(format!(
                        "the core refused a write: {}",
                        refused.reason
                    )));
                }
                tokio::time::sleep(AGAIN).await;
                match refused.what {
                    Some(state_refused::What::Record(_)) => self.writing = false,
                    _ => self.snapshotting = false,
                }
            }
            _ => {}
        }
        Ok(())
    }

    async fn take_in(&mut self, input: Input) -> Result<(), FakeError> {
        let number = input.number;
        let known = self.pending.iter().any(|p| p.inputs.contains(&number));
        if known || number <= self.memory.last_input {
            return Ok(());
        }
        let pending = self.pending.iter().flat_map(|p| &p.inputs).max();
        let last = self.memory.last_input.max(pending.copied().unwrap_or(0));
        if number != last + 1 {
            let problem = format!("input {number} came after {last}");
            return Err(FakeError::Broken(problem));
        }
        let (note, keys) = match input.what {
            Some(input::What::Said(said)) => {
                let text = said.heard.map(|heard| heard.text).unwrap_or_default();
                let (lines, cause) = match &self.model {
                    Some(model) => match model.scripts(&text, self.faults).await? {
                        Ok(scripts) => {
                            let lines = scripts.iter().map(|script| format!("run {script}"));
                            (lines.collect(), Cause::Unspecified)
                        }
                        Err(cause) => (Vec::new(), cause),
                    },
                    None => (
                        text.lines().map(str::to_owned).collect(),
                        Cause::Unspecified,
                    ),
                };
                let task = Task {
                    input: number,
                    lines,
                    results: Vec::new(),
                    cause: cause.into(),
                };
                (Noted::Heard(task), Vec::new())
            }
            Some(input::What::Cancel(_) | input::What::Halted(_)) => {
                if self.faults.has("ignores-stop") {
                    (Noted::Learned(number), Vec::new())
                } else {
                    (Noted::Stop(number), Vec::new())
                }
            }
            Some(input::What::LateAnswer(late)) => {
                self.learned(late).await?;
                (Noted::Learned(number), Vec::new())
            }
            None => (Noted::Learned(number), Vec::new()),
        };
        self.pending.push_back(Pending {
            note: Note { what: Some(note) },
            inputs: vec![number],
            keys,
        });
        Ok(())
    }

    /// Work from before a stop that turns out to run is stopped too.
    async fn learned(&mut self, late: LateAnswer) -> Result<(), FakeError> {
        let from = late
            .repeat_key
            .rsplit_once('i')
            .and_then(|(_, rest)| rest.split('-').next()?.parse::<u64>().ok());
        let stopped = self.memory.stopped_by.max(self.stop_on_its_way());
        if matches!(late.answer, Some(late_answer::Answer::Running(_)))
            && from.is_some_and(|input| input < stopped)
        {
            self.cancel(late.repeat_key).await?;
        }
        Ok(())
    }

    async fn cancel(&self, repeat_key: String) -> Result<(), SessionError> {
        self.out
            .send(plugin_to_core::Message::CancelAction(CancelAction {
                repeat_key,
            }))
            .await
    }

    fn stop_on_its_way(&self) -> u64 {
        self.pending
            .iter()
            .filter_map(|pending| match pending.note.what {
                Some(Noted::Stop(input)) => Some(input),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    fn sees(&mut self, picture: u64, pixels: &[u8]) {
        let color = pixels.first_chunk().copied().unwrap_or_default();
        self.seen = Some(Seen { picture, color });
        self.looks();
    }

    /// Ends the line once a click is done and has changed what is shown.
    fn looks(&mut self) {
        let (Some(before), Some(now), true) = (self.before, self.seen, self.clicked) else {
            return;
        };
        if now.picture > before.picture && now.color != before.color {
            self.clicked = false;
            let (before, now) = (before.color, now.color);
            self.result(format!("it was {before:?} and is {now:?}"));
        }
    }

    fn is_stopped(&self) -> bool {
        self.memory
            .tasks
            .first()
            .is_some_and(|task| task.input < self.memory.stopped_by)
    }

    fn key(&self) -> Option<String> {
        let task = self.memory.tasks.first()?;
        Some(format!(
            "{}i{}-{}",
            self.prefix,
            task.input,
            task.results.len()
        ))
    }

    fn is_at_work(&self, key: &str) -> bool {
        self.key().as_deref() == Some(key)
    }

    fn ended(&mut self, end: &End) {
        let task = self.memory.tasks.first();
        let line = task.and_then(|task| task.lines.get(task.results.len()));
        let word = line
            .and_then(|line| line.split(' ').next())
            .unwrap_or("say");
        if word == "click" && end.outcome() == Outcome::Done && self.before.is_some() {
            self.clicked = true;
            return self.looks();
        }
        let text = describe(word, end);
        self.result(text);
    }

    fn result(&mut self, mut result: String) {
        if let Some(key) = &self.model_key
            && self.faults.has("records-key")
        {
            result.push_str(key.expose());
        }
        let keys: Vec<String> = self.key().into_iter().collect();
        if self.pending.iter().any(|pending| pending.keys == keys) {
            return;
        }
        self.pending.push_back(Pending {
            note: Note {
                what: Some(Noted::Result(result)),
            },
            inputs: Vec::new(),
            keys,
        });
    }

    async fn stored(&mut self) -> Result<(), SessionError> {
        self.writing = false;
        self.next_record += 1;
        let Some(done) = self.pending.pop_front() else {
            return Ok(());
        };
        if !self.faults.has("acts-first") {
            self.noted(&done.note);
        }
        // Only now: the record holds the answer of the model.
        match &done.note.what {
            Some(Noted::Heard(task)) => self.use_of(task).await,
            _ => Ok(()),
        }
    }

    fn noted(&mut self, note: &Note) {
        self.memory.note(note);
        self.step = Step::Fresh;
        self.playing = None;
        self.before = None;
        self.clicked = false;
    }

    async fn go_on(&mut self) -> Result<(), FakeError> {
        if !self.caught_up || self.writing || self.snapshotting {
            return Ok(());
        }
        if let Some(next) = self.pending.front() {
            let write = StateWrite {
                what: Some(state_write::What::Record(self.next_record)),
                part: Some(StatePart {
                    data: next.note.encode_to_vec().into(),
                    last: true,
                }),
                held_inputs: next.inputs.clone(),
                settled_keys: next.keys.clone(),
            };
            let note = next.note.clone();
            self.writing = true;
            self.report(true).await?;
            if self.faults.has("acts-first") {
                self.noted(&note);
                self.act().await?;
            }
            self.out
                .send(plugin_to_core::Message::StateWrite(write))
                .await?;
            return Ok(());
        }
        if self.memory.tasks.is_empty() {
            let last = self.next_record.saturating_sub(1);
            if last > self.snapshot {
                self.snapshotting = true;
                self.out
                    .send(plugin_to_core::Message::StateWrite(StateWrite {
                        what: Some(state_write::What::SnapshotUpTo(last)),
                        part: Some(StatePart {
                            data: self.memory.encode_to_vec().into(),
                            last: true,
                        }),
                        ..StateWrite::default()
                    }))
                    .await?;
            }
            return Ok(self.report(false).await?);
        }
        self.report(true).await?;
        self.act().await
    }

    async fn report(&mut self, working: bool) -> Result<(), SessionError> {
        if self.told == Some(working) {
            return Ok(());
        }
        self.told = Some(working);
        let activity = if working {
            BrainActivity::Working
        } else {
            BrainActivity::Idle
        };
        self.out
            .send(plugin_to_core::Message::BrainReport(BrainReport {
                activity: activity.into(),
                ..BrainReport::default()
            }))
            .await
    }

    /// One made-up model call for each text.
    async fn use_of(&self, task: &Task) -> Result<(), SessionError> {
        let bytes: usize = task.lines.iter().map(String::len).sum();
        let model_use = ModelUse {
            model: "fake".to_owned(),
            input_tokens: u64::try_from(bytes / 4 + 1).unwrap_or(u64::MAX),
            output_tokens: 1,
            call: format!("{}i{}", self.prefix, task.input),
            ..ModelUse::default()
        };
        self.out
            .send(plugin_to_core::Message::ModelUseReport(ModelUseReport {
                r#use: Some(model_use),
            }))
            .await
    }

    async fn act(&mut self) -> Result<(), FakeError> {
        let (Some(key), Some(task)) = (self.key(), self.memory.tasks.first()) else {
            return Ok(());
        };
        if self.step != Step::Fresh {
            return Ok(());
        }
        self.step = Step::Waiting;
        if self.is_stopped() {
            // It may have been sent before a loss, so the core is asked.
            let ask = AskAction {
                repeat_key: key,
                output_from: 0,
            };
            return Ok(self
                .out
                .send(plugin_to_core::Message::AskAction(ask))
                .await?);
        }
        if self.halted {
            self.step = Step::Again;
            return Ok(());
        }
        let (kind, action, mut arguments) = match task.lines.get(task.results.len()) {
            Some(line) => match step(line) {
                Ok(step) => step,
                Err(note) => {
                    self.result(note);
                    return self.write_first().await;
                }
            },
            None => ("text", "say", report_of(task).encode_to_vec()),
        };
        let samples = task.lines.get(task.results.len()).and_then(|line| {
            let samples = line.strip_prefix("play ")?;
            samples.parse::<u64>().ok()
        });
        let wanted = format!("adam.garam.sh/{kind}/");
        let device = self.devices.values().find(|device| {
            device
                .kind
                .as_ref()
                .is_some_and(|k| k.name.starts_with(&wanted))
        });
        let Some(device) = device else {
            // It may only be on its way.
            self.step = Step::Again;
            return Ok(());
        };
        if kind == "pointer" {
            self.before = self.seen;
            if self.before.is_none() {
                self.step = Step::Again;
                return Ok(());
            }
        }
        if let Some(samples) = samples {
            self.playing = Playing::on(device, key.clone(), samples);
            if let Some(playing) = &self.playing {
                arguments = playing.arguments();
            }
        }
        let content = ActionContent {
            device: device.name.clone(),
            r#type: action.to_owned(),
            arguments: arguments.into(),
            observation: self.before.map_or(0, |seen| seen.picture),
        };
        let send = SendAction {
            content: content.encode_to_vec().into(),
            run_id: self.run_id.clone(),
            device_number: device.number,
            epoch: device.epoch,
            valid_for_ms: 60_000,
            repeat_key: key,
        };
        self.out
            .send(plugin_to_core::Message::SendAction(send))
            .await?;
        Ok(self.play_on().await?)
    }

    /// Sends what the speaker has room for.
    async fn play_on(&mut self) -> Result<(), SessionError> {
        while let Some(piece) = self.playing.as_mut().and_then(Playing::next) {
            self.out
                .send(plugin_to_core::Message::SendPiece(piece))
                .await?;
        }
        Ok(())
    }

    /// Writes what `act` found out by itself.
    async fn write_first(&mut self) -> Result<(), FakeError> {
        Box::pin(self.go_on()).await
    }
}

/// The text at the end of a task: what came of each line, or why the model's API gave no answer.
fn report_of(task: &Task) -> Say {
    if task.cause() != Cause::Unspecified {
        return Say {
            text: "the model's API did not take the request".to_owned(),
            purpose: Purpose::Report.into(),
            answers: vec![task.input],
            cause: task.cause,
        };
    }
    Say {
        text: format!("done\n{}", task.results.join("\n"))
            .trim_end()
            .to_owned(),
        purpose: Purpose::Answer.into(),
        answers: vec![task.input],
        ..Say::default()
    }
}

fn position(words: &str) -> Option<Position> {
    let (x, y) = words.split_once(' ')?;
    Some(Position {
        x: x.parse().ok()?,
        y: y.parse().ok()?,
    })
}

/// Kind, action type and arguments of a line, or what is noted of it.
fn step(line: &str) -> Result<(&'static str, &'static str, Vec<u8>), String> {
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    Ok(match word {
        "run" if !rest.is_empty() => {
            let start = Start {
                script: rest.to_owned(),
                ..Start::default()
            };
            ("command", "start", start.encode_to_vec())
        }
        "read" if !rest.is_empty() => {
            let read = Read {
                path: rest.to_owned(),
                ..Read::default()
            };
            ("files", "read", read.encode_to_vec())
        }
        "write" if rest.contains(' ') => {
            let (path, text) = rest.split_once(' ').unwrap_or_default();
            let write = Write {
                path: path.to_owned(),
                to: Sha256::digest(text).to_vec().into(),
                content: text.to_owned().into(),
                from: Some(From::Absent(true)),
            };
            ("files", "write", write.encode_to_vec())
        }
        "call" if !rest.is_empty() => {
            let (tool, arguments) = rest.split_once(' ').unwrap_or((rest, "{}"));
            let call = Call {
                tool: tool.to_owned(),
                arguments: arguments.to_owned(),
            };
            ("tools", "call", call.encode_to_vec())
        }
        "click" if position(rest).is_some() => {
            let click = Click {
                at: position(rest),
                button: LEFT,
                ..Click::default()
            };
            ("pointer", "click", click.encode_to_vec())
        }
        // The speaker says in which format.
        "play" if rest.parse::<u64>().is_ok() => ("speaker", "play", Vec::new()),
        "say" if !rest.is_empty() => {
            let say = Say {
                text: rest.to_owned(),
                ..Say::default()
            };
            ("text", "say", say.encode_to_vec())
        }
        _ => return Err(format!("heard: {line}")),
    })
}

/// The end of a line that began with this word, in one line.
fn describe(word: &str, end: &End) -> String {
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).trim_end().to_owned();
    match end.outcome() {
        Outcome::Done => match word {
            "run" => {
                let end = StartEnd::decode(end.detail.clone()).unwrap_or_default();
                let how = match end.how {
                    Some(How::ExitStatus(status)) => format!("exit {status}"),
                    Some(How::Signal(signal)) => format!("signal {signal}"),
                    None => "ended".to_owned(),
                };
                format!("{how}: {}", text(&end.head)).trim_end().to_owned()
            }
            "read" => {
                let end = ReadEnd::decode(end.detail.clone()).unwrap_or_default();
                format!("content: {}", text(&end.content))
            }
            "call" => {
                let end = CallEnd::decode(end.detail.clone()).unwrap_or_default();
                match end.parts.first().and_then(|part| part.what.clone()) {
                    Some(What::Text(answer)) => format!("answer: {answer}"),
                    _ => "answer".to_owned(),
                }
            }
            "play" => format!("played to {}", end.position.unwrap_or(0)),
            _ => "done".to_owned(),
        },
        Outcome::Cancelled if word == "play" => format!(
            "cut off at {}: {}",
            end.position.unwrap_or(0),
            end.reason().as_str_name()
        ),
        Outcome::Uncertain => format!("uncertain: {}", end.message),
        Outcome::Cancelled => "cancelled".to_owned(),
        outcome => format!("{}: {}", outcome.as_str_name(), end.message),
    }
}
