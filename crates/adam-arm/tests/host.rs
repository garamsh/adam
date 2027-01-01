//! The arm against a core that the test plays by hand: what it does not take does not move it.
#![cfg(test)]

use std::error::Error;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::time::Duration;

use adam_arm::host::{self, Held};
use adam_arm::kind::{Enable, Move, MoveFailure, MoveFailureReason, Phase, Target, Targets};
use adam_arm::package;
use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome, Piece};
use adam_contract::plugin::v1alpha1::{
    Act, CancelSending, CoreToPlugin, Envelope, Halt, HaltToCore, HaltToPlugin, PluginToCore,
    Release, TakePiece, UnitRegistered, Welcome, action_report::Report, core_to_plugin,
    halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_sdk::channel::{Receiver, Sender, channel};
use adam_sdk::session::{Clock, Session};
use prost::Message;
use tokio::net::UnixStream;
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep, timeout};

type Tried<T = ()> = Result<T, Box<dyn Error>>;

const DEVICE: u64 = 7;
const MS: i64 = 1_000_000;
const START: [f64; 4] = [0.0, -1.2, 2.2, 0.04];
const NEAR: [f64; 4] = [0.2, -1.0, 2.0, 0.05];
/// The longest that a test waits for what has to come.
const LONG: Duration = Duration::from_secs(20);

struct Core {
    out: Sender<CoreToPlugin>,
    from: Receiver<PluginToCore>,
    halt_out: Sender<HaltToPlugin>,
    halt_from: Receiver<HaltToCore>,
    epoch: u64,
    clock: Clock,
    held: Arc<Held>,
    serving: JoinHandle<()>,
}

/// A core that an arm at rest is registered with.
async fn attached() -> Tried<Core> {
    let (main, core_main) = StdUnixStream::pair()?;
    let (halt, core_halt) = StdUnixStream::pair()?;
    core_main.set_nonblocking(true)?;
    core_halt.set_nonblocking(true)?;
    let (mut out, mut from) = channel(UnixStream::from_std(core_main)?);
    let (halt_out, halt_from) = channel(UnixStream::from_std(core_halt)?);
    let welcome = async {
        let hello: Option<PluginToCore> = from.receive().await?;
        hello.ok_or("it said nothing")?;
        let message = Some(core_to_plugin::Message::Welcome(Welcome {
            run_id: "run".to_owned(),
            now_ns: 1_000_000_000_000,
            ping_every_ms: 2000,
            lost_after_ms: 60_000,
            features: Vec::new(),
        }));
        Tried::Ok(out.send(&CoreToPlugin { message }).await?)
    };
    let opened = Session::open(main, halt, host::hello()?, [package()?]);
    let (welcome, session) = tokio::join!(welcome, opened);
    welcome?;
    let session = session?;
    let clock = session.clock();
    let held = Arc::new(Held::default());
    let serving = tokio::spawn({
        let held = Arc::clone(&held);
        async move {
            // It ends with the core, and the test looks at the arm.
            let _ = host::serve(session, "bench", &held).await;
        }
    });
    let mut core = Core {
        out,
        from,
        halt_out,
        halt_from,
        epoch: 1,
        clock,
        held,
        serving,
    };
    let plugin_to_core::Message::RegisterUnit(unit) = core.hear().await? else {
        return Err("it registered no unit".into());
    };
    assert_eq!(unit.devices[0].name, "bench.arm");
    core.say(core_to_plugin::Message::UnitRegistered(UnitRegistered {
        unit: unit.unit,
        device_numbers: vec![DEVICE],
        epoch: 1,
        slot_readers: 1,
    }))
    .await?;
    Ok(core)
}

impl Core {
    async fn say(&mut self, message: core_to_plugin::Message) -> Tried {
        let message = Some(message);
        Ok(self.out.send(&CoreToPlugin { message }).await?)
    }

    async fn hear(&mut self) -> Tried<plugin_to_core::Message> {
        let message = timeout(LONG, self.from.receive()).await??;
        Ok(message.ok_or("it ended")?.message.ok_or("nothing in it")?)
    }

