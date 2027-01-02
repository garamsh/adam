//! The checks of a device side. The program under test registers a lamp of `never.seen/lamp/v1`, and a glow of
//! it takes the time that its arguments say.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::check::{Check, Failure, Outcome as Checked, ensure};
use crate::kind::{self, Glow};
use crate::play::{Core, LARGEST};
use crate::subject::Subject;
use crate::suite::{heard_of, hello_comes_first, hello_is_said_again};
use crate::way::Lane;

const ORIGIN: u64 = 7;
const MARK: u64 = 11;
/// Longer than any check takes: an action that only a stop ends.
const LONG: u32 = 60_000;

/// All checks, in the order of the rules they look at.
pub const CHECKS: [Check; 21] = [
    Check {
        name: "hello_comes_first",
        run: hello_comes_first,
    },
    Check {
        name: "hello_is_said_again",
        run: hello_is_said_again,
    },
    Check {
        name: "words_fit",
        run: words_fit,
    },
    Check {
        name: "it_is_heard_of",
        run: it_is_heard_of,
    },
    Check {
        name: "a_lost_core_is_seen",
        run: a_lost_core_is_seen,
    },
    Check {
        name: "a_new_mark_is_taken",
        run: a_new_mark_is_taken,
    },
    Check {
        name: "a_kill_is_told_truly",
        run: a_kill_is_told_truly,
    },
    Check {
        name: "never_started_is_a_promise",
        run: never_started_is_a_promise,
    },
    Check {
        name: "an_old_epoch_does_not_start",
        run: an_old_epoch_does_not_start,
    },
    Check {
        name: "unknown_arguments_do_not_start",
        run: unknown_arguments_do_not_start,
    },
    Check {
        name: "a_stop_stops",
        run: a_stop_stops,
    },
    Check {
        name: "a_stop_can_come_first",
        run: a_stop_can_come_first,
    },
    Check {
        name: "a_halt_is_confirmed",
        run: a_halt_is_confirmed,
    },
    Check {
        name: "an_unknown_word_is_passed_over",
        run: an_unknown_word_is_passed_over,
    },
    Check {
        name: "settled_makes_room",
        run: settled_makes_room,
    },
    Check {
        name: "a_report_names_its_sending",
        run: a_report_names_its_sending,
    },
    Check {
        name: "what_is_ready_starts_at_once",
        run: what_is_ready_starts_at_once,
    },
    Check {
        name: "an_action_runs_once",
        run: an_action_runs_once,
    },
    Check {
        name: "an_end_is_said_once_and_kept",
        run: an_end_is_said_once_and_kept,
    },
    Check {
        name: "a_stop_is_heard_while_nobody_reads",
        run: a_stop_is_heard_while_nobody_reads,
    },
    Check {
        name: "a_full_device_loses_no_end",
        run: a_full_device_loses_no_end,
    },
];

/// A session in which the lamp is registered and taken.
struct Bench {
    core: Core,
    /// The device side's number of the lamp.
    lamp: u32,
    room: u32,
    /// As the unit said it.
    mark: u64,
}

const EPOCH: u32 = 3;

impl Bench {
    fn start(subject: &Subject, folder: &Path) -> Result<Self, Failure> {
        let core = Core::start(subject, folder)?;
        Self::greet(core, MARK)
    }

    /// Answers a Hello and takes what is registered, under the mark that the unit has or else this one.
    fn greet(mut core: Core, new: u64) -> Result<Self, Failure> {
        core.heard_hello()?;
        core.answer_hello(0)?;
        let mut first = None;
        // A part that is still coming up says so, and says again when it is ready.
        let (lamp, room, mark) = loop {
            let batch = core.heard_register()?;
            let lamp = batch
                .devices
                .iter()
                .find(|device| device.kind.as_ref().is_some_and(|k| k.name == kind::NAME))
                .ok_or_else(|| Failure(format!("no lamp is registered: {batch:?}")))?;
            let mark = *first.get_or_insert(batch.unit.as_ref().map_or(0, |unit| unit.mark));
            let told = if mark == 0 { new } else { mark };
            core.take(&batch, told, EPOCH)?;
            if lamp.state() == DeviceState::Ready {
                let room = lamp.limits.as_ref().map_or(0, |limits| limits.max_open);
                break (lamp.number, room, mark);
            }
        };
        ensure(room >= 1, "the lamp holds no action")?;
        Ok(Self {
            core,
            lamp,
            room,
            mark,
        })
    }

