//! A brain that moves an arm from a script. It lets the arm move, sends the targets of the script as one
//! output that flows, and after a loss begins the script anew.
//!
//! Its settings: `steps`, a list of `{"after_ms": <number>, "positions": [<number>, ...]}` with one
//! position for each joint, and `rounds`, how many times it does them, 1 unless it is said, 0 for no
//! end. Between two steps each joint keeps one speed. The first step takes longer where the arm needs
//! more time to get there.

use std::collections::VecDeque;
use std::time::Duration;

use adam_contract::core::v1alpha1::{
    ActionContent, BrainActivity, Device, End, EndReason, Outcome, Piece,
};
use adam_contract::plugin::v1alpha1::{
    BrainReport, CancelAction, Hello, Input, Role, SendAction, SendPiece, StartInfo, StatePart,
    StateWrite, action_state, core_to_plugin, plugin_to_core, state_write,
};
use adam_sdk::session::{CONTRACT, Event, Session, SessionError};
use prost::Message;
use prost_types::value::Kind;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::kind::{
    Enable, Move, MoveFailure, MoveFailureReason, Phase, State, Target, Targets, Values,
};
use crate::{ArmError, KIND, package};

const TICK: Duration = Duration::from_millis(10);
/// How long it waits before it tries again what did not go.
const AGAIN: Duration = Duration::from_millis(100);
/// An action may start this long after the core got it.
const VALID_FOR_MS: u32 = 1000;
/// How far ahead of the clock it sends targets.
const LEAD_NS: i64 = 500_000_000;
/// Most time between two targets. What is longer in the script is sent as several.
const APART_NS: i64 = 100_000_000;
/// A target nearer than this may come too late, so the script waits.
const MARGIN_NS: i64 = 100_000_000;
/// The part of its speed that a joint has on the way to the first target.
const APPROACH: f64 = 0.5;

/// What the arm is to do.
#[derive(Clone, Debug, PartialEq)]
pub struct Script {
    steps: Vec<Step>,
    /// 0 for no end.
    rounds: usize,
}

#[derive(Clone, Debug, PartialEq)]
struct Step {
    after_ns: i64,
    positions: Vec<f64>,
}

impl Script {
    /// From the settings of the plugin.
    pub fn from_settings(info: &StartInfo) -> Result<Self, ArmError> {
        const STEPS: ArmError = ArmError::Setting(
            "steps",
            "is not a list of steps, each with `after_ms` and `positions`",
        );
        let settings = info.settings.as_ref();
        let setting = |name: &str| settings?.fields.get(name)?.kind.as_ref();
        let Some(Kind::ListValue(steps)) = setting("steps") else {
            return Err(STEPS);
        };
        let steps: Option<Vec<Step>> = steps.values.iter().map(step).collect();
        let steps = steps.filter(|steps| !steps.is_empty()).ok_or(STEPS)?;
        let rounds = match setting("rounds") {
            None => 1,
            Some(&Kind::NumberValue(rounds)) if rounds >= 0.0 && rounds.fract() == 0.0 => {
                rounds as usize
            }
            Some(_) => return Err(ArmError::Setting("rounds", "is not a whole number")),
        };
        Ok(Self { steps, rounds })
    }

    /// The step of this number, counted over all rounds. None after the last one.
    fn step(&self, number: usize) -> Option<&Step> {
        if self.rounds > 0 && number >= self.rounds.saturating_mul(self.steps.len()) {
            return None;
        }
        self.steps.get(number % self.steps.len())
    }
}

fn step(value: &prost_types::Value) -> Option<Step> {
    let Some(Kind::StructValue(step)) = &value.kind else {
        return None;
    };
    let number = |value: &prost_types::Value| match value.kind {
        Some(Kind::NumberValue(number)) => Some(number),
        _ => None,
    };
    let Some(Kind::ListValue(positions)) = &step.fields.get("positions")?.kind else {
        return None;
    };
    let after_ns = (number(step.fields.get("after_ms")?)? * 1e6) as i64;
    (after_ns > 0).then_some(Step {
        after_ns,
        positions: positions.values.iter().map(number).collect::<Option<_>>()?,
    })
}

/// The first message of the brain.
pub fn hello() -> Result<Hello, ArmError> {
    Ok(Hello {
        contract: CONTRACT.to_owned(),
        program: env!("CARGO_PKG_NAME").to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        role: Role::Brain.into(),
        kinds: vec![package()?.version],
        features: Vec::new(),
    })
}

