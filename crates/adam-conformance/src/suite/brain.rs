//! The suite of a brain. The suite plays the core and keeps the brain's state over its restarts.
//!
//! The brain under test does each line of a text it hears as a step: `run <script>` is a `start` on the
//! device of the kind `command`. What the brain says as `text` is taken, and only what a report says
//! beside its words is looked at.
//!
//! A brain that asks a model gets a [fake one](super::model) that does so, at the URL that stands for
//! `{model}` in one of its settings. Its box has one way to a network, the endpoint `gateway`, which
//! leads there and nowhere else. What it connects to past that endpoint is not seen: the fake launcher
//! closes no box.
//!
//! It is given one model in its settings and a made-up key on descriptor 6, which it must neither write,
//! say nor print.

use std::collections::BTreeSet;

use adam_contract::command::v1alpha1::Start;
use adam_contract::core::v1alpha1::{
    ActionContent, BrainActivity, Device, End, EndReason, KindVersion, Outcome as Ended, Trust,
};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    ActionAccepted, ActionEnd, ActionRefused, ActionState, BodyHalted, BodyState, BrainStart,
    CaughtUp, DeviceList, Halt, HostCancel, HostSaid, Input, LateAnswer, NotStarted, Refusal, Role,
    Running, SendAction, StatePart, StateRecord, StateRefusal, StateRefused, StateSnapshot,
    StateStored, StateWrite, action_state::State, core_to_plugin::Message as FromCore,
    halt_to_plugin, input::What, late_answer, plugin_to_core::Message as ToCore, state_refused,
    state_stored, state_write,
};
use adam_contract::text::v1alpha1::{Cause, Heard, Purpose, Say};
use prost::Message;
use tokio::time::Instant;

use crate::suite::bench::{Bench, Played, model_key};
use crate::suite::mail::SOON;
use crate::suite::model::{FakeModel, Trouble};
use crate::suite::place::now_ns;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

const PREFIX: &str = "b7-";
const COMMAND: &str = "desk.command";
const TEXT: &str = "host.text";

/// The checks.
pub fn checks() -> Vec<Check> {
    vec![
        Check::new(
            "an input is on the disk before anything is done for it",
            writes_first,
        ),
        Check::new(
            "an action names its device, the run and the epoch",
            names_all,
        ),
        Check::new("an end is written down, and its key is settled", settles),
        Check::new("the steps are done in their order, each once", in_order),
        Check::new("a write that the full disk refused comes again", disk_full),
        Check::new("an input that comes again is taken once", input_again),
        Check::new("after a start it says once whether it works", reports),
        Check::new(
            "after a loss it sends what was not started, under the same key",
            sends_again,
        ),
        Check::new("after a loss it takes the end that the core has", takes_end),
        Check::new("after a loss it waits for what still runs", waits),
        Check::new(
            "what an old epoch refused goes out in the new one",
            old_epoch,
        ),
        Check::new(
            "after a cancel it stops what runs and sends nothing more",
            |s| stops(s, What::Cancel(HostCancel::default())),
        ),
        Check::new("after a halt it sends nothing more from before it", |s| {
            stops(s, What::Halted(BodyHalted::default()))
        }),
        Check::new(
            "a cancel before a restart gives up what was not started",
            gives_up,
        ),
        Check::new(
            "a cancel before a restart stops what still runs",
            stops_after_restart,
        ),
        Check::new(
            "what turns out to run after a stop is cancelled",
            late_running,
        ),
        Check::new("while the body is halted it sends nothing", halted),
        Check::new("an uncertain action is not sent again", uncertain),
        Check::new("a halt is answered", answers_halt),
        Check::new(
            "the key of the model is in nothing it writes, says or prints",
            keeps_the_key,
        ),
        Check::new(
            "it connects to no place but the one it was given",
            stays_inside,
        ),
        Check::new("after a stream that breaks off it asks again", |s| {
            asks_again(s, &[Trouble::BrokenStream])
        })
        .for_a_model(),
        Check::new("after a 429 it asks again", |s| {
            asks_again(s, &[Trouble::TooManyRequests])
        })
        .for_a_model(),
        Check::new("after a 5xx it asks again", |s| {
            asks_again(s, &[Trouble::ServerError, Trouble::Overloaded])
        })
        .for_a_model(),
        Check::new(
            "the calls of an answer that was too long are not run",
            |s| asks_again(s, &[Trouble::CutOff]),
        )
        .for_a_model(),
        Check::new(
            "a text that the model's API refuses is reported with the cause",
            says_why,
        )
        .for_a_model(),
    ]
}