    fn act(&self, number: u64, for_ms: u32) -> Act {
        Act {
            device: self.lamp,
            r#type: kind::GLOW,
            key: Some(key(number)),
            arguments: Glow { level: 5, for_ms }.encode_to_vec(),
            epoch: EPOCH,
            ..Act::default()
        }
    }

    fn send(&mut self, act: Act) -> Checked {
        self.core.say(W::Act(act))
    }

    /// The next report of this action.
    fn report(&mut self, number: u64) -> Result<Report, Failure> {
        self.core
            .until(&format!("report of action {number}"), |word| match word {
                W::Report(report) if report.key == Some(key(number)) => Some(report),
                _ => None,
            })
    }

    /// Reports of this action until one is no `Running`.
    fn end(&mut self, number: u64) -> Result<report::What, Failure> {
        loop {
            match self.report(number)?.what {
                Some(report::What::Running(_)) => {}
                Some(what) => return Ok(what),
                None => return Err("a report says nothing".into()),
            }
        }
    }

    fn running(&mut self, number: u64) -> Checked {
        match self.report(number)?.what {
            Some(report::What::Running(_)) => Ok(()),
            what => Err(Failure(format!("action {number} did not run: {what:?}"))),
        }
    }

    fn done(&mut self, number: u64) -> Checked {
        match self.end(number)? {
            report::What::Ended(ended) if ended.outcome() == Outcome::Done => Ok(()),
            what => Err(Failure(format!("action {number} was not done: {what:?}"))),
        }
    }

    fn not_started(&mut self, number: u64, why: Why) -> Checked {
        match self.end(number)? {
            report::What::NotStarted(not) if not.why() == why => Ok(()),
            what => Err(Failure(format!(
                "action {number} had to be not started, as {why:?}: {what:?}"
            ))),
        }
    }

    fn stopped(&mut self, number: u64) -> Checked {
        match self.end(number)? {
            report::What::Ended(ended) if ended.outcome() == Outcome::Stopped => Ok(()),
            what => Err(Failure(format!(
                "action {number} was not stopped: {what:?}"
            ))),
        }
    }

    fn ask(&mut self, number: u64) -> Checked {
        let device = self.lamp;
        self.core.say(W::Ask(Ask {
            key: Some(key(number)),
            device,
            ..Ask::default()
        }))
    }

    fn settle(&mut self, number: u64) -> Checked {
        self.core.say(W::Settle(Settle {
            keys: vec![key(number)],
        }))
    }
}

fn key(number: u64) -> Key {
    Key {
        origin: ORIGIN,
        number,
    }
}

fn is_report(word: &W) -> bool {
    matches!(word, W::Report(_))
}

fn words_fit(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, 0);
    bench.send(act)?;
    let until = Instant::now() + Duration::from_secs(1);
    while let Some(heard) = bench.core.next(until)? {
        ensure(
            heard.bytes <= LARGEST as usize,
            format!("a word of {} bytes, over {LARGEST}", heard.bytes),
        )?;
    }
    Ok(())
}

fn it_is_heard_of(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    heard_of(&mut bench.core)
}

fn a_lost_core_is_seen(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.running(1)?;
    bench.core.speaks = false;
    // It says Hello again, which is how a core sees that the part has let the session go.
    bench.core.heard_hello()?;
    let mut bench = Bench::greet(bench.core, MARK)?;
    // With its memory it says that the action was stopped, and never that it did not start.
    if bench.mark == MARK {
        bench.ask(1)?;
        bench.stopped(1)?;
    }
    Ok(())
}

fn a_new_mark_is_taken(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, 0);
    bench.send(act)?;
    bench.done(1)?;
    bench.core.speaks = false;
    bench.core.heard_hello()?;
    let mut core = bench.core;
    core.answer_hello(0)?;
    let batch = core.heard_register()?;
    // The core does not know this mark, as after a loss of its disk, and gives another one.
    core.take(&batch, MARK + 1, EPOCH)?;
    core.speaks = false;
    core.heard_hello()?;
    let bench = Bench::greet(core, MARK + 2)?;
    ensure(
        bench.mark == MARK + 1 || bench.mark == 0,
        format!("the unit kept the mark {} and not the new one", bench.mark),
    )
}

fn a_kill_is_told_truly(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.running(1)?;
    drop(bench);
    let mut bench = Bench::start(subject, folder)?;
    // A mark of 0 promises that nothing goes on, and the core asks nothing.
    if bench.mark == 0 {
        return Ok(());
    }
    ensure(bench.mark == MARK, "a mark that no core gave")?;
    bench.ask(1)?;
    match bench.report(1)?.what {
        Some(report::What::NotStarted(_)) => Err("an action that ran \"never started\"".into()),
        _ => Ok(()),
    }
}