    async fn act(&mut self, key: &str, r#type: &str, epoch: u64) -> Tried {
        let arguments = match r#type {
            "enable" => Enable {}.encode_to_vec(),
            _ => Move {}.encode_to_vec(),
        };
        let content = ActionContent {
            device: "bench.arm".to_owned(),
            r#type: r#type.to_owned(),
            arguments: arguments.into(),
            observation: 0,
        };
        self.say(core_to_plugin::Message::Act(Act {
            content: content.encode_to_vec().into(),
            envelope: Some(Envelope {
                run_id: "run".to_owned(),
                device_number: DEVICE,
                epoch,
                expires_ns: i64::MAX,
                repeat_key: key.to_owned(),
                sending: 1,
            }),
        }))
        .await
    }

    /// Sends targets, each so many milliseconds from now.
    async fn targets(
        &mut self,
        key: &str,
        position: u64,
        last: bool,
        targets: &[(i64, [f64; 4])],
    ) -> Tried {
        let now = self.clock.now_ns();
        let target = |(after_ms, positions): &(i64, [f64; 4])| Target {
            at_ns: now + after_ms * MS,
            positions: positions.to_vec(),
        };
        let data = Targets {
            targets: targets.iter().map(target).collect(),
        };
        let piece = Piece {
            position,
            next_position: position + targets.len() as u64,
            data: data.encode_to_vec().into(),
            last,
        };
        self.say(core_to_plugin::Message::TakePiece(TakePiece {
            repeat_key: key.to_owned(),
            sending: 1,
            piece: Some(piece),
        }))
        .await
    }

    /// Waits for a report on an action. No other action may have one meanwhile.
    async fn report(&mut self, key: &str) -> Tried<Report> {
        loop {
            if let plugin_to_core::Message::ActionReport(report) = self.hear().await? {
                assert_eq!(report.repeat_key, key, "{report:?}");
                return Ok(report.report.ok_or("an empty report")?);
            }
        }
    }

    /// Waits for the end of an action.
    async fn end(&mut self, key: &str) -> Tried<End> {
        loop {
            match self.report(key).await? {
                Report::Ended(end) => return Ok(end),
                Report::Reached(_) => {}
                other => return Err(format!("no end: {other:?}").into()),
            }
        }
    }

    async fn enabled(&mut self) -> Tried {
        self.act("enable", "enable", self.epoch).await?;
        assert_eq!(self.end("enable").await?.outcome(), Outcome::Done);
        Ok(())
    }

    /// Says on the halt channel what begins the next epoch, and waits for the answer.
    async fn next_epoch(&mut self, message: halt_to_plugin::Message) -> Tried {
        self.epoch += 1;
        let message = Some(message);
        self.halt_out.send(&HaltToPlugin { message }).await?;
        let answer = timeout(LONG, self.halt_from.receive()).await??;
        let Some(halt_to_core::Message::HaltDone(done)) = answer.ok_or("it ended")?.message else {
            return Err("it did not answer".into());
        };
        assert_eq!(done.epoch, self.epoch);
        assert_eq!(done.unconfirmed, []);
        Ok(())
    }

    async fn release(&mut self, handed_over: bool) -> Tried {
        let release = Release {
            device_numbers: vec![DEVICE],
            epoch: self.epoch + 1,
            handed_over,
        };
        self.next_epoch(halt_to_plugin::Message::Release(release))
            .await
    }

    async fn halt(&mut self) -> Tried {
        let epoch = self.epoch + 1;
        self.next_epoch(halt_to_plugin::Message::Halt(Halt { epoch }))
            .await
    }

    fn is_at(&self, positions: [f64; 4]) -> bool {
        let here = self.held.now().state().positions;
        here.iter()
            .zip(positions)
            .all(|(here, there)| (here - there).abs() < 1e-6)
    }

    async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !holds(self) {
            let state = self.held.now().state();
            assert!(start.elapsed() < LONG, "not {what}: {state:?}");
            sleep(Duration::from_millis(2)).await;
        }
    }

    fn phase(&self) -> Phase {
        self.held.now().state().phase()
    }
}

/// What the kind says of an end that is a failure of a move.
fn why(end: &End) -> Tried<(MoveFailureReason, String)> {
    if (end.outcome(), end.reason()) != (Outcome::Failed, EndReason::Kind) {
        return Err(format!("not a failure of the kind: {end:?}").into());
    }
    let failure = MoveFailure::decode(end.detail.clone())?;
    Ok((failure.reason(), failure.joint))
}