/// A move of the script that is under way.
#[derive(Debug)]
struct Moving {
    key: String,
    max_ahead: u64,
    sent: u64,
    reached: u64,
    /// The time of the last target that was sent, on the body's clock, and where the arm is then.
    at_ns: i64,
    at: Vec<f64>,
    /// The step that it goes to, and how long that takes yet.
    step: usize,
    left_ns: i64,
    whole: bool,
}

impl Moving {
    /// The targets that are to be sent now.
    fn next(&mut self, script: &Script, now_ns: i64) -> Option<SendPiece> {
        let mut targets = Vec::new();
        while !self.whole
            && self.sent + (targets.len() as u64) < self.reached + self.max_ahead
            && self.at_ns < now_ns + LEAD_NS
        {
            let step = script.step(self.step)?;
            let time = self.left_ns.min(APART_NS);
            if time == self.left_ns {
                self.at.clone_from(&step.positions);
                self.step += 1;
                self.left_ns = script.step(self.step).map_or(0, |next| next.after_ns);
            } else {
                let part = time as f64 / self.left_ns as f64;
                for (at, to) in self.at.iter_mut().zip(&step.positions) {
                    *at += (to - *at) * part;
                }
                self.left_ns -= time;
            }
            self.whole = script.step(self.step).is_none();
            self.at_ns = (self.at_ns + time).max(now_ns + MARGIN_NS);
            targets.push(Target {
                at_ns: self.at_ns,
                positions: self.at.clone(),
            });
        }
        if targets.is_empty() {
            return None;
        }
        let position = self.sent;
        self.sent += targets.len() as u64;
        Some(SendPiece {
            repeat_key: self.key.clone(),
            piece: Some(Piece {
                position,
                next_position: self.sent,
                data: Targets { targets }.encode_to_vec().into(),
                last: self.whole,
            }),
        })
    }
}

#[derive(Debug)]
enum Doing {
    /// It begins as soon as the arm allows it.
    Begin,
    /// The arm was asked under this key to let itself be moved.
    Enable(String),
    /// The arm can be moved.
    Enabled,
    Move(Moving),
    /// The script is over.
    Over,
    /// The arm does not do what the script says.
    Stuck(String),
}

/// What the core keeps for the brain until a record of the state names it.
#[derive(Debug, Default)]
struct Kept {
    inputs: Vec<u64>,
    keys: Vec<String>,
}

struct Brain {
    script: Script,
    session: Session,
    doing: Doing,
    device: Option<Device>,
    state: Option<State>,
    halted: bool,
    caught_up: bool,
    /// What did not go is tried again then.
    again_at: Instant,
    /// What every key of this run begins with, and how many there are.
    keys: (String, u64),
    next_record: u64,
    /// What a record has to name, and whether one is on its way.
    kept: VecDeque<Kept>,
    writing: bool,
    told: Option<BrainReport>,
}

/// Runs the script until the core is lost.
pub async fn run(session: Session, script: Script) -> Result<(), ArmError> {
    let mut brain = Brain {
        script,
        session,
        doing: Doing::Begin,
        device: None,
        state: None,
        halted: false,
        caught_up: false,
        again_at: Instant::now(),
        keys: (String::new(), 0),
        next_record: 0,
        kept: VecDeque::new(),
        writing: false,
        told: None,
    };
    let mut tick = interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            event = brain.session.next() => match event? {
                Event::Halt { epoch } => {
                    brain.halted = true;
                    brain.again();
                    brain.session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => brain.session.halt_done(epoch).await?,
                Event::Message(message) => brain.hear(message).await?,
                // No action and no piece comes to a brain.
                _ => {}
            },
            _ = tick.tick() => {}
        }
        if brain.caught_up {
            brain.go_on().await?;
        }
    }
}

