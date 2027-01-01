//! A brain, a connection and a host that live on when the core dies, and a script that each of them
//! takes up again from what it knows.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use adam_contract::body::v1alpha1::{Forgotten, InputTaken, SpecChanged, event};
use adam_contract::core::v1alpha1::{End, EndReason, Identity, Outcome};
use adam_contract::plugin::v1alpha1::{HostCancel, HostSaid, Running, input::What};
use adam_contract::text::v1alpha1::Heard;
use adam_core::journal::actions::{Accepted, GivenUp, Known, Request, Stop};
use adam_core::journal::brains::{StateWrite, Stored, Taken};
use adam_core::journal::forget::Asked;
use adam_core::journal::halt::Resumed;
use adam_core::journal::{Effects, Journal, JournalError, Options};
use adam_core::key::RepeatKey;
use adam_core::stop::{Side, Stops, Write};
use bytes::Bytes;

const BRAIN: &str = "llm";
const UNIT: &str = "desk";
/// The brain whose conversation is forgotten.
const CHAT: &str = "chat";
/// What is in all that was said and done there, and nowhere else.
const SECRET: &str = "the-secret-of-the-chat";

/// What a killed core would leave of its journal. A panic alone closes the journal on the way out,
/// which tidies the files.
const FILES: [&str; 4] = ["journal.db", "journal.db-wal", "events.db", "events.db-wal"];

/// One file of the journal and what it held.
type Left = (&'static str, Option<Vec<u8>>);

/// Dies, as a panic, the first time the core is at one side of one write.
#[derive(Clone)]
pub struct DieOnce {
    at: Option<(Write, Side)>,
    folder: PathBuf,
    passes: Arc<AtomicU32>,
    left: Arc<Mutex<Vec<Left>>>,
}

impl DieOnce {
    pub fn new(folder: &Path, at: Option<(Write, Side)>) -> Self {
        Self {
            at,
            folder: folder.to_owned(),
            passes: Arc::default(),
            left: Arc::default(),
        }
    }

    /// Whether the place was reached.
    pub fn died(&self) -> bool {
        self.passes.load(Ordering::SeqCst) > 0
    }

    /// Puts the files back as they were at the death. Called once the dead core is dropped.
    pub fn restore(&self) {
        for (name, content) in self.left.lock().unwrap().drain(..) {
            let path = self.folder.join(name);
            match content {
                Some(content) => std::fs::write(path, content).unwrap(),
                None => {
                    let _ = std::fs::remove_file(path);
                }
            }
        }
    }
}

impl Stops for DieOnce {
    fn at(&self, write: Write, side: Side) {
        if self.at == Some((write, side)) && self.passes.fetch_add(1, Ordering::SeqCst) == 0 {
            *self.left.lock().unwrap() = FILES
                .map(|name| (name, std::fs::read(self.folder.join(name)).ok()))
                .into();
            panic!("the core dies here: {write:?} {side:?}");
        }
    }
}

fn identity() -> Identity {
    Identity {
        own: "computer".to_owned(),
        mark: Bytes::from_static(&[1; 16]),
    }
}

fn end(outcome: Outcome) -> End {
    End {
        outcome: outcome.into(),
        ..End::default()
    }
}

/// How the thing behind the connection treats a command.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// It ends by itself.
    Quick,
    /// It runs until it is stopped.
    Long,
    /// It ends, and the connection says nothing until it is asked.
    Silent,
}

/// The connection and what its disk holds. It survives the core.
#[derive(Default)]
pub struct Connection {
    /// The end of each sending that started, `None` while it runs.
    memory: BTreeMap<(RepeatKey, u32), Option<End>>,
    /// Sendings it promised never to start.
    refused: BTreeSet<(RepeatKey, u32)>,
    /// Every start of a command: what must not happen twice.
    pub lines: Vec<String>,
}

pub struct World {
    folder: PathBuf,
    stops: DieOnce,
    core: Option<Journal>,
    pub connection: Connection,
    /// Keys whose end reached the brain as `uncertain`.
    uncertain: BTreeSet<String>,
    /// The outcome of each end as the brain got it.
    outcomes: BTreeMap<String, Outcome>,
    halt: Option<u64>,
}

