//! The checks of a using side. The program under test uses a lamp of `never.seen/lamp/v1` and holds it, and
//! does what an `asked` event of the lamp asks for: a glow with those arguments.

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::check::{Check, Failure, Outcome as Checked, ensure};
use crate::kind::{self, Asked, Glow};
use crate::play::{Core, LARGEST};
use crate::subject::Subject;
use crate::suite::{heard_of, hello_comes_first, hello_is_said_again};
use crate::way::Lane;

const ORIGIN: u64 = 21;
const LAMP: u32 = 4;
const UNIT: u32 = 2;
const EPOCH: u32 = 6;

/// All checks, in the order of the rules they look at.
pub const CHECKS: [Check; 13] = [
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
        name: "a_unit_is_answered",
        run: a_unit_is_answered,
    },
    Check {
        name: "it_acts_on_what_it_was_told",
        run: it_acts_on_what_it_was_told,
    },
    Check {
        name: "no_key_is_used_twice",
        run: no_key_is_used_twice,
    },
    Check {
        name: "a_new_session_has_its_own_keys",
        run: a_new_session_has_its_own_keys,
    },
    Check {
        name: "what_nobody_can_tell_is_not_sent_again",
        run: unknown_is_not_sent_again,
    },
    Check {
        name: "an_open_action_is_not_settled",
        run: an_open_action_is_not_settled,
    },
    Check {
        name: "an_unknown_word_is_passed_over",
        run: an_unknown_word_is_passed_over,
    },
    Check {
        name: "an_end_is_settled_each_time",
        run: an_end_is_settled_each_time,
    },
];

/// A session in which the lamp is told to the program.
struct Bench {
    core: Core,
    origin: u64,
    events: u64,
}

impl Bench {
    fn start(subject: &Subject, folder: &Path) -> Result<Self, Failure> {
        let core = Core::start(subject, folder)?;
        Self::greet(core, ORIGIN)
    }

    /// Answers a Hello and says what there is to use.
    fn greet(mut core: Core, origin: u64) -> Result<Self, Failure> {
        core.heard_hello()?;
        let uses_the_lamp = core
            .part
            .uses
            .iter()
            .any(|used| used.kind == kind::NAME && used.holds);
        ensure(uses_the_lamp, "Hello does not say that it holds the lamp")?;
        core.answer_hello(origin)?;
        core.say(W::Register(Register {
            unit: Some(Unit {
                number: UNIT,
                name: "room".into(),
                ..Unit::default()
            }),
            devices: vec![Device {
                number: LAMP,
                name: "lamp".into(),
                kind: Some(kind::version()),
                limits: Some(Limits {
                    max_open: 8,
                    max_arguments: 64,
                    ..Limits::default()
                }),
                state: DeviceState::Ready.into(),
                epoch: EPOCH,
                ..Device::default()
            }],
            more: false,
        }))?;
        Ok(Self {
            core,
            origin,
            events: 0,
        })
    }

    /// Lets the lamp ask for a glow.
    fn ask_for(&mut self, level: u32) -> Checked {
        self.events += 1;
        let at_us = self.core.now_us();
        self.core.say(W::Event(Event {
            device: LAMP,
            stream: kind::ASKED,
            sequence: self.events,
            at_us,
            data: Asked { level, for_ms: 5 }.encode_to_vec(),
            trusted: true,
            ..Event::default()
        }))
    }

    fn act(&mut self) -> Result<Act, Failure> {
        self.core.until("Act", |word| match word {
            W::Act(act) => Some(act),
            _ => None,
        })
    }

    fn report(&mut self, act: &Act, what: report::What) -> Checked {
        self.core.say(W::Report(Report {
            key: act.key,
            retry: 0,
            what: Some(what),
        }))
    }

    fn end(&mut self, act: &Act, outcome: Outcome) -> Checked {
        self.report(
            act,
            report::What::Ended(Ended {
                outcome: outcome.into(),
                ..Ended::default()
            }),
        )
    }
}

fn is_act(word: &W) -> bool {
    matches!(word, W::Act(_))
}

fn words_fit(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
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
    // Past every Hello that was on its way before the answer.
    bench.core.until("Registered", |word| match word {
        W::Registered(_) => Some(()),
        _ => None,
    })?;
    bench.core.speaks = false;
    bench.core.heard_hello()
}

fn a_unit_is_answered(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    let answer = bench.core.until("Registered", |word| match word {
        W::Registered(registered) => Some(registered),
        _ => None,
    })?;
    ensure(
        answer.unit == UNIT && answer.taken,
        format!("the unit was not taken: {answer:?}"),
    )
}

fn it_acts_on_what_it_was_told(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    let act = bench.act()?;
    ensure(
        act.device == LAMP && act.r#type == kind::GLOW && act.epoch == EPOCH,
        format!("not the device, the action or the epoch that it was told: {act:?}"),
    )?;
    ensure(
        act.key.is_some_and(|key| key.origin == bench.origin),
        format!("the key is not of the origin that it was given: {act:?}"),
    )?;
    let glow = Glow::decode(act.arguments.as_slice())?;
    ensure(
        glow == Glow {
            level: 3,
            for_ms: 5,
        },
        format!("not what was asked for: {glow:?}"),
    )
}

fn no_key_is_used_twice(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    let first = bench.act()?;
    bench.end(&first, Outcome::Done)?;
    bench.ask_for(4)?;
    let second = bench.act()?;
    ensure(
        first.key != second.key,
        format!("two actions under one key: {:?}", second.key),
    )
}

fn a_new_session_has_its_own_keys(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    bench.act()?;
    bench.core.speaks = false;
    bench.core.heard_hello()?;
    // It keeps no memory with the core, so the core gives it another origin.
    let mut bench = Bench::greet(bench.core, ORIGIN + 1)?;
    bench.ask_for(3)?;
    let act = bench.act()?;
    ensure(
        act.key.is_some_and(|key| key.origin == ORIGIN + 1),
        format!("a key of the session before: {:?}", act.key),
    )
}

fn unknown_is_not_sent_again(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    let act = bench.act()?;
    bench.end(&act, Outcome::Unspecified)?;
    bench
        .core
        .nothing("sent again by itself", Duration::from_secs(1), is_act)?;
    // The control: it acts when it is asked anew.
    bench.ask_for(4)?;
    bench.act().map(|_| ())
}

fn an_open_action_is_not_settled(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    let act = bench.act()?;
    bench.report(&act, report::What::Running(Running::default()))?;
    bench.core.nothing(
        "an action that is open was settled",
        Duration::from_secs(1),
        |word| matches!(word, W::Settle(settle) if act.key.is_some_and(|k| settle.keys.contains(&k))),
    )
}

fn an_unknown_word_is_passed_over(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.core.way.send_bytes(Lane::Sure, &[0x9a, 0x06, 0x00])?;
    bench.core.nothing(
        "after a word that is not known",
        Duration::from_millis(500),
        |word| matches!(word, W::Hello(_) | W::Bye(_)),
    )?;
    bench.ask_for(3)?;
    bench.act().map(|_| ())
}

fn an_end_is_settled_each_time(subject: &Subject, folder: &Path) -> Checked {
    let mut bench = Bench::start(subject, folder)?;
    bench.ask_for(3)?;
    let act = bench.act()?;
    // A second time, as after a Settle that was lost.
    for _ in 0..2 {
        bench.end(&act, Outcome::Done)?;
        bench.core.until("Settle of the end", |word| match word {
            W::Settle(settle) => act.key.filter(|key| settle.keys.contains(key)),
            _ => None,
        })?;
    }
    Ok(())
}
