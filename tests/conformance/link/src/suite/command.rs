//! The checks of the kind `command`, as a core that has a part's `command` device.

use std::fs;
use std::path::Path;
use std::time::Duration;

use adam_kinds::command::{
    KIND, Signal, SignalFailure, SignalFailureReason, Start, StartEnd, StartFailure,
    StartFailureReason, action, start_end::How,
};
use adam_link::report::What;
use adam_link::stop::What as Stops;
use adam_link::{Act, Ended, Key, Outcome as Ends, Settle, StopAll, StopRelease, Why};
use prost::Message as _;

use super::brain::{Brain, ORIGIN, key};
use crate::check::{Failure, Outcome, ensure};
use crate::part::Part;

/// One rule of the kind.
pub type Check = crate::check::Check<Part>;

/// All of them.
pub const CHECKS: [Check; 25] = [
    Check {
        name: "a command runs and tells its output and its end",
        run: output_and_end,
    },
    Check {
        name: "a command that fails is done, with its status",
        run: status,
    },
    Check {
        name: "a command starts in its folder with its environment",
        run: folder_and_environment,
    },
    Check {
        name: "a folder that is not there is a failure",
        run: no_folder,
    },
    Check {
        name: "a signal reaches the command and all it started",
        run: signal_reaches_all,
    },
    Check {
        name: "a signal that is none, or for nothing, fails",
        run: signal_fails,
    },
    Check {
        name: "the same sending twice starts one command",
        run: twice,
    },
    Check {
        name: "a command outlives the session",
        run: outlives,
    },
    Check {
        name: "a command that ended while nobody listened has its end",
        run: ended_unheard,
    },
    Check {
        name: "what was answered as not started never starts",
        run: never_starts,
    },
    Check {
        name: "the next sending of a key starts",
        run: next_sending,
    },
    Check {
        name: "a stop stops a command, and only that one",
        run: stop_one,
    },
    Check {
        name: "a halt stops every command",
        run: halt,
    },
    Check {
        name: "a halt names a command that has not ended",
        run: halt_unsure,
    },
    Check {
        name: "a halt after a lost session stops what went on",
        run: halt_after_loss,
    },
    Check {
        name: "a release leaves a running command alone",
        run: release,
    },
    Check {
        name: "output is sent again from where it is asked",
        run: again,
    },
    Check {
        name: "a settled key is forgotten",
        run: settled,
    },
    Check {
        name: "what an erased conversation ran ends, and its outputs are gone",
        run: erased,
    },
    Check {
        name: "a long output comes in order, and the end has its first and last bytes",
        run: long_output,
    },
    Check {
        name: "the same sending after the end starts nothing",
        run: twice_after_end,
    },
    Check {
        name: "a stop while the boxes are away stops the command when they are back",
        run: stop_while_away,
    },
    Check {
        name: "an action that may not start leaves nothing",
        run: refused,
    },
    Check {
        name: "the erasure of an unknown conversation is answered",
        run: erase_unknown,
    },
    Check {
        name: "the part ends when its core goes",
        run: core_goes,
    },
];

/// A brain with the number of the `command` device.
fn meet(part: &Part, folder: &Path) -> Result<(Brain, u32), Failure> {
    let brain = Brain::meet(part, folder)?;
    let device = brain.device(KIND.name)?;
    Ok((brain, device))
}

fn run(brain: &mut Brain, device: u32, number: u64, retry: u32, script: &str) -> Outcome {
    let start = Start {
        script: script.to_owned(),
        ..Start::default()
    };
    brain.act(
        number,
        retry,
        (device, action::START),
        start.encode_to_vec(),
    )
}

fn detail(ended: &Ended) -> Result<StartEnd, Failure> {
    Ok(StartEnd::decode(ended.detail.as_slice())?)
}

fn done_with(ended: &Ended, status: i32) -> Outcome {
    ensure(ended.outcome() == Ends::Done, format!("ended {ended:?}"))?;
    let how = detail(ended)?.how;
    ensure(how == Some(How::ExitStatus(status)), format!("how {how:?}"))
}

fn output_and_end(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "printf out; printf err >&2")?;
    brain.running(1)?;
    let ended = brain.end(1)?;
    done_with(&ended, 0)?;
    let end = detail(&ended)?;
    ensure(
        end.output_bytes == 6 && end.head == b"outerr" && end.tail == b"outerr",
        format!("the end says {end:?}"),
    )?;
    brain.gives(1, "outerr")
}

fn status(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "exit 3")?;
    let ended = brain.end(1)?;
    done_with(&ended, 3)
}