type Done = Result<(), JournalError>;

impl World {
    pub fn new(folder: &Path, stops: DieOnce) -> Self {
        Self {
            folder: folder.to_owned(),
            stops,
            core: None,
            connection: Connection::default(),
            uncertain: BTreeSet::new(),
            outcomes: BTreeMap::new(),
            halt: None,
        }
    }

    fn core(&mut self) -> &mut Journal {
        self.core.as_mut().expect("the core runs")
    }

    /// Starts a core, and lets the connection register with it.
    pub fn start(&mut self) -> Done {
        self.core = None;
        self.stops.restore();
        let options = Options {
            reserve_bytes: 4096,
            stop_reserve_bytes: 4096,
            stops: Some(Box::new(self.stops.clone())),
            ..Options::default()
        };
        self.core = Some(Journal::open(&self.folder, options)?);
        // The host's part: the same spec again after a death changes nothing.
        self.core().configure(b"spec", 0)?;
        let in_force = self.core().spec()?.map(|spec| spec.revision);
        assert_eq!(in_force, Some(1), "the spec is not kept once");
        let spec = event::Data::Spec(SpecChanged { revision: 1 });
        self.core().happened("core", spec)?;
        // As the core does before anything starts.
        self.wipe()?;
        self.register()
    }

    fn wipe(&mut self) -> Done {
        let left = self.core().unwiped()?;
        if left.is_empty() {
            return Ok(());
        }
        self.core().wipe(&left)?;
        for forgotten in &left {
            let brain = forgotten.brain.clone();
            let forgotten = event::Data::Forgotten(Forgotten { brain });
            self.core().happened("core", forgotten)?;
        }
        self.core().wiped(&left)?;
        assert!(!self.finds_the_secret(), "it is called wiped and is not");
        Ok(())
    }

    /// Whether any file of the core holds something of the chat.
    fn finds_the_secret(&self) -> bool {
        std::fs::read_dir(&self.folder).unwrap().any(|file| {
            let content = std::fs::read(file.unwrap().path()).unwrap();
            let secret = SECRET.as_bytes();
            content.windows(secret.len()).any(|part| part == secret)
        })
    }

    fn register(&mut self) -> Done {
        let registration = self.core().registered(UNIT, &identity(), 1)?;
        self.apply(registration.effects)?;
        for asked in registration.ask {
            let sending = (asked.key.clone(), asked.sending);
            match self.connection.memory.get(&sending).cloned() {
                Some(Some(end)) => self.report_end(&asked.key, asked.sending, &end)?,
                Some(None) => self.report_running(&asked.key, asked.sending)?,
                None => {
                    self.connection.refused.insert(sending);
                    let effects = self
                        .core()
                        .not_started(UNIT, &asked.key, asked.sending, 2)?;
                    self.apply(effects)?;
                }
            }
        }
        self.forget(registration.forget)?;
        self.erase()
    }

    /// The connection ends and deletes what it kept of the chat.
    fn erase(&mut self) -> Done {
        for key_prefix in self.core().to_erase(UNIT)? {
            self.connection
                .memory
                .retain(|(key, _), _| !key.as_str().starts_with(&key_prefix));
            assert!(self.core().erased(UNIT, &key_prefix)?);
        }
        Ok(())
    }

    /// The host says something, and the core tells of it.
    fn say_in_the_chat(&mut self, key: &str, text: &str) -> Done {
        self.core().brain_start(CHAT)?;
        let said = HostSaid {
            heard: Some(Heard {
                text: text.to_owned(),
                ..Heard::default()
            }),
            ..HostSaid::default()
        };
        if let Taken::New(taken) = self
            .core()
            .host_said(CHAT, key, text.as_bytes(), &said, 10)?
        {
            let taken = InputTaken {
                brain: CHAT.to_owned(),
                input: Some(taken.input),
            };
            self.core().happened("core", event::Data::Input(taken))?;
        }
        Ok(())
    }