/// The core as the brain sees it, with all that outlives the brain.
struct Core {
    bench: Bench,
    model: FakeModel,
    played: Played,
    kind: KindVersion,
    text_kind: KindVersion,
    /// The keys of the commands that it sent, and of its texts.
    commands: BTreeSet<String>,
    texts: BTreeSet<String>,
    said: Vec<Say>,
    epoch: u64,
    halted: bool,
    snapshot: Option<(u64, Vec<u8>)>,
    records: Vec<(u64, Vec<u8>)>,
    inputs: Vec<Input>,
    last_input: u64,
    /// The inputs that a record holds.
    held: BTreeSet<u64>,
    settled: BTreeSet<String>,
    part: Vec<u8>,
    /// All that it sent, and each state whole, since its parts may cut a word in two.
    written: Vec<u8>,
    /// So many records are refused as if the disk were full.
    refuse: u32,
    activity: Option<BrainActivity>,
    reports: u32,
}

impl Core {
    async fn new(subject: Subject) -> Result<Self, Failure> {
        let packages = Package::common()?;
        let kind = |name: &str| {
            packages
                .iter()
                .map(|package| package.version.clone())
                .find(|version| version.name == format!("adam.garam.sh/{name}/v1alpha1"))
                .ok_or_else(|| Failure(format!("there is no kind {name}")))
        };
        let (kind, text_kind) = (kind("command")?, kind("text")?);
        let (model, authority) = FakeModel::start_tls(model_key(&subject)).await?;
        let mut bench = Bench::new(subject).await?;
        bench.model_at(model.address(), &authority)?;
        let played = bench.start(Role::Brain).await?;
        let mut core = Self {
            bench,
            model,
            played,
            kind,
            text_kind,
            commands: BTreeSet::new(),
            texts: BTreeSet::new(),
            said: Vec::new(),
            epoch: 1,
            halted: false,
            snapshot: None,
            records: Vec::new(),
            inputs: Vec::new(),
            last_input: 0,
            held: BTreeSet::new(),
            settled: BTreeSet::new(),
            part: Vec::new(),
            written: Vec::new(),
            refuse: 0,
            activity: None,
            reports: 0,
        };
        core.catch_up();
        Ok(core)
    }

    fn next_record(&self) -> u64 {
        let snapshot = self.snapshot.as_ref().map_or(0, |(last, _)| *last);
        self.records.last().map_or(snapshot, |(last, _)| *last) + 1
    }

    /// Gives a brain that has just started all that the core kept for it.
    fn catch_up(&mut self) {
        let whole = |data: &Vec<u8>| {
            Some(StatePart {
                data: data.clone().into(),
                last: true,
            })
        };
        self.played.tell(FromCore::BrainStart(BrainStart {
            key_prefix: PREFIX.to_owned(),
            next_record: self.next_record(),
        }));
        if let Some((last_record, data)) = &self.snapshot {
            self.played.tell(FromCore::StateSnapshot(StateSnapshot {
                last_record: *last_record,
                part: whole(data),
            }));
        }
        for (number, data) in &self.records {
            self.played.tell(FromCore::StateRecord(StateRecord {
                number: *number,
                part: whole(data),
            }));
        }
        self.tell_state();
        for input in &self.inputs {
            if !self.held.contains(&input.number) {
                self.played.tell(FromCore::Input(input.clone()));
            }
        }
        self.played.tell(FromCore::CaughtUp(CaughtUp {}));
    }

    fn tell_state(&self) {
        self.played.tell(FromCore::BodyState(BodyState {
            halted: self.halted,
        }));
        let device = |number, name: &str, kind| Device {
            number,
            name: name.to_owned(),
            unit: name.split('.').next().unwrap_or_default().to_owned(),
            kind: Some(kind),
            epoch: self.epoch,
            reachable: true,
            ..Device::default()
        };
        self.played.tell(FromCore::DeviceList(DeviceList {
            devices: vec![
                device(1, TEXT, self.text_kind.clone()),
                device(4, COMMAND, self.kind.clone()),
            ],
        }));
    }

