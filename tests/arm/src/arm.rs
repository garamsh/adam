//! The simulated arm. It is told the time and does nothing between two looks at it, so whoever holds it
//! looks often, also when no core is there.

use std::collections::VecDeque;
use std::time::Duration;

use crate::kind::{Joint, MoveFailure, MoveFailureReason, Phase, State, Target, Unit, Values};

/// Longest time without a fresh command while it is enabled.
pub const WATCHDOG: Duration = Duration::from_millis(500);
/// How far ahead the time of a target may be.
pub const HORIZON: Duration = Duration::from_millis(1000);
/// Most targets that it takes ahead.
pub const MAX_AHEAD: u64 = 100;
/// What comes on top of the times above until it is safe: how late whoever holds it may look.
const LOOKED_AT_WITHIN: Duration = Duration::from_millis(150);
/// How much faster than its joints a target may ask for, so that rounding refuses none.
pub(crate) const ROUNDING: f64 = 1.000_001;

/// Which move, as the core names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    /// The key of the action.
    pub repeat_key: String,
    /// Which sending of it.
    pub sending: u32,
}

/// What is to be told of a move.
#[derive(Debug, PartialEq, Eq)]
pub enum Told {
    /// This many of its targets are behind it.
    Reached(Output, u64),
    /// It was followed to its end.
    Done(Output, u64),
    /// Nothing came for too long.
    Starved(Output, u64),
}

/// A move that failed.
#[derive(Clone, Debug, PartialEq)]
pub struct Failed {
    /// How many of its targets are behind the arm.
    pub position: u64,
    /// Why.
    pub failure: MoveFailure,
}

#[derive(Debug)]
struct Moving {
    /// None when whoever asked for it is gone.
    output: Option<Output>,
    /// What has come and is not reached yet, with times on the arm's clock.
    targets: VecDeque<Target>,
    reached: u64,
    /// The last target has come.
    whole: bool,
}

/// An arm. Its times are nanoseconds on a clock of its own that never goes back.
#[derive(Debug)]
pub struct Arm {
    values: Values,
    positions: Vec<f64>,
    phase: Phase,
    /// It goes to its safe state when the move is over.
    lost: bool,
    moving: Option<Moving>,
    /// The time of the last look.
    now_ns: i64,
    /// When it ran out of what it was told to do.
    fresh_ns: i64,
    told: Vec<Told>,
    /// Where it became safe, until this is asked for.
    rested: Option<State>,
}

fn joint(name: &str, unit: Unit, range: [f64; 2], max_speed: f64, rest: Option<f64>) -> Joint {
    Joint {
        name: name.to_owned(),
        unit: unit.into(),
        min: range[0],
        max: range[1],
        max_speed,
        rest,
    }
}

fn nanoseconds(time: Duration) -> i64 {
    i64::try_from(time.as_nanos()).unwrap_or(i64::MAX)
}