    /// A conversation with an input that waits, a record, a snapshot and a command that runs. The host
    /// then has it forgotten, and says something new.
    fn forget_the_chat(&mut self) -> Done {
        if self.core().forget_asked("forget-1", CHAT)? == Asked::New {
            self.say_in_the_chat("chat-1", SECRET)?;
            let state = |place: &str| Bytes::from(format!("{place} {SECRET}").repeat(1000));
            let start = self.core().brain_start(CHAT)?;
            for number in start.next_record..=2 {
                let record = StateWrite::Record {
                    number,
                    content: state("record"),
                    held_inputs: Vec::new(),
                    settled_keys: Vec::new(),
                };
                assert_eq!(self.core().write_state(CHAT, &record)?, Stored::Yes);
            }
            let snapshot = StateWrite::Snapshot {
                up_to: 2,
                content: state("snapshot"),
            };
            assert_eq!(self.core().write_state(CHAT, &snapshot)?, Stored::Yes);
            let key = RepeatKey::parse(&format!("{}runs", start.key_prefix)).expect("a key");
            self.send_as(CHAT, &key, Kind::Long, true)?;
            self.send_as(CHAT, &key, Kind::Long, true)?;
            self.core().forget(CHAT, "forget-1", CHAT)?;
            // Nobody has said that it ended, so a halt has to go on naming it.
            assert!(self.core().may_run(&key)?);
            assert_eq!(self.core().unanswered()?, [(UNIT.to_owned(), key)]);
        }
        self.wipe()?;
        self.erase()?;
        self.say_in_the_chat("chat-2", "hello again")
    }

    fn forget(&mut self, keys: Vec<RepeatKey>) -> Done {
        if keys.is_empty() {
            return Ok(());
        }
        self.connection
            .memory
            .retain(|(key, _), _| !keys.contains(key));
        self.core().forgotten(UNIT, &keys)
    }

    /// What the brain keeps of ends, and the connection of stops.
    fn apply(&mut self, effects: Effects) -> Done {
        for ending in effects.ends {
            self.see(ending.key.as_str(), &ending.end);
        }
        for stop in effects.stops {
            self.stop(&stop)?;
        }
        Ok(())
    }

    fn see(&mut self, key: &str, end: &End) {
        if end.outcome() == Outcome::Uncertain {
            self.uncertain.insert(key.to_owned());
        }
        self.outcomes.insert(key.to_owned(), end.outcome());
    }

    fn stop(&mut self, stop: &Stop) -> Done {
        let sending = (stop.key.clone(), stop.sending);
        let Some(known) = self.connection.memory.get_mut(&sending) else {
            return Ok(());
        };
        let reason = if stop.halt {
            EndReason::Halt
        } else {
            EndReason::Cancel
        };
        let end = known
            .get_or_insert_with(|| End {
                reason: reason.into(),
                ..end(Outcome::Cancelled)
            })
            .clone();
        self.report_end(&stop.key, stop.sending, &end)
    }

    fn report_running(&mut self, key: &RepeatKey, sending: u32) -> Done {
        let effects = self
            .core()
            .running(UNIT, key, sending, &Running::default(), 3)?;
        self.apply(effects)
    }

    fn report_end(&mut self, key: &RepeatKey, sending: u32, end: &End) -> Done {
        let effects = self.core().ended(UNIT, key, sending, end, 4)?;
        self.apply(effects)
    }

    /// The connection gets an `Act`, and does what the kind of the command says.
    fn act(&mut self, key: &RepeatKey, sending: u32, kind: Kind) -> Done {
        let id = (key.clone(), sending);
        if self.connection.refused.contains(&id) {
            return Ok(());
        }
        let done = (kind != Kind::Long).then(|| end(Outcome::Done));
        self.connection.memory.insert(id, done);
        self.connection.lines.push(key.to_string());
        match kind {
            Kind::Silent => Ok(()),
            Kind::Long => self.report_running(key, sending),
            Kind::Quick => {
                self.report_running(key, sending)?;
                self.report_end(key, sending, &end(Outcome::Done))
            }
        }
    }

    /// The brain sends a command, unless the core says that it was sent. With `start` false the
    /// unit lets go of the sending before it starts it, as after a release.
    fn send(&mut self, key: &RepeatKey, kind: Kind, start: bool) -> Done {
        self.send_as(BRAIN, key, kind, start)
    }