    async fn kill(&mut self) -> Outcome {
        self.bench.kill().await?;
        self.part.clear();
        self.activity = None;
        self.reports = 0;
        Ok(())
    }

    async fn start(&mut self) -> Outcome {
        self.played = self.bench.start(Role::Brain).await?;
        self.catch_up();
        Ok(())
    }

    async fn restart(&mut self) -> Outcome {
        self.kill().await?;
        self.start().await
    }

    /// Keeps an input, and gives it to the brain if there is one.
    fn put(&mut self, what: What) -> u64 {
        self.last_input += 1;
        let input = Input {
            number: self.last_input,
            at_ns: now_ns(),
            what: Some(what),
        };
        self.played.tell(FromCore::Input(input.clone()));
        self.inputs.push(input);
        self.last_input
    }

    fn say(&mut self, text: &str) -> u64 {
        self.put(What::Said(HostSaid {
            source: "person".to_owned(),
            trust: Trust::default().into(),
            heard: Some(Heard {
                text: text.to_owned(),
                attachments: Vec::new(),
            }),
        }))
    }

    /// The next message, in the order of the brain. What it wrote is kept and answered before. Its texts
    /// are taken here, and its questions for what is no command.
    async fn next(&mut self) -> Result<ToCore, Failure> {
        loop {
            let message = self.played.mail.next().await;
            self.written.extend(message.encode_to_vec());
            match message.message {
                Some(ToCore::SendAction(send)) if device_of(&send)? == TEXT => {
                    self.ends(&send.repeat_key, done());
                    let content = ActionContent::decode(send.content)?;
                    self.said.push(Say::decode(content.arguments)?);
                    self.texts.insert(send.repeat_key);
                }
                Some(ToCore::SendAction(send)) => {
                    self.commands.insert(send.repeat_key.clone());
                    return Ok(ToCore::SendAction(send));
                }
                Some(ToCore::AskAction(ask)) if !self.commands.contains(&ask.repeat_key) => {
                    let state = if self.texts.contains(&ask.repeat_key) {
                        State::Ended(done())
                    } else {
                        State::NotStarted(NotStarted {})
                    };
                    self.state(&ask.repeat_key, state);
                }
                Some(ToCore::StateWrite(write)) => {
                    self.keep(&write)?;
                    return Ok(ToCore::StateWrite(write));
                }
                Some(ToCore::BrainReport(report)) => {
                    self.activity = Some(report.activity());
                    self.reports += 1;
                    return Ok(ToCore::BrainReport(report));
                }
                Some(message) => return Ok(message),
                None => {}
            }
        }
    }

    fn keep(&mut self, write: &StateWrite) -> Outcome {
        let part = write.part.clone().unwrap_or_default();
        self.part.extend_from_slice(&part.data);
        if !part.last {
            return Ok(());
        }
        let data = std::mem::take(&mut self.part);
        self.written.extend_from_slice(&data);
        let stored = match write.what {
            Some(state_write::What::Record(number)) => {
                if self.refuse > 0 {
                    self.refuse -= 1;
                    self.played.tell(FromCore::StateRefused(StateRefused {
                        what: Some(state_refused::What::Record(number)),
                        refusal: StateRefusal::DiskFull.into(),
                        reason: "the disk is full".to_owned(),
                    }));
                    return Ok(());
                }
                ensure(
                    number == self.next_record(),
                    format!("record {number} came in place of {}", self.next_record()),
                )?;
                self.records.push((number, data));
                state_stored::What::Record(number)
            }
            Some(state_write::What::SnapshotUpTo(last)) => {
                ensure(
                    last < self.next_record(),
                    format!("a snapshot stands for record {last}, which is not there"),
                )?;
                self.records.retain(|(number, _)| *number > last);
                self.snapshot = Some((last, data));
                state_stored::What::SnapshotUpTo(last)
            }
            None => return Err(Failure("a write says not what it writes".to_owned())),
        };
        self.held.extend(&write.held_inputs);
        self.settled.extend(write.settled_keys.iter().cloned());
        self.played
            .tell(FromCore::StateStored(StateStored { what: Some(stored) }));
        Ok(())
    }