#[tokio::test]
async fn a_target_that_is_late_too_far_or_out_of_range_is_refused_and_does_not_move_it() -> Tried {
    use MoveFailureReason as R;
    let [mut low, mut far] = [NEAR, NEAR];
    low[2] = -0.1;
    far[0] = 2.9;
    let cases = [
        (R::Late, "", (-1, NEAR)),
        (R::TooFarAhead, "", (1500, NEAR)),
        (R::OutOfRange, "elbow", (400, low)),
        (R::TooFast, "base", (400, far)),
    ];
    for (reason, joint, target) in cases {
        let mut core = attached().await?;
        core.enabled().await?;
        core.act("bad", "move", 1).await?;
        core.targets("bad", 0, false, &[target]).await?;
        let end = core.end("bad").await?;
        assert_eq!(why(&end)?, (reason, joint.to_owned()));
        assert_eq!(end.position, Some(0));
        sleep(Duration::from_millis(100)).await;
        assert!(core.is_at(START), "{reason:?} moved it");
        // The same arm takes a good one.
        core.act("good", "move", 1).await?;
        core.targets("good", 0, true, &[(200, NEAR)]).await?;
        assert_eq!(core.end("good").await?.outcome(), Outcome::Done);
        assert!(core.is_at(NEAR));
    }
    Ok(())
}

#[tokio::test]
async fn what_comes_in_an_old_epoch_is_refused_and_does_not_move_it() -> Tried {
    for halted in [false, true] {
        let mut core = attached().await?;
        core.enabled().await?;
        core.act("before", "move", 1).await?;
        core.targets("before", 0, false, &[(100, START)]).await?;
        let begun = core.report("before").await?;
        assert!(matches!(begun, Report::Reached(_)), "{begun:?}");
        if halted {
            core.halt().await?;
        } else {
            core.release(false).await?;
        }
        assert_ne!(core.phase(), Phase::Enabled, "it was told so already");
        core.until("safe", |core| core.phase() == Phase::Safe).await;
        let ended = core.end("before").await?;
        assert_eq!(ended.outcome(), Outcome::Cancelled, "{ended:?}");
        // What was on its way when the epoch changed.
        core.targets("before", 1, false, &[(200, NEAR)]).await?;
        core.act("enable-late", "enable", 1).await?;
        core.act("late", "move", 1).await?;
        core.targets("late", 0, false, &[(200, NEAR)]).await?;
        for key in ["enable-late", "late"] {
            let refused = match core.report(key).await? {
                Report::NotStarted(_) => !halted,
                Report::Ended(end) => halted && end.reason() == EndReason::Halt,
                _ => false,
            };
            assert!(refused, "{key}");
        }
        sleep(Duration::from_millis(300)).await;
        assert_eq!(core.phase(), Phase::Safe);
        assert!(core.is_at(START));
        // The same in the present epoch goes.
        core.enabled().await?;
        core.act("now", "move", core.epoch).await?;
        core.targets("now", 0, true, &[(200, NEAR)]).await?;
        assert_eq!(core.end("now").await?.outcome(), Outcome::Done);
        assert!(core.is_at(NEAR));
    }
    Ok(())
}

#[tokio::test]
async fn an_arm_that_nobody_enabled_and_one_that_moves_take_no_move() -> Tried {
    let mut core = attached().await?;
    core.act("early", "move", 1).await?;
    let end = core.end("early").await?;
    assert_eq!(why(&end)?.0, MoveFailureReason::NotEnabled);
    core.enabled().await?;
    core.act("first", "move", 1).await?;
    core.act("second", "move", 1).await?;
    let end = core.end("second").await?;
    assert_eq!(why(&end)?.0, MoveFailureReason::Busy);
    core.targets("first", 0, true, &[(200, NEAR)]).await?;
    assert_eq!(core.end("first").await?.outcome(), Outcome::Done);
    Ok(())
}