fn milliseconds(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

fn seconds(nanoseconds: i64) -> f64 {
    nanoseconds as f64 / 1e9
}

/// What the arm says of itself.
pub fn values() -> Values {
    let joints = vec![
        joint("base", Unit::Radian, [-3.0, 3.0], 2.0, None),
        joint("shoulder", Unit::Radian, [-1.5, 1.5], 2.0, Some(-1.2)),
        joint("elbow", Unit::Radian, [0.0, 2.4], 2.0, Some(2.2)),
        joint("grip", Unit::Metre, [0.0, 0.08], 0.2, None),
    ];
    let to_rest = |joint: &Joint| {
        let rest = joint.rest?;
        Some((rest - joint.min).max(joint.max - rest) / joint.max_speed)
    };
    let settling = joints.iter().filter_map(to_rest).fold(0.0, f64::max);
    let within = HORIZON + WATCHDOG + Duration::from_secs_f64(settling) + LOOKED_AT_WITHIN;
    Values {
        joints,
        horizon_ms: milliseconds(HORIZON),
        safe_within_ms: milliseconds(within),
    }
}

impl Arm {
    /// In its safe state, with each joint that has no rest in the middle of its range.
    pub fn at_rest(now_ns: i64) -> Self {
        let values = values();
        let positions = values.joints.iter();
        let positions = positions.map(|j| j.rest.unwrap_or(f64::midpoint(j.min, j.max)));
        Self {
            positions: positions.collect(),
            values,
            phase: Phase::Safe,
            lost: false,
            moving: None,
            now_ns,
            fresh_ns: now_ns,
            told: Vec::new(),
            rested: None,
        }
    }

    /// What it says of itself.
    pub fn values(&self) -> &Values {
        &self.values
    }

    /// Where it is.
    pub fn state(&self) -> State {
        let phase = if self.lost {
            Phase::Settling
        } else {
            self.phase
        };
        State {
            positions: self.positions.clone(),
            phase: phase.into(),
        }
    }

    /// What is to be told of its moves since this was asked last.
    pub fn told(&mut self) -> Vec<Told> {
        std::mem::take(&mut self.told)
    }

    /// The safe state that it came to since this was asked last. It may be enabled again by now.
    pub fn rested(&mut self) -> Option<State> {
        self.rested.take()
    }

    /// Lets it move, and says whether it may.
    pub fn enable(&mut self) -> bool {
        if self.lost || self.phase == Phase::Settling {
            return false;
        }
        self.phase = Phase::Enabled;
        self.fresh_ns = self.now_ns;
        true
    }

    /// Begins a move.
    pub fn open(&mut self, output: Output) -> Result<(), MoveFailure> {
        if self.phase != Phase::Enabled || self.lost {
            return Err(failure(MoveFailureReason::NotEnabled, None));
        }
        if self.moving.is_some() {
            return Err(failure(MoveFailureReason::Busy, None));
        }
        self.fresh_ns = self.now_ns;
        self.moving = Some(Moving {
            output: Some(output),
            targets: VecDeque::new(),
            reached: 0,
            whole: false,
        });
        Ok(())
    }

    /// Takes all of these targets, or ends the move. Of a move that is over it takes nothing.
    pub fn take(
        &mut self,
        output: &Output,
        targets: Vec<Target>,
        last: bool,
    ) -> Result<(), Failed> {
        let Some(moving) = self.moving.as_ref().filter(|m| m.is(output)) else {
            return Ok(());
        };
        if let Err(failure) = self.check(moving, &targets) {
            let position = self.stop(output).unwrap_or_default();
            return Err(Failed { position, failure });
        }
        if let Some(moving) = &mut self.moving {
            moving.targets.extend(targets);
            moving.whole = last;
        }
        Ok(())
    }

    fn check(&self, moving: &Moving, targets: &[Target]) -> Result<(), MoveFailure> {
        let mut at_ns = self.now_ns;
        let mut positions = &self.positions;
        if let Some(before) = moving.targets.back() {
            at_ns = before.at_ns;
            positions = &before.positions;
        }
        for target in targets {
            let joints = &self.values.joints;
            if target.positions.len() != joints.len() {
                return Err(failure(MoveFailureReason::Joints, None));
            }
            let time = target.at_ns.saturating_sub(at_ns);
            if time <= 0 {
                return Err(failure(MoveFailureReason::Late, None));
            }
            if target.at_ns.saturating_sub(self.now_ns) > nanoseconds(HORIZON) {
                return Err(failure(MoveFailureReason::TooFarAhead, None));
            }
            for (joint, (&to, &from)) in joints.iter().zip(target.positions.iter().zip(positions)) {
                if !(joint.min..=joint.max).contains(&to) {
                    return Err(failure(MoveFailureReason::OutOfRange, Some(joint)));
                }
                if (to - from).abs() > joint.max_speed * seconds(time) * ROUNDING {
                    return Err(failure(MoveFailureReason::TooFast, Some(joint)));
                }
            }
            at_ns = target.at_ns;
            positions = &target.positions;
        }
        Ok(())
    }

    /// Ends a move where the arm is, and says how many of its targets are behind it. None when it is
    /// over already.
    pub fn stop(&mut self, output: &Output) -> Option<u64> {
        let moving = self.moving.take_if(|moving| moving.is(output))?;
        self.fresh_ns = self.now_ns;
        // Its end says how far it came, and nothing may be told of it after that.
        self.told
            .retain(|told| !matches!(told, Told::Reached(of, _) if of == output));
        Some(moving.reached)
    }

    /// The brain is gone. A move whose last target has come is followed to its end first.
    pub fn lose(&mut self) {
        if self.phase != Phase::Enabled {
            return;
        }
        if self.moving.as_ref().is_some_and(|moving| moving.whole) {
            self.lost = true;
        } else {
            self.settle();
        }
    }

    /// The core is gone, or the link to it: as after [`Arm::lose`], and nobody is told of a move.
    pub fn lose_core(&mut self) {
        self.lose();
        self.told.clear();
        if let Some(moving) = &mut self.moving {
            moving.output = None;
        }
    }

    /// Goes to its safe state at once.
    pub fn settle(&mut self) {
        self.moving = None;
        self.lost = false;
        if self.phase == Phase::Enabled {
            self.phase = Phase::Settling;
        }
    }

    /// Does what the time until now has room for. A time before the last look is that of the last look.
    pub fn look(&mut self, now_ns: i64) {
        let reached = self.reached();
        while self.now_ns < now_ns {
            match self.phase {
                Phase::Enabled => self.follow(now_ns),
                Phase::Settling => self.rest(now_ns),
                Phase::Safe | Phase::Unspecified => self.now_ns = now_ns,
            }
        }
        if let Some(moving) = &self.moving
            && let Some(output) = &moving.output
            && reached.is_some_and(|before| before < moving.reached)
        {
            let told = Told::Reached(output.clone(), moving.reached);
            self.told.push(told);
        }
    }

    fn reached(&self) -> Option<u64> {
        self.moving.as_ref().map(|moving| moving.reached)
    }

    /// Goes to the next target, at most until now.
    fn follow(&mut self, now_ns: i64) {
        let Some(moving) = &mut self.moving else {
            return self.wait(now_ns);
        };
        let Some(target) = moving.targets.front() else {
            if !moving.whole {
                return self.wait(now_ns);
            }
            let reached = moving.reached;
            self.end(|output| Told::Done(output, reached));
            self.fresh_ns = self.now_ns;
            if self.lost {
                self.settle();
            }
            return;
        };
        if target.at_ns <= now_ns {
            self.now_ns = target.at_ns;
            self.fresh_ns = target.at_ns;
            self.positions.clone_from(&target.positions);
            moving.targets.pop_front();
            moving.reached += 1;
            return;
        }
        let part = seconds(now_ns - self.now_ns) / seconds(target.at_ns - self.now_ns);
        for (position, to) in self.positions.iter_mut().zip(&target.positions) {
            *position += (to - *position) * part;
        }
        self.now_ns = now_ns;
    }

    /// Holds its position, until the watchdog ends that.
    fn wait(&mut self, now_ns: i64) {
        let until_ns = self.fresh_ns.saturating_add(nanoseconds(WATCHDOG));
        if now_ns < until_ns {
            self.now_ns = now_ns;
            return;
        }
        self.now_ns = until_ns;
        let reached = self.reached().unwrap_or(0);
        self.end(|output| Told::Starved(output, reached));
        self.settle();
    }

    fn end(&mut self, told: impl FnOnce(Output) -> Told) {
        let output = self.moving.take().and_then(|moving| moving.output);
        self.told.extend(output.map(told));
    }

    fn rest(&mut self, now_ns: i64) {
        let time = seconds(now_ns - self.now_ns);
        self.now_ns = now_ns;
        let mut there = true;
        for (joint, position) in self.values.joints.iter().zip(&mut self.positions) {
            let Some(rest) = joint.rest else {
                continue;
            };
            let step = joint.max_speed * time;
            if (rest - *position).abs() <= step {
                *position = rest;
            } else {
                *position += step.copysign(rest - *position);
                there = false;
            }
        }
        if there {
            self.phase = Phase::Safe;
            self.rested = Some(self.state());
        }
    }
}

impl Moving {
    fn is(&self, output: &Output) -> bool {
        self.output.as_ref() == Some(output)
    }
}

fn failure(reason: MoveFailureReason, joint: Option<&Joint>) -> MoveFailure {
    MoveFailure {
        reason: reason.into(),
        joint: joint.map(|joint| joint.name.clone()).unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;
    const START: [f64; 4] = [0.0, -1.2, 2.2, 0.04];
    const THERE: [f64; 4] = [0.4, -0.8, 1.8, 0.06];

    fn output(repeat_key: &str) -> Output {
        Output {
            repeat_key: repeat_key.to_owned(),
            sending: 1,
        }
    }

    fn target(at_ms: i64, positions: [f64; 4]) -> Target {
        Target {
            at_ns: at_ms * MS,
            positions: positions.to_vec(),
        }
    }

    /// An arm with the move `a` open at 0.
    fn moving() -> Arm {
        let mut arm = Arm::at_rest(0);
        assert!(arm.enable());
        arm.open(output("a")).unwrap();
        arm
    }

    fn phase(arm: &Arm) -> Phase {
        arm.state().phase()
    }

    fn near(arm: &Arm, positions: [f64; 4]) -> bool {
        let here = arm.state().positions;
        here.iter()
            .zip(positions)
            .all(|(here, there)| (here - there).abs() < 1e-9)
    }

    /// Looks at the arm each millisecond and says when it was safe first.
    fn safe_at(arm: &mut Arm, from_ms: i64) -> i64 {
        let found = (from_ms..from_ms + 60_000).find(|at| {
            arm.look(at * MS);
            phase(arm) == Phase::Safe
        });
        found.unwrap()
    }

    #[test]
    fn it_is_at_each_target_at_its_time_and_goes_there_at_one_speed() {
        let mut arm = moving();
        let targets = vec![target(400, THERE), target(800, START)];
        arm.take(&output("a"), targets, true).unwrap();
        arm.look(100 * MS);
        assert!(near(&arm, [0.1, -1.1, 2.1, 0.045]), "{:?}", arm.state());
        arm.look(300 * MS);
        assert!(near(&arm, [0.3, -0.9, 1.9, 0.055]), "{:?}", arm.state());
        arm.look(400 * MS);
        assert!(near(&arm, THERE));
        assert_eq!(arm.told(), [Told::Reached(output("a"), 1)]);
        arm.look(900 * MS);
        assert!(near(&arm, START));
        assert_eq!(arm.told(), [Told::Done(output("a"), 2)]);
        assert_eq!(phase(&arm), Phase::Enabled);
    }

    #[test]
    fn a_target_that_is_refused_ends_the_move_and_nothing_of_its_piece_is_done() {
        use MoveFailureReason as R;
        let good = target(400, THERE);
        let [mut high, mut unknown] = [THERE, THERE];
        high[0] = 3.1;
        unknown[3] = f64::NAN;
        let mut short = target(600, THERE);
        short.positions.pop();
        let cases = [
            (R::Late, "", target(100, THERE)),
            (R::Late, "", target(400, THERE)),
            (R::TooFarAhead, "", target(1101, THERE)),
            (R::OutOfRange, "base", target(600, high)),
            (R::OutOfRange, "grip", target(600, unknown)),
            (R::TooFast, "base", target(500, START)),
            (R::Joints, "", short),
        ];
        for (reason, joint, bad) in cases {
            let mut arm = moving();
            arm.look(100 * MS);
            let refused = arm.take(&output("a"), vec![good.clone(), bad.clone()], false);
            let failure = failure(reason, None);
            let failed = Failed {
                position: 0,
                failure: MoveFailure {
                    joint: joint.to_owned(),
                    ..failure
                },
            };
            assert_eq!(refused, Err(failed), "{bad:?}");
            arm.look(550 * MS);
            assert!(near(&arm, START), "{bad:?} moved it");
            // It takes the good one alone.
            arm.open(output("b")).unwrap();
            let good = target(950, THERE);
            assert_eq!(arm.take(&output("b"), vec![good], false), Ok(()));
        }
    }

    #[test]
    fn a_target_in_the_past_is_late_after_a_pause_too() {
        let mut arm = moving();
        let first = vec![target(400, THERE)];
        arm.take(&output("a"), first, false).unwrap();
        arm.look(600 * MS);
        let late = arm.take(&output("a"), vec![target(599, THERE)], false);
        let failed = late.unwrap_err();
        assert_eq!(failed.position, 1);
        assert_eq!(failed.failure.reason(), MoveFailureReason::Late);
    }

    #[test]
    fn a_stop_leaves_it_where_it_is_and_enabled() {
        let mut arm = moving();
        let targets = vec![target(100, START), target(500, THERE)];
        arm.take(&output("a"), targets, false).unwrap();
        arm.look(300 * MS);
        assert_eq!(arm.stop(&output("b")), None, "another move");
        assert_eq!(arm.stop(&output("a")), Some(1));
        assert_eq!(arm.stop(&output("a")), None);
        assert_eq!(arm.told(), [], "after the end");
        arm.look(700 * MS);
        assert!(near(&arm, [0.2, -1.0, 2.0, 0.05]), "{:?}", arm.state());
        assert_eq!(phase(&arm), Phase::Enabled);
        let targets = vec![target(1000, THERE)];
        assert_eq!(arm.take(&output("a"), targets, true), Ok(()));
        arm.look(750 * MS);
        assert!(near(&arm, [0.2, -1.0, 2.0, 0.05]), "it is over");
    }

    #[test]
    fn nothing_for_too_long_brings_it_to_its_safe_state_and_it_has_to_be_enabled_again() {
        let mut arm = moving();
        let targets = vec![target(400, THERE)];
        arm.take(&output("a"), targets, false).unwrap();
        arm.look(899 * MS);
        assert_eq!(phase(&arm), Phase::Enabled);
        assert!(near(&arm, THERE));
        arm.told();
        arm.look(900 * MS);
        assert_eq!(phase(&arm), Phase::Settling);
        assert_eq!(arm.told(), [Told::Starved(output("a"), 1)]);
        assert!(!arm.enable(), "on its way");
        safe_at(&mut arm, 900);
        // The base and the grip have no rest.
        assert!(near(&arm, [0.4, -1.2, 2.2, 0.06]), "{:?}", arm.state());
        let refused = arm.open(output("b")).unwrap_err();
        assert_eq!(refused.reason(), MoveFailureReason::NotEnabled);
        assert!(arm.enable());
        assert_eq!(arm.open(output("b")), Ok(()));
    }

    #[test]
    fn an_enabled_arm_that_nobody_moves_goes_safe_too() {
        let mut arm = Arm::at_rest(0);
        arm.look(10_000 * MS);
        assert!(arm.enable());
        arm.look(10_499 * MS);
        assert_eq!(phase(&arm), Phase::Enabled);
        arm.look(10_600 * MS);
        assert_eq!(phase(&arm), Phase::Safe);
    }

    #[test]
    fn a_loss_in_the_middle_of_a_move_stops_it_at_once() {
        let mut arm = moving();
        let targets = vec![target(400, THERE), target(900, THERE)];
        arm.take(&output("a"), targets, false).unwrap();
        arm.look(200 * MS);
        arm.lose();
        assert_eq!(phase(&arm), Phase::Settling);
        let safe = safe_at(&mut arm, 200);
        assert!((300..=301).contains(&safe), "0.2 rad at 2 rad/s: {safe}");
        assert!(near(&arm, [0.2, -1.2, 2.2, 0.05]), "{:?}", arm.state());
    }

    #[test]
    fn a_whole_move_is_followed_to_its_end_after_a_loss_and_a_halt_ends_it() {
        for halted in [false, true] {
            let mut arm = moving();
            let targets = vec![target(400, THERE), target(900, THERE)];
            arm.take(&output("a"), targets, true).unwrap();
            arm.look(200 * MS);
            arm.lose();
            assert!(!arm.enable(), "it is lost");
            if halted {
                arm.settle();
                assert!(safe_at(&mut arm, 200) <= 301);
                assert_eq!(arm.told(), []);
            } else {
                let safe = safe_at(&mut arm, 200);
                assert!(
                    (1100..=1101).contains(&safe),
                    "0.4 rad after 900 ms: {safe}"
                );
                assert_eq!(arm.told().last(), Some(&Told::Done(output("a"), 2)));
            }
        }
    }

    #[test]
    fn nobody_is_told_of_a_move_whose_core_is_gone() {
        let mut arm = moving();
        let targets = vec![target(100, START), target(900, THERE)];
        arm.take(&output("a"), targets, true).unwrap();
        arm.look(200 * MS);
        arm.lose_core();
        assert_eq!(arm.stop(&output("a")), None, "the key is of a run before");
        arm.look(2000 * MS);
        assert_eq!(arm.told(), []);
        assert_eq!(phase(&arm), Phase::Safe);
    }

    /// The worst that the kind lets come together: the farthest a target may be, then the watchdog, then
    /// the longest way to rest.
    #[test]
    fn it_is_safe_within_the_time_it_says() {
        let mut arm = Arm::at_rest(0);
        assert!(arm.enable());
        arm.open(output("a")).unwrap();
        let mut at = START;
        let mut now = 0;
        while at[1] < 1.5 {
            at[1] = f64::min(at[1] + 0.2, 1.5);
            at[2] = f64::max(at[2] - 0.2, 0.0);
            arm.look(now * MS);
            now += 100;
            arm.take(&output("a"), vec![target(now, at)], false)
                .unwrap();
        }
        arm.look(now * MS);
        let last = target(now + 1000, at);
        arm.take(&output("a"), vec![last], false).unwrap();
        // The brain, or the link to it, is gone here and nobody says so.
        let safe = safe_at(&mut arm, now);
        let within = i64::from(arm.values().safe_within_ms);
        assert!(safe - now <= within, "{} of {within} ms", safe - now);
        assert!(safe - now > within - 300, "it says more than it needs");
    }

    #[test]
    fn it_goes_the_same_way_however_often_it_is_looked_at() {
        let ends = [1, 8, 40].map(|every| {
            let mut arm = moving();
            let targets = vec![target(400, THERE), target(600, THERE)];
            arm.take(&output("a"), targets, false).unwrap();
            for at in (0..=1160).step_by(every) {
                arm.look(at * MS);
            }
            arm.state()
        });
        for end in &ends {
            assert_eq!(end.phase(), Phase::Settling);
            let same = end.positions.iter().zip(&ends[0].positions);
            for (one, other) in same {
                assert!((one - other).abs() < 1e-9, "{ends:?}");
            }
        }
    }
}