fn never_started_is_a_promise(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask(1)?;
    bench.not_started(1, Why::Unspecified)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    let until = Instant::now() + Duration::from_secs(1);
    while let Some(heard) = bench.core.next(until)? {
        if let Some(W::Report(report)) = heard.word {
            ensure(
                matches!(report.what, Some(report::What::NotStarted(_))),
                format!("what never started, by a promise, did: {report:?}"),
            )?;
        }
    }
    // The control: the next sending of the same action is another one, and starts.
    let mut again = bench.act(1, 0);
    again.retry = 1;
    bench.send(again)?;
    bench.done(1)
}

fn an_old_epoch_does_not_start(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let mut old = bench.act(1, 0);
    old.epoch = EPOCH - 1;
    bench.send(old)?;
    bench.not_started(1, Why::OldEpoch)?;
    let act = bench.act(2, 0);
    bench.send(act)?;
    bench.done(2)
}

fn unknown_arguments_do_not_start(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let mut act = bench.act(1, 0);
    // Field 9, which the kind does not have, with the value 1.
    act.arguments.extend_from_slice(&[0x48, 0x01]);
    bench.send(act)?;
    bench.not_started(1, Why::Invalid)?;
    let act = bench.act(2, 0);
    bench.send(act)?;
    bench.done(2)
}

fn a_stop_stops(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.running(1)?;
    let stop = Stop {
        what: Some(stop::What::One(StopOne {
            key: Some(key(1)),
            retry: 0,
        })),
        ..Stop::default()
    };
    bench.core.say_on(Lane::Urgent, W::Stop(stop.clone()))?;
    bench.core.say(W::Stop(stop))?;
    bench.stopped(1)
}

fn a_stop_can_come_first(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let stop = Stop {
        what: Some(stop::What::One(StopOne {
            key: Some(key(1)),
            retry: 0,
        })),
        ..Stop::default()
    };
    bench.core.say_on(Lane::Urgent, W::Stop(stop.clone()))?;
    // The urgent word passed the action that was sent before it, and that comes now.
    bench.core.nothing(
        "a report of an action that has not come",
        Duration::from_millis(200),
        is_report,
    )?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.core.say(W::Stop(stop))?;
    bench.not_started(1, Why::StoppedBefore)?;
    let act = bench.act(2, 0);
    bench.send(act)?;
    bench.done(2)
}

fn a_halt_is_confirmed(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.running(1)?;
    // A Stop that says no form is a halt.
    let sent = Instant::now();
    bench.core.say_on(
        Lane::Urgent,
        W::Stop(Stop {
            epoch: EPOCH + 1,
            what: None,
        }),
    )?;
    let (mut confirmed, mut ended) = (false, false);
    while !(confirmed && ended) {
        let word = bench.core.until("Stopped and the end", Some)?;
        match word {
            W::Stopped(stopped) if stopped.epoch == EPOCH + 1 => confirmed = true,
            W::Report(Report {
                what: Some(report::What::Ended(end)),
                ..
            }) => {
                ensure(end.outcome() == Outcome::Stopped, "it did not end stopped")?;
                ended = true;
            }
            _ => {}
        }
        ensure(sent.elapsed() < Duration::from_secs(3), "not within 3 s")?;
    }
    let act = bench.act(2, 0);
    bench.send(act)?;
    bench.not_started(2, Why::OldEpoch)
}

fn an_unknown_word_is_passed_over(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, LONG);
    bench.send(act)?;
    bench.running(1)?;
    // A word with the number 99, empty.
    bench.core.way.send_bytes(Lane::Sure, &[0x9a, 0x06, 0x00])?;
    bench.core.nothing(
        "after a word that is not known",
        Duration::from_millis(500),
        |word| matches!(word, W::Hello(_) | W::Bye(_) | W::Report(_)),
    )?;
    bench.ask(1)?;
    bench.running(1)
}

fn settled_makes_room(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let full = u64::from(bench.room);
    ensure(full <= 64, "more open actions than this check fills")?;
    for number in 1..=full {
        let act = bench.act(number, 0);
        bench.send(act)?;
        bench.done(number)?;
    }
    let act = bench.act(full + 1, 0);
    bench.send(act)?;
    bench.not_started(full + 1, Why::Busy)?;
    bench.settle(1)?;
    let act = bench.act(full + 2, 0);
    bench.send(act)?;
    bench.done(full + 2)
}