    fn send_as(&mut self, brain: &str, key: &RepeatKey, kind: Kind, start: bool) -> Done {
        if self.core().state_of(brain, key)? != Known::NotStarted {
            return Ok(());
        }
        let identity = identity();
        let request = Request {
            brain,
            key,
            unit: UNIT,
            identity: &identity,
            device: "desk.command",
            action_type: "start",
            content: key.as_str().as_bytes(),
            end_can_be_looked_up: true,
            intent: true,
        };
        match self.core().intend(&[request])?.remove(0) {
            Accepted::Send(intent) if start => self.act(key, intent.sending(), kind),
            Accepted::Send(intent) => {
                self.connection
                    .refused
                    .insert((key.clone(), intent.sending()));
                let effects = self.core().not_started(UNIT, key, intent.sending(), 5)?;
                self.apply(effects)
            }
            Accepted::Known(_) => Ok(()),
            other => panic!("`{key}` was not taken: {other:?}"),
        }
    }

    fn ended(&mut self, key: &RepeatKey) -> Result<bool, JournalError> {
        match self.core().state_of(BRAIN, key)? {
            Known::Ended(end) => {
                self.see(key.as_str(), &end);
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    /// Writes the record of a step: it holds every input there is, and settles the keys.
    fn write_step(&mut self, step: u8, settled: &[&RepeatKey]) -> Done {
        let kept = self.core().kept(BRAIN)?.expect("the brain started");
        for input in &kept.inputs {
            if let Some(What::LateAnswer(late)) = &input.what {
                assert!(self.uncertain.contains(&late.repeat_key));
            }
        }
        let record = StateWrite::Record {
            number: kept.start.next_record,
            content: Bytes::copy_from_slice(&[step]),
            held_inputs: kept.inputs.iter().map(|input| input.number).collect(),
            settled_keys: settled.iter().map(|&key| key.clone()).collect(),
        };
        assert_eq!(self.core().write_state(BRAIN, &record)?, Stored::Yes);
        let due = self.core().due(UNIT)?;
        self.forget(due.forget)
    }

    /// The last step the brain's state holds.
    fn step(&mut self) -> Result<u8, JournalError> {
        let Some(kept) = self.core().kept(BRAIN)? else {
            return Ok(0);
        };
        let last = kept
            .records
            .last()
            .map(|(_, content)| content[0])
            .or_else(|| kept.snapshot.map(|(_, content)| content[0]));
        Ok(last.unwrap_or(0))
    }

    /// Everything from where the brain's state says it is.
    pub fn run(&mut self) -> Done {
        let start = self.core().brain_start(BRAIN)?;
        let key =
            |name: &str| RepeatKey::parse(&format!("{}{name}", start.key_prefix)).expect("a key");
        let [quick, long, halted, silent, released] =
            ["quick", "long", "halted", "silent", "released"].map(key);

        if self.step()? < 1 {
            self.core()
                .host_said(BRAIN, "say-1", b"", &HostSaid::default(), 6)?;
            self.send(&quick, Kind::Quick, true)?;
            if !self.ended(&quick)? {
                // It was "not started": sent again under the same key.
                self.send(&quick, Kind::Quick, true)?;
            }
            assert!(self.ended(&quick)?);
            self.write_step(1, &[&quick])?;
        }
        if self.step()? < 2 {
            self.send(&long, Kind::Long, true)?;
            self.send(&long, Kind::Long, true)?;
            let effects = self.core().cancel(BRAIN, &long)?;
            self.apply(effects)?;
            assert!(self.ended(&long)?);
            self.write_step(2, &[&long])?;
        }
        if self.step()? < 3 {
            // A halt that was not answered is sent again, and one that was is not.
            if self.halt.is_none() {
                if !self.ended(&halted)? {
                    self.send(&halted, Kind::Long, true)?;
                    self.send(&halted, Kind::Long, true)?;
                }
                let (number, effects) = self.core().halt("host", "stop", 7)?;
                self.halt = Some(number);
                self.apply(effects)?;
            }
            let number = self.halt.expect("halted");
            assert!(matches!(self.core().resume(number)?, Resumed::Done(_)));
            assert!(self.ended(&halted)?);
            self.write_step(3, &[&halted])?;
        }
        if self.step()? < 4 {
            let kept = self.core().kept(BRAIN)?.expect("the brain started");
            let snapshot = StateWrite::Snapshot {
                up_to: kept.start.next_record - 1,
                content: Bytes::from_static(&[3]),
            };
            assert_eq!(self.core().write_state(BRAIN, &snapshot)?, Stored::Yes);
            self.send(&silent, Kind::Silent, true)?;
            if !self.ended(&silent)? {
                self.send(&silent, Kind::Silent, true)?;
                let open = self.core().open_of(UNIT)?;
                let effects = self.core().give_up(UNIT, &open, GivenUp::NoAnswer, 8)?;
                self.apply(effects)?;
            }
            assert!(self.ended(&silent)?);
            self.write_step(4, &[&silent])?;
        }
        if self.step()? < 5 {
            // The unit comes back, and an `uncertain` command is asked about once more.
            self.register()?;
            self.core()
                .host_cancel(BRAIN, "cancel-1", b"", &HostCancel::default(), 9)?;
            self.write_step(5, &[])?;
        }
        if self.step()? < 6 {
            if !self.ended(&released)? {
                if self
                    .connection
                    .refused
                    .iter()
                    .all(|(key, _)| *key != released)
                {
                    self.send(&released, Kind::Quick, false)?;
                }
                self.send(&released, Kind::Quick, true)?;
            }
            assert!(self.ended(&released)?);
            self.write_step(6, &[&released])?;
        }
        self.forget_the_chat()
    }

    /// Nothing is left over, and every command ran once.
    pub fn check(&mut self) -> Done {
        let kept = self.core().kept(BRAIN)?.expect("the brain started");
        assert_eq!(kept.inputs, Vec::new(), "an input was not taken in");
        assert_eq!(kept.ends, Vec::new(), "an end was not settled");
        assert_eq!(self.core().open_of(UNIT)?, Vec::new());
        assert_eq!(self.core().due(UNIT)?, Default::default());
        assert!(!self.core().halt_state()?.halted);
        self.check_the_chat()?;
        let prefix = kept.start.key_prefix;
        self.connection
            .lines
            .retain(|line| line.starts_with(&prefix));
        let mut lines: Vec<_> = self
            .connection
            .lines
            .iter()
            .map(|line| line.trim_start_matches(&prefix).to_owned())
            .collect();
        lines.sort();
        assert_eq!(lines, ["halted", "long", "quick", "released", "silent"]);
        for name in ["long", "halted"] {
            let key = format!("{prefix}{name}");
            assert_eq!(
                self.outcomes[&key],
                Outcome::Cancelled,
                "{name} was stopped"
            );
        }
        let silent = format!("{prefix}silent");
        assert!(
            self.uncertain.iter().all(|key| *key == silent),
            "only what nobody answered for may be uncertain: {:?}",
            self.uncertain
        );
        assert!(self.connection.memory.is_empty(), "a key was not forgotten");
        Ok(())
    }

    /// The new conversation has what was said in it, and nothing else of the chat is anywhere.
    fn check_the_chat(&mut self) -> Done {
        let kept = self.core().kept(CHAT)?.expect("the brain started");
        assert_eq!(kept.start.next_record, 1);
        assert_eq!((kept.snapshot, kept.records.len()), (None, 0));
        let numbers: Vec<u64> = kept.inputs.iter().map(|input| input.number).collect();
        assert_eq!(numbers, [2], "the inputs are not those of the new one");
        assert!(!self.finds_the_secret());
        assert_eq!(self.core().unanswered()?, Vec::new());
        assert_eq!(self.core().to_erase(UNIT)?, Vec::<String>::new());
        // The same call again, and one of before, find what they came to.
        let asked = self.core().forget_asked("forget-1", CHAT)?;
        assert!(matches!(asked, Asked::Before(forgotten) if forgotten.wiped));
        let again =
            self.core()
                .host_said(CHAT, "chat-1", SECRET.as_bytes(), &HostSaid::default(), 11)?;
        assert_eq!(again, Taken::Before(1));
        Ok(())
    }
}