fn folder_and_environment(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "mkdir below")?;
    brain.end(1)?;
    let start = Start {
        script: "pwd; printf %s \"$GIVEN\"".to_owned(),
        folder: "below".to_owned(),
        environment: [("GIVEN".to_owned(), "by the brain".to_owned())].into(),
    };
    brain.act(2, 0, (device, action::START), start.encode_to_vec())?;
    done_with(&brain.end(2)?, 0)?;
    brain.gives(2, "/below\nby the brain")
}

fn no_folder(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    let start = Start {
        script: "true".to_owned(),
        folder: "nowhere".to_owned(),
        ..Start::default()
    };
    brain.act(1, 0, (device, action::START), start.encode_to_vec())?;
    let ended = brain.end(1)?;
    ensure(ended.outcome() == Ends::Failed, format!("ended {ended:?}"))?;
    let failure = StartFailure::decode(ended.detail.as_slice())?;
    ensure(
        failure.reason() == StartFailureReason::Folder,
        format!("failed with {failure:?}"),
    )
}

fn signal(brain: &mut Brain, device: u32, number: u64, of: u64, name: &str) -> Outcome {
    let signal = Signal {
        origin: ORIGIN,
        number: of,
        signal: name.to_owned(),
    };
    brain.act(number, 0, (device, action::SIGNAL), signal.encode_to_vec())
}

/// Whether a process of this number runs and is not only waiting to be collected.
fn alive(process: &str) -> bool {
    let stat = fs::read_to_string(format!("/proc/{process}/stat"));
    let state = stat.ok().and_then(|stat| {
        let after = stat.rsplit_once(") ")?.1;
        after.chars().next()
    });
    state.is_some_and(|state| state != 'Z' && state != 'X')
}

/// The number that a script printed on its first line.
fn printed(brain: &mut Brain, number: u64) -> Result<String, Failure> {
    brain.gives(number, "\n")?;
    let given = String::from_utf8_lossy(&brain.given(number)).into_owned();
    Ok(given.lines().next().unwrap_or_default().to_owned())
}

fn signal_reaches_all(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "sleep 60 & echo $!; wait")?;
    let below = printed(&mut brain, 1)?;
    ensure(alive(&below), format!("{below} does not run"))?;
    signal(&mut brain, device, 2, 1, "TERM")?;
    let sent = brain.end(2)?;
    ensure(sent.outcome() == Ends::Done, format!("the signal {sent:?}"))?;
    let ended = brain.end(1)?;
    ensure(ended.outcome() == Ends::Done, format!("ended {ended:?}"))?;
    let how = detail(&ended)?.how;
    ensure(how == Some(How::Signal(15)), format!("how {how:?}"))?;
    brain.listen(Duration::from_millis(200))?;
    ensure(!alive(&below), format!("{below} still runs"))
}

fn signal_fails(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    signal(&mut brain, device, 1, 900, "TERM")?;
    signal(&mut brain, device, 2, 900, "NOSUCH")?;
    for (number, reason) in [
        (1, SignalFailureReason::NotRunning),
        (2, SignalFailureReason::UnknownSignal),
    ] {
        let ended = brain.end(number)?;
        ensure(ended.outcome() == Ends::Failed, format!("ended {ended:?}"))?;
        let failure = SignalFailure::decode(ended.detail.as_slice())?;
        ensure(
            failure.reason() == reason,
            format!("failed with {failure:?}"),
        )?;
    }
    Ok(())
}

/// The lines that commands added to this file of their folder.
fn marks(brain: &Brain) -> usize {
    let marks = fs::read_to_string(brain.launcher.folder().join("marks"));
    marks.map_or(0, |marks| marks.lines().count())
}

const MARKS: &str = "echo ran >> marks; sleep 1";

fn twice(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, MARKS)?;
    run(&mut brain, device, 1, 0, MARKS)?;
    brain.end(1)?;
    brain.listen(Duration::from_millis(500))?;
    // A part that has its commands elsewhere is looked at by its answers alone.
    if brain.launcher.used() {
        ensure(
            marks(&brain) == 1,
            format!("it ran {} times", marks(&brain)),
        )?;
    }
    let ends = brain.reports.iter();
    let ends = ends.filter(|(_, what)| matches!(what, What::Ended(_)));
    ensure(ends.count() == 1, "it ended twice")
}

fn outlives(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "sleep 8; echo late")?;
    brain.running(1)?;
    brain.lose()?;
    brain.goes_on(1)?;
    brain.ask(1, device, 0)?;
    done_with(&brain.end(1)?, 0)?;
    brain.gives(1, "late")
}

