//! A brain that moves an arm from a script. It lets the arm move, sends the targets of the script as one
//! output that flows, and after a loss begins the script anew.
//!
//! Its settings: `steps`, a list of `{"after_ms": <number>, "positions": [<number>, ...]}` with one
//! position for each joint, and `rounds`, how many times it does them, 1 unless it is said, 0 for no
//! end. Between two steps each joint keeps one speed. The first step takes longer where the arm needs
//! more time to get there.

use std::collections::VecDeque;
use std::time::Duration;

use adam_contract::core::v1alpha1::{ActionContent, BrainActivity, Device, End, Outcome, Piece};
use adam_contract::plugin::v1alpha1::{
    BrainReport, CancelAction, Hello, Input, Role, SendAction, SendPiece, StartInfo, StatePart,
    StateWrite, action_state, core_to_plugin, plugin_to_core, state_write,
};
use adam_sdk::session::{CONTRACT, Event, Session, SessionError};
use prost::Message;
use prost_types::value::Kind;
use tokio::time::{Instant, MissedTickBehavior, interval};

use crate::arm::ROUNDING;
use crate::kind::{Enable, Move, Phase, State, Target, Targets, Values};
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
/// How long a target may be under way. The arm stands still for as long before it is to move, so that
/// one that comes late leaves no less time for the way.
const MARGIN_NS: i64 = 200_000_000;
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

    /// Why an arm that says this of itself cannot do it.
    fn problem(&self, values: &Values) -> Option<String> {
        let joints = &values.joints;
        for (number, step) in self.steps.iter().enumerate() {
            let number = number + 1;
            if step.positions.len() != joints.len() {
                return Some(format!("step {number} has not one position for each joint"));
            }
            // The way to the very first step takes as long as it needs.
            let before = match number {
                1 if self.rounds == 1 => step,
                1 => self.steps.last().unwrap_or(step),
                _ => &self.steps[number - 2],
            };
            let ways = step.positions.iter().zip(&before.positions).zip(joints);
            for ((to, from), joint) in ways {
                if !(joint.min..=joint.max).contains(to) {
                    return Some(format!("step {number}: {} does not go there", joint.name));
                }
                let most = joint.max_speed * step.after_ns as f64 / 1e9;
                if (to - from).abs() > most * ROUNDING {
                    return Some(format!("step {number}: {} is not so fast", joint.name));
                }
            }
        }
        None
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
            if self.at_ns < now_ns + MARGIN_NS {
                self.at_ns = now_ns + MARGIN_NS;
                targets.push(Target {
                    at_ns: self.at_ns,
                    positions: self.at.clone(),
                });
                continue;
            }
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
            self.at_ns += time;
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
    /// The arm cannot do what the script says.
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
            match &self.doing {
                _ if end.outcome() != Outcome::Done => self.again(),
                Doing::Enable(_) => self.doing = Doing::Enabled,
                _ => self.doing = Doing::Over,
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
        let (Some(state), Some(device)) = (&self.state, &self.device) else {
            return Ok(());
        };
        let values = Values::decode(device.values.clone()).unwrap_or_default();
        if let Some(problem) = self.script.problem(&values) {
            if !matches!(self.doing, Doing::Over) {
                self.doing = Doing::Stuck(problem);
            }
            return Ok(());
        }
        if matches!(self.doing, Doing::Stuck(_)) {
            self.doing = Doing::Begin;
        }
        match (&self.doing, state.phase()) {
            (Doing::Begin, Phase::Safe) => {
                if let Some(key) = self.act("enable", &Enable {}).await? {
                    self.doing = Doing::Enable(key);
                }
            }
            (Doing::Begin, Phase::Enabled) | (Doing::Enabled, _) => {
                let max_ahead = device.limits.as_ref().map_or(0, |limits| limits.max_ahead);
                let (at, left_ns) = (
                    state.positions.clone(),
                    approach(&self.script, state, &values),
                );
                let Some(key) = self.act("move", &Move {}).await? else {
                    return Ok(());
                };
                self.doing = Doing::Move(Moving {
                    key,
                    max_ahead,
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
            ..BrainReport::default()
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

/// How long the first step takes from here.
fn approach(script: &Script, state: &State, values: &Values) -> i64 {
    let Some(first) = script.step(0) else {
        return 0;
    };
    let ways = first.positions.iter().zip(&state.positions);
    let needed = ways
        .zip(&values.joints)
        .map(|((to, from), joint)| (to - from).abs() / (joint.max_speed * APPROACH))
        .fold(0.0, f64::max);
    first.after_ns.max((needed * 1e9) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::arm::Arm;

    const MS: i64 = 1_000_000;
    const START: [f64; 4] = [0.0, -1.2, 2.2, 0.04];
    const THERE: [f64; 4] = [0.4, -0.8, 1.8, 0.06];

    type Steps<'a> = &'a [(i64, &'a [f64])];

    fn script(rounds: usize, steps: Steps) -> Script {
        let step = |&(after_ms, positions): &(i64, &[f64])| Step {
            after_ns: after_ms * MS,
            positions: positions.to_vec(),
        };
        Script {
            steps: steps.iter().map(step).collect(),
            rounds,
        }
    }

    fn settings(steps: &str, rounds: Option<f64>) -> StartInfo {
        let number = |number| prost_types::Value {
            kind: Some(Kind::NumberValue(number)),
        };
        let list = |values| prost_types::Value {
            kind: Some(Kind::ListValue(prost_types::ListValue { values })),
        };
        let step = |words: &str| {
            let numbers: Vec<_> = words
                .split(' ')
                .map(|w| number(w.parse().unwrap()))
                .collect();
            let fields = [
                ("after_ms".to_owned(), numbers[0].clone()),
                ("positions".to_owned(), list(numbers[1..].to_vec())),
            ];
            let kind = Some(Kind::StructValue(prost_types::Struct {
                fields: fields.into(),
            }));
            prost_types::Value { kind }
        };
        let steps = steps.split_terminator(';').map(step).collect();
        let mut fields = std::collections::BTreeMap::from([("steps".to_owned(), list(steps))]);
        fields.extend(rounds.map(|rounds| ("rounds".to_owned(), number(rounds))));
        StartInfo {
            settings: Some(prost_types::Struct { fields }),
            ..StartInfo::default()
        }
    }

    #[test]
    fn a_script_comes_from_the_settings() {
        let read = |steps, rounds| Script::from_settings(&settings(steps, rounds));
        let two: [(i64, &[f64]); 2] = [(400, &[1.0, 2.5]), (50, &[0.0, 1.0])];
        assert_eq!(read("400 1 2.5;50 0 1", None).unwrap(), script(1, &two));
        let none = read("400 1 2.5;50 0 1", Some(0.0));
        assert_eq!(none.unwrap(), script(0, &two));
        for (steps, rounds, named) in [
            ("", None, "steps"),
            ("0 1", None, "steps"),
            ("-1 1", None, "steps"),
            ("400 1", Some(0.5), "rounds"),
            ("400 1", Some(-1.0), "rounds"),
        ] {
            let refused = read(steps, rounds);
            assert!(
                matches!(refused, Err(ArmError::Setting(name, _)) if name == named),
                "{steps:?} {rounds:?}: {refused:?}"
            );
        }
    }

    #[test]
    fn a_script_that_the_arm_cannot_do_says_which_step() {
        let arm = Arm::at_rest(0);
        let far = [0.9, -0.8, 1.8, 0.06];
        let cases: [(usize, Steps, Option<&str>); 7] = [
            (1, &[(200, &THERE), (200, &START)], None),
            (1, &[(200, &THERE), (200, &THERE[..3])], Some("step 2")),
            (1, &[(200, &[0.0, 2.0, 0.0, 0.0])], Some("step 1: shoulder")),
            (1, &[(400, &THERE), (100, &far)], Some("step 2: base")),
            (1, &[(200, &far), (900, &START)], None),
            (2, &[(200, &far), (900, &START)], Some("step 1: base")),
            (0, &[(450, &far), (900, &START)], None),
        ];
        for (rounds, steps, problem) in cases {
            let said = script(rounds, steps).problem(arm.values());
            let begins = |said: &str| problem.is_some_and(|with| said.starts_with(with));
            assert_eq!(said.is_none(), problem.is_none(), "{steps:?}: {said:?}");
            assert!(said.is_none_or(|said| begins(&said)), "{steps:?}");
        }
    }

    /// Runs the script on an arm that gets each piece so late, with nothing between the two for a while.
    /// Returns where it was in the end, and how many targets there were.
    fn run(script: &Script, late_ms: i64, gap: std::ops::Range<i64>) -> (Vec<f64>, u64) {
        let mut arm = Arm::at_rest(0);
        assert!(arm.enable());
        let output = crate::arm::Output {
            repeat_key: "move".to_owned(),
            sending: 1,
        };
        arm.open(output.clone()).unwrap();
        let state = arm.state();
        let mut moving = Moving {
            key: "move".to_owned(),
            max_ahead: 100,
            sent: 0,
            reached: 0,
            at_ns: 0,
            left_ns: approach(script, &state, arm.values()),
            at: state.positions,
            step: 0,
            whole: false,
        };
        let mut on_the_way = VecDeque::new();
        for now in (0..20_000).step_by(10) {
            if !gap.contains(&now)
                && let Some(piece) = moving.next(script, now * MS)
            {
                on_the_way.push_back((now + late_ms, piece.piece.unwrap()));
            }
            arm.look(now * MS);
            while let Some((_, piece)) = on_the_way.pop_front_if(|(at, _)| *at <= now) {
                let targets = Targets::decode(piece.data).unwrap().targets;
                arm.take(&output, targets, piece.last).unwrap();
            }
            for told in arm.told() {
                match told {
                    crate::arm::Told::Reached(_, position) => moving.reached = position,
                    crate::arm::Told::Done(_, position) => {
                        return (arm.state().positions, position);
                    }
                    starved => panic!("{starved:?}"),
                }
            }
        }
        panic!("it did not end: {moving:?}");
    }

    #[test]
    fn the_arm_takes_every_target_though_they_come_late_or_not_for_a_while() {
        let fast: [(i64, &[f64]); 3] = [(200, &THERE), (200, &START), (950, &THERE)];
        for (late_ms, gap) in [(0, 0..0), (190, 0..0), (0, 700..1190), (150, 700..1000)] {
            let gaps = u64::from(!gap.is_empty());
            let (end, targets) = run(&script(2, &fast), late_ms, gap);
            assert_eq!(end, THERE);
            // It stands still before it begins, and after a gap.
            let rounds = 4 + 2 + 10 + 2 + 2 + 10;
            assert!(
                (rounds + 1..=rounds + 1 + gaps).contains(&targets),
                "{targets}"
            );
        }
    }
}