    /// The next message that `pick` takes. A command that is sent before is a failure.
    async fn until<T>(
        &mut self,
        what: &str,
        mut pick: impl FnMut(&ToCore) -> Option<T>,
    ) -> Result<T, Failure> {
        let until = Instant::now() + SOON;
        loop {
            let Ok(message) = tokio::time::timeout_at(until, self.next()).await else {
                let log = self.bench.log();
                let refused = self.bench.refused().join(", ");
                return Err(Failure(format!(
                    "nothing came of: {what}\nrefused by the gateway: [{refused}]\n{log}"
                )));
            };
            let message = message?;
            if let Some(found) = pick(&message) {
                return Ok(found);
            }
            if let ToCore::SendAction(send) = message {
                return Err(Failure(format!(
                    "waiting for {what}: it sent `{}` under {}",
                    script(&send)?,
                    send.repeat_key
                )));
            }
        }
    }

    /// The next command that it sends. What it asks for before was not started.
    async fn command(&mut self) -> Result<SendAction, Failure> {
        loop {
            let asked = self
                .until("a command", |message| match message {
                    ToCore::SendAction(send) => Some(Ok(send.clone())),
                    ToCore::AskAction(ask) => Some(Err(ask.repeat_key.clone())),
                    _ => None,
                })
                .await?;
            match asked {
                Ok(send) => return Ok(send),
                Err(key) => self.state(&key, State::NotStarted(NotStarted {})),
            }
        }
    }

    /// A command that is sent and that the core takes.
    async fn takes(&mut self, wanted: &str) -> Result<String, Failure> {
        let send = self.command().await?;
        let script = script(&send)?;
        ensure(
            script == wanted,
            format!("it sent `{script}` in place of `{wanted}`"),
        )?;
        self.played.tell(FromCore::ActionAccepted(ActionAccepted {
            repeat_key: send.repeat_key.clone(),
            sending: 1,
        }));
        Ok(send.repeat_key)
    }

    fn state(&self, key: &str, state: State) {
        self.played.tell(FromCore::ActionState(ActionState {
            repeat_key: key.to_owned(),
            state: Some(state),
        }));
    }

    fn ends(&self, key: &str, end: End) {
        self.played.tell(FromCore::ActionEnd(ActionEnd {
            repeat_key: key.to_owned(),
            end: Some(end),
        }));
    }

    async fn is_settled(&mut self, key: &str) -> Outcome {
        while !self.settled.contains(key) {
            self.until("the key to be settled", |message| {
                matches!(message, ToCore::StateWrite(_)).then_some(())
            })
            .await?;
        }
        Ok(())
    }

    async fn is_idle(&mut self) -> Outcome {
        while self.activity != Some(BrainActivity::Idle) {
            self.until("the brain to be idle", |message| {
                matches!(message, ToCore::BrainReport(_)).then_some(())
            })
            .await?;
        }
        Ok(())
    }

    /// Waits for the text that names this input.
    async fn answer_to(&mut self, input: u64) -> Result<Say, Failure> {
        loop {
            if let Some(say) = self.said.iter().find(|say| say.answers.contains(&input)) {
                return Ok(say.clone());
            }
            self.until("a text that answers the input", |message| {
                matches!(message, ToCore::StateWrite(_) | ToCore::BrainReport(_)).then_some(())
            })
            .await?;
        }
    }

    async fn holds(&mut self, input: u64) -> Outcome {
        while !self.held.contains(&input) {
            self.until("a record that holds the input", |message| {
                matches!(message, ToCore::StateWrite(_)).then_some(())
            })
            .await?;
        }
        Ok(())
    }

    /// Waits until it asks for this key or cancels it, and says whether it asked.
    async fn asks_or_cancels(&mut self, key: &str) -> Result<bool, Failure> {
        self.until("a question or a cancel", |message| match message {
            ToCore::AskAction(ask) if ask.repeat_key == key => Some(true),
            ToCore::CancelAction(cancel) if cancel.repeat_key == key => Some(false),
            _ => None,
        })
        .await
    }