fn ended_unheard(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "sleep 1; echo gone")?;
    brain.running(1)?;
    brain.lose_for(Duration::from_secs(1))?;
    brain.ask(1, device, 0)?;
    done_with(&brain.end(1)?, 0)
}

fn not_started(brain: &mut Brain, number: u64) -> Outcome {
    brain.until("NotStarted", |brain| {
        let not = |(of, what): &(u64, What)| *of == number && matches!(what, What::NotStarted(_));
        brain.reports.iter().any(not).then_some(())
    })
}

fn never_starts(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    brain.ask(1, device, 0)?;
    not_started(&mut brain, 1)?;
    run(&mut brain, device, 1, 0, MARKS)?;
    brain.listen(Duration::from_secs(1))?;
    let runs = |(_, what): &(u64, What)| matches!(what, What::Running(_));
    ensure(!brain.reports.iter().any(runs), "it runs")?;
    ensure(marks(&brain) == 0, "it ran")
}

fn next_sending(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    brain.ask(1, device, 0)?;
    not_started(&mut brain, 1)?;
    run(&mut brain, device, 1, 1, "true")?;
    done_with(&brain.end(1)?, 0)
}

const SLEEPS: &str = "echo ready; exec sleep 60";

fn sleeper(brain: &mut Brain, device: u32, number: u64) -> Outcome {
    run(brain, device, number, 0, SLEEPS)?;
    brain.gives(number, "ready")
}

fn stopped_by(ended: &Ended, why: Why) -> Outcome {
    ensure(
        ended.outcome() == Ends::Stopped && ended.why() == why,
        format!("ended {ended:?}"),
    )
}

fn stop_one(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    sleeper(&mut brain, device, 1)?;
    sleeper(&mut brain, device, 2)?;
    brain.stop(1)?;
    stopped_by(&brain.end(1)?, Why::Stopped)?;
    brain.listen(Duration::from_millis(500))?;
    brain.goes_on(2)
}

/// Halts, and gives the keys that the answer does not vouch for.
fn halted(brain: &mut Brain) -> Result<Vec<u64>, Failure> {
    brain.epoch += 1;
    let text = "a person said so".to_owned();
    brain.urgent(Stops::Halt(StopAll { text }))?;
    let epoch = brain.epoch;
    brain.until("Stopped", |brain| {
        let answer = brain
            .stopped
            .iter()
            .find(|stopped| stopped.epoch == epoch)?;
        Some(answer.unsure.iter().map(|key| key.number).collect())
    })
}

fn halt(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    sleeper(&mut brain, device, 1)?;
    sleeper(&mut brain, device, 2)?;
    halted(&mut brain)?;
    for number in [1, 2] {
        stopped_by(&brain.end(number)?, Why::Halt)?;
    }
    Ok(())
}

fn halt_unsure(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(
        &mut brain,
        device,
        1,
        0,
        "trap '' TERM; echo ready; sleep 60",
    )?;
    brain.gives(1, "ready")?;
    let unsure = halted(&mut brain)?;
    ensure(unsure == [1], format!("unsure of {unsure:?}"))
}

fn halt_after_loss(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    sleeper(&mut brain, device, 1)?;
    brain.lose()?;
    brain.ask(1, device, 0)?;
    halted(&mut brain)?;
    stopped_by(&brain.end(1)?, Why::Halt)
}

fn release(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "echo ready; sleep 2")?;
    brain.gives(1, "ready")?;
    brain.epoch += 1;
    brain.urgent(Stops::Release(StopRelease {
        devices: vec![device],
        handed_over: false,
    }))?;
    done_with(&brain.end(1)?, 0)
}

fn again(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(
        &mut brain,
        device,
        1,
        0,
        "printf 'first second'; exec sleep 60",
    )?;
    brain.gives(1, "first second")?;
    brain.pieces.clear();
    brain.ask(1, device, 6)?;
    brain.gives(1, "second")?;
    let given = brain.given(1);
    ensure(
        given == b"second",
        format!("sent again {:?}", String::from_utf8_lossy(&given)),
    )
}

fn settled(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "true")?;
    brain.end(1)?;
    brain
        .core
        .say(adam_link::word::Word::Settle(Settle { keys: vec![key(1)] }))?;
    brain.listen(Duration::from_secs(1))?;
    let kept = brain.launcher.kept();
    ensure(kept == 0, format!("the launcher keeps {kept} boxes"))
}