#[tokio::test]
async fn a_cancel_stops_it_where_it_is_and_the_next_move_goes_on_from_there() -> Tried {
    let mut core = attached().await?;
    core.enabled().await?;
    core.act("one", "move", 1).await?;
    core.targets("one", 0, false, &[(50, START), (600, NEAR)])
        .await?;
    core.until("under way", |core| !core.is_at(START)).await;
    core.say(core_to_plugin::Message::CancelSending(CancelSending {
        repeat_key: "one".to_owned(),
        sending: 1,
        ..CancelSending::default()
    }))
    .await?;
    let end = core.end("one").await?;
    assert_eq!((end.outcome(), end.position), (Outcome::Cancelled, Some(1)));
    let there = core.held.now().state();
    assert_eq!(there.phase(), Phase::Enabled);
    assert!(!core.is_at(NEAR));
    sleep(Duration::from_millis(50)).await;
    assert_eq!(core.held.now().state(), there);
    core.act("two", "move", 1).await?;
    core.targets("two", 0, true, &[(400, NEAR)]).await?;
    assert_eq!(core.end("two").await?.outcome(), Outcome::Done);
    Ok(())
}

/// Its brain is gone, so the core lets the device go. What the arm has whole is the brain's last word.
#[tokio::test]
async fn a_move_that_it_has_whole_goes_to_its_end_unless_the_body_is_halted() -> Tried {
    for halted in [false, true] {
        let mut core = attached().await?;
        core.enabled().await?;
        core.act("whole", "move", 1).await?;
        let targets = [(300, NEAR), (600, START), (900, NEAR)];
        core.targets("whole", 0, true, &targets).await?;
        core.until("under way", |core| !core.is_at(START)).await;
        if halted {
            core.halt().await?;
        } else {
            core.release(false).await?;
        }
        core.until("safe", |core| core.phase() == Phase::Safe).await;
        // The base has no rest, so it is where the move left it.
        let base = core.held.now().state().positions[0];
        assert_eq!((base - NEAR[0]).abs() < 1e-6, !halted, "at {base}");
    }
    Ok(())
}

#[tokio::test]
async fn it_goes_to_its_safe_state_when_the_core_is_gone_or_says_nothing_more() -> Tried {
    for silent in [false, true] {
        let mut core = attached().await?;
        core.enabled().await?;
        core.act("one", "move", 1).await?;
        core.targets("one", 0, false, &[(100, START), (900, NEAR)])
            .await?;
        core.until("under way", |core| !core.is_at(START)).await;
        let within = core.held.now().values().safe_within_ms;
        let cut = Instant::now();
        let held = Arc::clone(&core.held);
        // What is dropped closes both links. What is kept answers nothing.
        let kept = silent.then_some(core);
        while held.now().state().phase() != Phase::Safe {
            assert!(cut.elapsed() < Duration::from_millis(u64::from(within)));
            sleep(Duration::from_millis(2)).await;
        }
        // Only silence leaves it time for the targets that it has.
        let base = held.now().state().positions[0];
        assert_eq!((base - NEAR[0]).abs() < 1e-6, silent, "at {base}");
        if let Some(core) = kept {
            assert!(!core.serving.is_finished(), "it lost the core");
        }
    }
    Ok(())
}

/// A brain may be back so soon that the look that finds the arm safe enables it too.
#[tokio::test]
async fn the_log_has_a_safe_state_that_ends_before_the_next_look_at_the_arm() -> Tried {
    let log = std::env::temp_dir().join(format!("adam-arm-{}.log", std::process::id()));
    let held = Arc::new(Held::default());
    let keeping = tokio::spawn({
        let (held, log) = (Arc::clone(&held), log.clone());
        async move { held.keep(log).await }
    });
    let phases = async |lines: usize| -> Tried<Vec<String>> {
        let start = Instant::now();
        loop {
            let written = std::fs::read_to_string(&log).unwrap_or_default();
            let phases: Vec<_> = written
                .lines()
                .filter_map(|line| line.split(' ').nth(1).map(str::to_owned))
                .collect();
            if phases.len() >= lines {
                return Ok(phases);
            }
            if start.elapsed() >= LONG {
                return Err(format!("not {lines} lines: {phases:?}").into());
            }
            sleep(Duration::from_millis(2)).await;
        }
    };
    phases(1).await?;
    assert!(held.now().enable());
    phases(2).await?;
    // Nothing is awaited from here to the second enable, so the log's task does not look between.
    held.now().settle();
    // Time has to pass for the next look to bring the arm to rest, where it is already.
    std::thread::sleep(Duration::from_millis(1));
    assert!(held.now().enable(), "it is safe by now");
    let written = phases(4).await?;
    assert_eq!(written[..4], ["safe", "enabled", "safe", "enabled"]);
    keeping.abort();
    std::fs::remove_file(&log)?;
    Ok(())
}