impl Brain {
    async fn hear(&mut self, message: core_to_plugin::Message) -> Result<(), SessionError> {
        use core_to_plugin::Message as M;
        match message {
            M::BrainStart(start) => {
                // It keeps no state, so a key of its own time tells its keys from those of a run before.
                let now = self.session.clock().now_ns();
                self.keys.0 = format!("{}{now}-", start.key_prefix);
                self.next_record = start.next_record;
            }
            M::BodyState(state) => self.halted = state.halted,
            M::DeviceList(list) => self.devices(list.devices),
            M::StreamEvent(event) => {
                let ours = self.device.as_ref().map(|device| device.number);
                if ours == Some(event.device_number) && event.stream == "state" {
                    self.state = State::decode(event.data).ok();
                }
            }
            M::Input(Input { number, .. }) => self.keep(vec![number], Vec::new()),
            M::CaughtUp(_) => self.caught_up = true,
            M::OutputReached(reached) => {
                if let Doing::Move(moving) = &mut self.doing
                    && moving.key == reached.repeat_key
                {
                    moving.reached = moving.reached.max(reached.position);
                }
            }
            M::PieceRefused(refused) if self.is_at(&refused.repeat_key) => {
                self.again();
                let cancel = CancelAction {
                    repeat_key: refused.repeat_key,
                };
                self.send(plugin_to_core::Message::CancelAction(cancel))
                    .await?;
            }
            M::ActionRefused(refused) => {
                if self.is_at(&refused.repeat_key) {
                    self.again();
                }
                self.keep(Vec::new(), vec![refused.repeat_key]);
            }
            M::ActionEnd(ended) => {
                self.ended(ended.repeat_key, &ended.end.unwrap_or_default());
            }
            M::ActionState(state) => match state.state {
                Some(action_state::State::Ended(end)) => self.ended(state.repeat_key, &end),
                Some(action_state::State::NotStarted(_)) => {
                    self.keep(Vec::new(), vec![state.repeat_key]);
                }
                _ => {}
            },
            M::StateStored(_) => {
                self.next_record += 1;
                self.kept.pop_front();
                self.writing = false;
            }
            M::StateRefused(_) => {
                self.writing = false;
                self.again_at = Instant::now() + AGAIN;
            }
            _ => {}
        }
        Ok(())
    }

    /// An arm that came anew, or in a new epoch, has dropped what it was sent.
    fn devices(&mut self, devices: Vec<Device>) {
        let ours = |device: &Device| device.kind.as_ref().is_some_and(|kind| kind.name == KIND);
        let now = devices.into_iter().find(ours);
        let which = |device: &Option<Device>| device.as_ref().map(|d| (d.number, d.epoch));
        if which(&now) != which(&self.device) {
            self.again();
        }
        if now.as_ref().map(|d| d.number) != self.device.as_ref().map(|d| d.number) {
            self.state = None;
        }
        self.device = now;
    }

    fn is_at(&self, key: &str) -> bool {
        match &self.doing {
            Doing::Enable(at) => at == key,
            Doing::Move(moving) => moving.key == key,
            _ => false,
        }
    }

    fn again(&mut self) {
        if matches!(
            self.doing,
            Doing::Enable(_) | Doing::Enabled | Doing::Move(_)
        ) {
            self.doing = Doing::Begin;
        }
        self.again_at = Instant::now() + AGAIN;
    }

    fn ended(&mut self, key: String, end: &End) {
        if self.is_at(&key) {
            let done = end.outcome() == Outcome::Done;
            let failure = (end.reason() == EndReason::Kind)
                .then(|| MoveFailure::decode(end.detail.clone()).ok())
                .flatten();
            match (&self.doing, failure) {
                (Doing::Enable(_), _) if done => self.doing = Doing::Enabled,
                (Doing::Move(_), _) if done => self.doing = Doing::Over,
                (Doing::Move(_), Some(failure)) if is_of_the_script(&failure) => {
                    let what = failure.reason().as_str_name();
                    self.doing = Doing::Stuck(format!("the arm refused {what} {}", failure.joint));
                }
                _ => self.again(),
            }
        }
        self.keep(Vec::new(), vec![key]);
    }

    fn keep(&mut self, inputs: Vec<u64>, keys: Vec<String>) {
        self.kept.push_back(Kept { inputs, keys });
    }

    async fn go_on(&mut self) -> Result<(), SessionError> {
        let tries = Instant::now() >= self.again_at;
        if tries && !self.halted {
            self.begin().await?;
        }
        let now_ns = self.session.clock().now_ns();
        if let Doing::Move(moving) = &mut self.doing
            && let Some(piece) = moving.next(&self.script, now_ns)
        {
            self.send(plugin_to_core::Message::SendPiece(piece)).await?;
        }
        if tries {
            self.write().await?;
        }
        self.report().await
    }