fn erased(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "echo $$; exec sleep 60")?;
    let process = printed(&mut brain, 1)?;
    let start = Start {
        script: "echo ready; sleep 2".to_owned(),
        ..Start::default()
    };
    let other = ORIGIN + 1;
    brain.say_act(Act {
        device,
        r#type: action::START,
        key: Some(Key {
            origin: other,
            number: 2,
        }),
        arguments: start.encode_to_vec(),
        epoch: brain.epoch,
        ..Act::default()
    })?;
    brain.gives(2, "ready")?;
    brain.erase(ORIGIN)?;
    brain.until("Erased", |brain| {
        brain.erased.contains(&ORIGIN).then_some(())
    })?;
    brain.listen(Duration::from_millis(200))?;
    ensure(!alive(&process), format!("{process} still runs"))?;
    if brain.launcher.used() {
        let left = fs::read_dir(brain.launcher.outputs())?.count();
        ensure(
            left == 1,
            format!("{left} outputs are left, not the other's one"),
        )?;
    }
    done_with(&brain.end(2)?, 0)
}

fn long_output(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "seq 1 40000")?;
    let ended = brain.end(1)?;
    done_with(&ended, 0)?;
    let whole: String = (1..=40_000).map(|line| format!("{line}\n")).collect();
    let end = detail(&ended)?;
    let bytes = whole.as_bytes();
    ensure(
        end.output_bytes == bytes.len() as u64
            && end.head == bytes[..16 << 10]
            && end.tail == bytes[bytes.len() - (24 << 10)..],
        format!("the end counts {} bytes", end.output_bytes),
    )?;
    brain.until("all pieces", |brain| {
        (brain.given(1).len() >= bytes.len()).then_some(())
    })?;
    ensure(brain.given(1) == bytes, "the pieces are not the output")?;
    let running = brain.reports.iter();
    let running = running.filter(|(_, what)| matches!(what, What::Running(_)));
    ensure(running.count() == 1, "not one Running")
}

fn twice_after_end(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    run(&mut brain, device, 1, 0, "echo ran >> marks")?;
    brain.end(1)?;
    run(&mut brain, device, 1, 0, "echo ran >> marks")?;
    brain.listen(Duration::from_secs(1))?;
    ensure(
        !brain.launcher.used() || marks(&brain) == 1,
        format!("it ran {} times", marks(&brain)),
    )
}

fn stop_while_away(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    sleeper(&mut brain, device, 1)?;
    brain.launcher.go_away(Duration::from_secs(2));
    brain.listen(Duration::from_millis(500))?;
    brain.stop(1)?;
    stopped_by(&brain.end(1)?, Why::Stopped)
}

/// A start of a command that leaves a mark when it runs, as an action that a change makes wrong.
fn marking(brain: &Brain, device: u32, number: u64, change: impl FnOnce(&mut Act)) -> Act {
    let start = Start {
        script: "echo ran >> marks".to_owned(),
        ..Start::default()
    };
    let mut act = Act {
        device,
        r#type: action::START,
        key: Some(key(number)),
        arguments: start.encode_to_vec(),
        epoch: brain.epoch,
        ..Act::default()
    };
    change(&mut act);
    act
}

fn refused(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, device) = meet(part, folder)?;
    halted(&mut brain)?;
    let old = brain.epoch - 1;
    let wrong: [fn(&mut Act); 4] = [
        |act| act.device += 100,
        |act| act.r#type += 100,
        // A field of a number that the action does not have.
        |act| act.arguments.extend([0xf8, 0x06, 0x01]),
        |act| act.start_before_us = 1,
    ];
    for (number, change) in (1..).zip(wrong) {
        let act = marking(&brain, device, number, change);
        brain.say_act(act)?;
    }
    let act = marking(&brain, device, 5, |act| act.epoch = old);
    brain.say_act(act)?;
    for number in 1..=5 {
        brain.until(&format!("refusal of action {number}"), |brain| {
            brain.refused(number).then_some(())
        })?;
    }
    brain.listen(Duration::from_millis(500))?;
    ensure(marks(&brain) == 0, format!("{} of them ran", marks(&brain)))
}

fn erase_unknown(part: &Part, folder: &Path) -> Outcome {
    let (mut brain, _) = meet(part, folder)?;
    brain.erase(ORIGIN + 7)?;
    brain.core.say(adam_link::word::Word::Settle(Settle {
        keys: vec![key(900)],
    }))?;
    brain.until("Erased", |brain| {
        brain.erased.contains(&(ORIGIN + 7)).then_some(())
    })
}

fn core_goes(part: &Part, folder: &Path) -> Outcome {
    let (brain, _) = meet(part, folder)?;
    let Brain { core, .. } = brain;
    ensure(
        core.leave(Duration::from_secs(10)),
        "it goes on without a core",
    )
}