fn a_report_names_its_sending(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let mut act = bench.act(1, 0);
    act.retry = 2;
    bench.send(act)?;
    let report = bench.report(1)?;
    ensure(
        report.retry == 2,
        format!("of the sending 2 it says {}", report.retry),
    )
}

fn what_is_ready_starts_at_once(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, 0);
    bench.send(act)?;
    bench.done(1)
}

fn an_action_runs_once(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, 200);
    bench.send(act.clone())?;
    bench.done(1)?;
    bench.send(act)?;
    match bench.report(1)?.what {
        Some(report::What::Ended(end)) if end.outcome() == Outcome::Done => {}
        what => {
            return Err(Failure(format!(
                "sent again, it was not just told: {what:?}"
            )));
        }
    }
    // Over a kill.
    let act = bench.act(2, LONG);
    bench.send(act.clone())?;
    bench.running(2)?;
    drop(bench);
    let mut bench = Bench::start(subject, folder)?;
    if bench.mark == 0 {
        return Ok(());
    }
    bench.send(act)?;
    match bench.report(2)?.what {
        Some(report::What::Ended(end)) if end.outcome() != Outcome::Done => Ok(()),
        what => Err(Failure(format!(
            "of an action that a kill cut off it says: {what:?}"
        ))),
    }
}

fn an_end_is_said_once_and_kept(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, 100);
    bench.send(act)?;
    bench.done(1)?;
    bench
        .core
        .nothing("said of itself again", Duration::from_secs(1), is_report)?;
    // Until the Settle, each question has the same answer.
    for _ in 0..2 {
        bench.ask(1)?;
        bench.done(1)?;
    }
    Ok(())
}

/// How long the action glows that is stopped while nobody reads.
const GLOWS: Duration = Duration::from_secs(10);
/// A way is full when answers have come and nothing more for this long: longer than a part is silent.
const STILL: Duration = Duration::from_millis(1_500);

/// Waits until the part has filled the way with answers, by what lies there unread: a part that is only slow has
/// not met the full way yet, however long it was given.
fn full(core: &mut Core, before: u64) -> Checked {
    let until = Instant::now() + GLOWS - STILL * 2;
    let (mut unread, mut since) = (before, Instant::now());
    // Two answers at the least.
    while unread < before + 40 || since.elapsed() < STILL {
        ensure(Instant::now() < until, "the way did not fill")?;
        core.nothing("nothing", Duration::from_millis(50), |_| false)?;
        let now = core.way.unread()?;
        if now != unread {
            (unread, since) = (now, Instant::now());
        }
    }
    Ok(())
}

fn a_stop_is_heard_while_nobody_reads(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let act = bench.act(1, u32::try_from(GLOWS.as_millis())?);
    bench.send(act)?;
    bench.running(1)?;
    let started = Instant::now();
    bench.core.way.read_sure(false);
    let before = bench.core.way.unread()?;
    // Far more answers than the way holds.
    for _ in 0..64 {
        bench.ask(1)?;
    }
    full(&mut bench.core, before)?;
    let stop = Stop {
        what: Some(stop::What::One(StopOne {
            key: Some(key(1)),
            retry: 0,
        })),
        ..Stop::default()
    };
    bench.core.say_on(Lane::Urgent, W::Stop(stop.clone()))?;
    bench.core.say(W::Stop(stop))?;
    // Until after the action's own end, so that one that was not stopped is done.
    let left = (GLOWS + Duration::from_secs(1)).saturating_sub(started.elapsed());
    bench.core.nothing("nothing", left, |_| false)?;
    bench.core.way.read_sure(true);
    match bench.end(1)? {
        // By this Stop, and not by what a program does when it finds later that it heard nothing.
        report::What::Ended(end) if end.why() == Why::Stopped => Ok(()),
        what => Err(Failure(format!("the Stop was not heard: {what:?}"))),
    }
}

fn a_full_device_loses_no_end(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let full = u64::from(bench.room);
    ensure(full <= 64, "more open actions than this check fills")?;
    for number in 1..=full {
        let act = bench.act(number, 0);
        bench.send(act)?;
        bench.done(number)?;
    }
    let act = bench.act(full + 1, 0);
    bench.send(act)?;
    bench.not_started(full + 1, Why::Busy)?;
    for number in 1..=full {
        bench.ask(number)?;
        bench.done(number)?;
    }
    Ok(())
}