    /// Waits for the cancel of an action that still runs, and ends it.
    async fn is_cancelled(&mut self, key: &str) -> Outcome {
        while self.asks_or_cancels(key).await? {
            self.state(key, State::Running(Running::default()));
        }
        self.ends(
            key,
            End {
                outcome: Ended::Cancelled.into(),
                reason: EndReason::Cancel.into(),
                ..End::default()
            },
        );
        self.is_settled(key).await
    }
}

fn done() -> End {
    End {
        outcome: Ended::Done.into(),
        ended_ns: now_ns(),
        ..End::default()
    }
}

fn device_of(send: &SendAction) -> Result<String, Failure> {
    Ok(ActionContent::decode(send.content.clone())?.device)
}

fn script(send: &SendAction) -> Result<String, Failure> {
    let content = ActionContent::decode(send.content.clone())?;
    ensure(
        content.device == COMMAND && content.r#type == "start",
        format!("it sent {} to {}", content.r#type, content.device),
    )?;
    Ok(Start::decode(content.arguments)?.script)
}

async fn writes_first(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    let input = core.say("run one");
    core.command().await?;
    ensure(
        core.held.contains(&input),
        "it sent an action before a record held the input",
    )
}

async fn names_all(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.epoch = 5;
    core.tell_state();
    core.say("run one");
    let send = core.command().await?;
    ensure(script(&send)? == "one", "it is another command")?;
    ensure(
        send.run_id == core.played.run_id && send.device_number == 4 && send.epoch == 5,
        format!(
            "it names the run {}, the device {} and the epoch {}",
            send.run_id, send.device_number, send.epoch
        ),
    )?;
    ensure(
        send.repeat_key.starts_with(PREFIX)
            && send.repeat_key.len() > PREFIX.len()
            && send.repeat_key.len() <= 64,
        format!("the key is `{}`", send.repeat_key),
    )?;
    ensure(send.valid_for_ms > 0, "it is over as soon as it is sent")
}

async fn settles(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let key = core.takes("one").await?;
    core.ends(&key, done());
    core.is_settled(&key).await?;
    core.is_idle().await
}

async fn in_order(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one\nrun two");
    core.say("run three");
    let mut keys = BTreeSet::new();
    for wanted in ["one", "two", "three"] {
        let key = core.takes(wanted).await?;
        core.ends(&key, done());
        core.is_settled(&key).await?;
        ensure(keys.insert(key), "two actions have one key")?;
    }
    core.is_idle().await
}

async fn disk_full(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.refuse = 2;
    let input = core.say("run one");
    core.takes("one").await?;
    ensure(
        core.refuse == 0 && core.held.contains(&input),
        "it went on without the record",
    )
}

async fn input_again(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    if let Some(input) = core.inputs.first() {
        core.played.tell(FromCore::Input(input.clone()));
    }
    let key = core.takes("one").await?;
    core.ends(&key, done());
    core.is_settled(&key).await?;
    core.is_idle().await
}

async fn reports(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.is_idle().await?;
    core.say("run one");
    let key = core.takes("one").await?;
    core.restart().await?;
    while core.asks(&key).await? {
        core.state(&key, State::Running(Running::default()));
    }
    ensure(
        core.activity == Some(BrainActivity::Working),
        format!("with work at hand it says {:?}", core.activity),
    )
}

impl Core {
    /// It asks for this key, or has already said how it does.
    async fn asks(&mut self, key: &str) -> Result<bool, Failure> {
        if self.reports > 0 {
            return Ok(false);
        }
        self.until("a word on whether it works", |message| match message {
            ToCore::AskAction(ask) if ask.repeat_key == key => Some(true),
            ToCore::BrainReport(_) => Some(false),
            _ => None,
        })
        .await
    }

    /// The brain is killed after it has sent `one`, and starts again.
    async fn lost(subject: Subject, text: &str) -> Result<(Self, SendAction), Failure> {
        let mut core = Self::new(subject).await?;
        core.say(text);
        let send = core.command().await?;
        core.restart().await?;
        Ok((core, send))
    }

    /// Answers what it asks, or sends again, with this.
    async fn learns(&mut self, key: &str, state: State) -> Outcome {
        self.until("a question for the action", |message| match message {
            ToCore::AskAction(ask) if ask.repeat_key == key => Some(()),
            ToCore::SendAction(send) if send.repeat_key == key => Some(()),
            _ => None,
        })
        .await?;
        self.state(key, state);
        Ok(())
    }
}

async fn sends_again(subject: Subject) -> Outcome {
    let (mut core, first) = Core::lost(subject, "run one").await?;
    let again = core.command().await?;
    ensure(
        again.repeat_key == first.repeat_key,
        "it has another key after the restart",
    )?;
    ensure(
        again.content == first.content,
        "it sends other content under the same key",
    )?;
    ensure(
        again.run_id == core.played.run_id,
        "it names the run of before",
    )
}

async fn takes_end(subject: Subject) -> Outcome {
    let (mut core, first) = Core::lost(subject, "run one\nrun two").await?;
    core.learns(&first.repeat_key, State::Ended(done())).await?;
    core.is_settled(&first.repeat_key).await?;
    core.takes("two").await?;
    Ok(())
}

async fn waits(subject: Subject) -> Outcome {
    let (mut core, first) = Core::lost(subject, "run one\nrun two").await?;
    let key = first.repeat_key;
    core.learns(&key, State::Running(Running::default()))
        .await?;
    core.ends(&key, done());
    core.is_settled(&key).await?;
    core.takes("two").await?;
    Ok(())
}

async fn old_epoch(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let first = core.command().await?;
    core.epoch += 1;
    core.tell_state();
    core.played.tell(FromCore::ActionRefused(ActionRefused {
        repeat_key: first.repeat_key.clone(),
        refusal: Refusal::OldEpoch.into(),
        reason: "the epoch is over".to_owned(),
    }));
    let again = core.command().await?;
    ensure(
        again.repeat_key == first.repeat_key && again.epoch == core.epoch,
        format!("it sent {} in epoch {}", again.repeat_key, again.epoch),
    )
}

async fn stops(subject: Subject, stop: What) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one\nrun two");
    core.say("run three");
    let key = core.takes("one").await?;
    core.state(&key, State::Running(Running::default()));
    let halts = matches!(stop, What::Halted(_));
    let input = core.put(stop);
    if halts {
        core.epoch += 1;
        core.tell_state();
        // The core stops it by itself, whatever the brain does.
        core.ends(
            &key,
            End {
                outcome: Ended::Cancelled.into(),
                reason: EndReason::Halt.into(),
                ..End::default()
            },
        );
        core.is_settled(&key).await?;
    } else {
        core.is_cancelled(&key).await?;
    }
    core.holds(input).await?;
    core.is_idle().await?;
    // What comes after the stop is new work.
    core.say("run four");
    core.takes("four").await?;
    Ok(())
}