    /// Lets the arm move, and then moves it.
    async fn begin(&mut self) -> Result<(), SessionError> {
        let Some(state) = &self.state else {
            return Ok(());
        };
        match (&self.doing, state.phase()) {
            (Doing::Begin, Phase::Safe) => {
                if let Some(key) = self.act("enable", &Enable {}).await? {
                    self.doing = Doing::Enable(key);
                }
            }
            (Doing::Begin, Phase::Enabled) | (Doing::Enabled, _) => {
                let (at, left_ns) = (state.positions.clone(), self.approach(state));
                let Some(key) = self.act("move", &Move {}).await? else {
                    return Ok(());
                };
                let limits = self.device.as_ref().and_then(|d| d.limits.as_ref());
                self.doing = Doing::Move(Moving {
                    key,
                    max_ahead: limits.map_or(0, |limits| limits.max_ahead),
                    sent: 0,
                    reached: 0,
                    at_ns: self.session.clock().now_ns(),
                    at,
                    step: 0,
                    left_ns,
                    whole: false,
                });
            }
            _ => {}
        }
        Ok(())
    }

    /// How long the first step takes from here.
    fn approach(&self, state: &State) -> i64 {
        let Some(first) = self.script.step(0) else {
            return 0;
        };
        let values = self.device.as_ref().map(|device| device.values.clone());
        let joints = Values::decode(values.unwrap_or_default())
            .unwrap_or_default()
            .joints;
        let ways = first.positions.iter().zip(&state.positions).zip(&joints);
        let needed = ways
            .map(|((to, from), joint)| (to - from).abs() / (joint.max_speed * APPROACH))
            .fold(0.0, f64::max);
        first.after_ns.max((needed * 1e9) as i64)
    }

    /// Sends an action and gives its key. None while no arm is in reach.
    async fn act(
        &mut self,
        action: &str,
        arguments: &impl Message,
    ) -> Result<Option<String>, SessionError> {
        let Some(device) = self.device.as_ref().filter(|device| device.reachable) else {
            return Ok(None);
        };
        self.keys.1 += 1;
        let key = format!("{}{}", self.keys.0, self.keys.1);
        let content = ActionContent {
            device: device.name.clone(),
            r#type: action.to_owned(),
            arguments: arguments.encode_to_vec().into(),
            observation: 0,
        };
        let send = SendAction {
            content: content.encode_to_vec().into(),
            run_id: self.session.welcome().run_id.clone(),
            device_number: device.number,
            epoch: device.epoch,
            valid_for_ms: VALID_FOR_MS,
            repeat_key: key.clone(),
        };
        self.send(plugin_to_core::Message::SendAction(send)).await?;
        Ok(Some(key))
    }

    /// Writes down what the core keeps for it. The records hold nothing else.
    async fn write(&mut self) -> Result<(), SessionError> {
        if self.writing {
            return Ok(());
        }
        let Some(kept) = self.kept.front() else {
            return Ok(());
        };
        let write = StateWrite {
            what: Some(state_write::What::Record(self.next_record)),
            part: Some(StatePart {
                last: true,
                ..StatePart::default()
            }),
            held_inputs: kept.inputs.clone(),
            settled_keys: kept.keys.clone(),
        };
        self.writing = true;
        self.send(plugin_to_core::Message::StateWrite(write)).await
    }

    async fn report(&mut self) -> Result<(), SessionError> {
        let (activity, message) = match &self.doing {
            Doing::Over => (BrainActivity::Idle, ""),
            Doing::Stuck(why) => (BrainActivity::Stuck, why.as_str()),
            _ => (BrainActivity::Working, ""),
        };
        let report = BrainReport {
            activity: activity.into(),
            message: message.to_owned(),
            no_work: activity == BrainActivity::Stuck,
        };
        if self.told.as_ref() == Some(&report) {
            return Ok(());
        }
        self.told = Some(report.clone());
        self.send(plugin_to_core::Message::BrainReport(report))
            .await
    }

    async fn send(&self, message: plugin_to_core::Message) -> Result<(), SessionError> {
        self.session.outbox().send(message).await
    }
}

/// The script asks for what the arm never does. Any other failure may not come again.
fn is_of_the_script(failure: &MoveFailure) -> bool {
    matches!(
        failure.reason(),
        MoveFailureReason::OutOfRange | MoveFailureReason::TooFast | MoveFailureReason::Joints
    )
}