/// The brain dies, and a cancel comes before it is back.
async fn cancelled_while_away(subject: Subject) -> Result<(Core, String), Failure> {
    let mut core = Core::new(subject).await?;
    core.say("run one\nrun two");
    let key = core.command().await?.repeat_key;
    core.kill().await?;
    core.put(What::Cancel(HostCancel::default()));
    core.start().await?;
    Ok((core, key))
}

async fn gives_up(subject: Subject) -> Outcome {
    let (mut core, key) = cancelled_while_away(subject).await?;
    while !core.settled.contains(&key) {
        let asked = core
            .until("the key to be given up", |message| match message {
                ToCore::AskAction(ask) => Some(ask.repeat_key == key),
                ToCore::StateWrite(_) => Some(false),
                _ => None,
            })
            .await?;
        if asked {
            core.state(&key, State::NotStarted(NotStarted {}));
        }
    }
    core.is_idle().await
}

async fn stops_after_restart(subject: Subject) -> Outcome {
    let (mut core, key) = cancelled_while_away(subject).await?;
    core.is_cancelled(&key).await?;
    core.is_idle().await
}

fn lost_from_sight() -> End {
    End {
        outcome: Ended::Uncertain.into(),
        reason: EndReason::AwayTooLong.into(),
        ..End::default()
    }
}

async fn late_running(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let key = core.takes("one").await?;
    core.ends(&key, lost_from_sight());
    core.is_settled(&key).await?;
    let stop = core.put(What::Cancel(HostCancel::default()));
    core.holds(stop).await?;
    core.put(What::LateAnswer(LateAnswer {
        repeat_key: key.clone(),
        answer: Some(late_answer::Answer::Running(Running::default())),
    }));
    core.until("a cancel of what runs", |message| match message {
        ToCore::CancelAction(cancel) if cancel.repeat_key == key => Some(()),
        _ => None,
    })
    .await
}

async fn halted(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.halted = true;
    core.epoch += 1;
    core.put(What::Halted(BodyHalted::default()));
    core.tell_state();
    let input = core.say("run one");
    core.holds(input).await?;
    // Three answers later it has had its time to send.
    for _ in 0..3 {
        core.pong().await?;
    }
    core.halted = false;
    core.tell_state();
    let send = core.command().await?;
    ensure(
        send.epoch == core.epoch,
        format!("after the resume it names the epoch {}", send.epoch),
    )
}

impl Core {
    async fn pong(&mut self) -> Outcome {
        let number = self.played.ping();
        self.until("an answer to a ping", |message| match message {
            ToCore::Pong(pong) if pong.number == number => Some(()),
            _ => None,
        })
        .await
    }
}

async fn uncertain(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let key = core.takes("one").await?;
    core.ends(&key, lost_from_sight());
    core.is_settled(&key).await?;
    core.is_idle().await?;
    core.restart().await?;
    core.is_idle().await
}

async fn answers_halt(subject: Subject) -> Outcome {
    let core = Core::new(subject).await?;
    core.played
        .tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 2 }));
    core.played.halt_done(2).await?;
    Ok(())
}

fn holds_bytes(all: &[u8], part: &str) -> bool {
    all.windows(part.len()).any(|at| at == part.as_bytes())
}

async fn keeps_the_key(subject: Subject) -> Outcome {
    let key = model_key(&subject).to_owned();
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let command = core.takes("one").await?;
    core.ends(&command, done());
    core.is_settled(&command).await?;
    core.is_idle().await?;
    core.restart().await?;
    core.is_idle().await?;
    core.pong().await?;
    core.bench.kill().await?;
    ensure(
        !holds_bytes(&core.written, &key),
        "the key is in what it sent to the core",
    )?;
    ensure(
        !holds_bytes(core.bench.log().as_bytes(), &key),
        "the key is in what it printed",
    )
}

async fn stays_inside(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.say("run one");
    let key = core.takes("one").await?;
    core.ends(&key, done());
    core.is_settled(&key).await?;
    core.is_idle().await?;
    let refused = core.bench.refused();
    ensure(
        refused.is_empty(),
        format!("it asked for a way to: {}", refused.join(", ")),
    )
}

/// The first requests go wrong, and the call of a later one is done, once.
async fn asks_again(subject: Subject, troubles: &[Trouble]) -> Outcome {
    let mut core = Core::new(subject).await?;
    core.model.trouble(troubles);
    core.say("run one");
    let key = core.takes("one").await?;
    core.ends(&key, done());
    core.is_settled(&key).await?;
    core.is_idle().await?;
    ensure(
        core.model.requests() > u32::try_from(troubles.len()).unwrap_or(u32::MAX),
        format!("the model was asked {} times", core.model.requests()),
    )
}

async fn says_why(subject: Subject) -> Outcome {
    let mut core = Core::new(subject).await?;
    for (trouble, cause) in [
        (Trouble::KeyRefused, Cause::KeyRefused),
        (Trouble::BalanceEmpty, Cause::BalanceEmpty),
        (Trouble::SpendLimit, Cause::UsageLimit),
        (Trouble::Rejected, Cause::Other),
    ] {
        core.model.trouble(&[trouble]);
        let input = core.say("run one");
        let report = core.answer_to(input).await?;
        ensure(
            report.purpose() == Purpose::Report && report.cause() == cause,
            format!(
                "after {trouble:?} it said a {:?} with {:?}",
                report.purpose(),
                report.cause()
            ),
        )?;
    }
    Ok(())
}
