//! The checks of a core. The suite plays the two parts of a body (see [`crate::parts`]).

use std::path::Path;
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::*;

use crate::check::{Check, Failure, Outcome as Checked, ensure};
use crate::kind::{self, Asked, Glow};
use crate::parts::{LAMP, Parts, Who};
use crate::subject::Subject;
use crate::way::Lane;

/// All checks, in the order of the rules they look at.
pub const CHECKS: [Check; 12] = [
    Check {
        name: "a_part_is_answered",
        run: a_part_is_answered,
    },
    Check {
        name: "a_device_is_told_to_its_user",
        run: a_device_is_told_to_its_user,
    },
    Check {
        name: "the_core_is_heard_of",
        run: the_core_is_heard_of,
    },
    Check {
        name: "an_action_goes_there_and_back",
        run: an_action_goes_there_and_back,
    },
    Check {
        name: "an_action_sent_again_goes_once",
        run: an_action_sent_again_goes_once,
    },
    Check {
        name: "an_end_is_trusted_where_the_spec_trusts_the_device",
        run: an_end_is_trusted_where_the_spec_trusts_the_device,
    },
    Check {
        name: "what_a_lost_device_did_is_unknown",
        run: what_a_lost_device_did_is_unknown,
    },
    Check {
        name: "a_stop_goes_before_what_waits",
        run: a_stop_goes_before_what_waits,
    },
    Check {
        name: "a_stop_passes_a_part_that_reads_nothing",
        run: a_stop_passes_a_part_that_reads_nothing,
    },
    Check {
        name: "a_part_over_a_limit_is_cut_off_alone",
        run: a_part_over_a_limit_is_cut_off_alone,
    },
    Check {
        name: "a_limit_is_counted_anew_in_a_new_session",
        run: a_limit_is_counted_anew_in_a_new_session,
    },
    Check {
        name: "ready_names_the_parts_that_have_not_registered",
        run: ready_names_the_parts_that_have_not_registered,
    },
];

/// Longer than any check takes.
const LONG: u32 = 60_000;

/// Both parts in session, the lamp registered and told to the mind.
struct Body {
    parts: Parts,
    /// The lamp as the mind knows it.
    lamp: Device,
}

impl Body {
    fn start(subject: &Subject, folder: &Path) -> Result<Self, Failure> {
        let mut parts = Parts::start(subject, folder)?;
        parts.greet(Who::Room)?;
        parts.register(0)?;
        parts.greet(Who::Mind)?;
        let lamp = parts.lamp()?;
        Ok(Self { parts, lamp })
    }

    fn key(&self, number: u64) -> Key {
        Key {
            origin: self.parts.mind.core.origin,
            number,
        }
    }

    fn act(&self, number: u64, for_ms: u32) -> Act {
        Act {
            device: self.lamp.number,
            r#type: kind::GLOW,
            key: Some(self.key(number)),
            arguments: Glow { level: 5, for_ms }.encode_to_vec(),
            epoch: self.lamp.epoch,
            ..Act::default()
        }
    }

    /// The mind acts, and the room gets it.
    fn give(&mut self, act: Act) -> Result<Act, Failure> {
        let key = act.key;
        self.parts.say(Who::Mind, W::Act(act))?;
        let got = self.parts.until(Who::Room, "Act", |word| match word {
            W::Act(act) => Some(act),
            _ => None,
        })?;
        ensure(
            got.key == key && got.device == LAMP,
            format!("not the action under its key for the lamp: {got:?}"),
        )?;
        Ok(got)
    }

    fn report(&mut self, act: &Act, what: report::What) -> Checked {
        self.parts.say(
            Who::Room,
            W::Report(Report {
                key: act.key,
                retry: act.retry,
                what: Some(what),
            }),
        )
    }

    /// What the mind is told of how this action ended.
    fn end(&mut self, key: Key) -> Result<Ended, Failure> {
        self.parts
            .until(Who::Mind, "the end of the action", |word| match word {
                W::Report(Report {
                    key: of,
                    what: Some(report::What::Ended(ended)),
                    ..
                }) if of == Some(key) => Some(ended),
                _ => None,
            })
    }
}

fn ready_names_the_parts_that_have_not_registered(subject: &Subject, folder: &Path) -> Checked {
    let mut parts = Parts::start(subject, folder)?;
    for (registered, named) in [(false, vec!["room".to_owned()]), (true, Vec::new())] {
        if registered {
            parts.greet(Who::Room)?;
            parts.register(0)?;
        }
        parts.greet(Who::Mind)?;
        let ready = parts.until(Who::Mind, "Ready", |word| match word {
            W::Ready(ready) => Some(ready),
            _ => None,
        })?;
        ensure(
            ready.unregistered == named,
            format!("not {named:?} as unregistered: {ready:?}"),
        )?;
    }
    Ok(())
}

fn a_part_is_answered(subject: &Subject, folder: &Path) -> Checked {
    let mut parts = Parts::start(subject, folder)?;
    for who in [Who::Room, Who::Mind] {
        parts.greet(who)?;
        let hello = &parts.side(who).core;
        ensure(
            hello.session != 0 && hello.versions == [1] && hello.max_word >= 256,
            format!("not an answer that opens a session: {hello:?}"),
        )?;
    }
    ensure(
        parts.mind.core.origin != 0,
        "a part that uses got no origin for its keys",
    )
}

fn a_device_is_told_to_its_user(subject: &Subject, folder: &Path) -> Checked {
    Body::start(subject, folder).map(|_| ())
}

fn the_core_is_heard_of(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    let within = Duration::from_millis(2_000);
    let until = Instant::now() + within * 3;
    let mut last = Instant::now();
    while let Some(heard) = body.parts.next(Who::Room, until)? {
        let _ = heard;
        last = Instant::now();
    }
    ensure(
        last.elapsed() < within,
        format!("nothing was heard for {:?}", last.elapsed()),
    )
}

fn an_action_goes_there_and_back(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    let act = body.give(body.act(1, 0))?;
    body.report(
        &act,
        report::What::Ended(Ended {
            outcome: Outcome::Done.into(),
            ..Ended::default()
        }),
    )?;
    let key = body.key(1);
    let end = body.end(key)?;
    ensure(
        end.outcome() == Outcome::Done,
        format!("another end than the device said: {end:?}"),
    )?;
    body.parts
        .say(Who::Mind, W::Settle(Settle { keys: vec![key] }))?;
    body.parts.until(Who::Room, "Settle", |word| match word {
        W::Settle(settle) if settle.keys.contains(&key) => Some(()),
        _ => None,
    })
}

fn an_action_sent_again_goes_once(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    let act = body.act(1, LONG);
    body.give(act.clone())?;
    body.parts.say(Who::Mind, W::Act(act))?;
    body.parts.nothing(
        Who::Room,
        "the same action came again",
        Duration::from_secs(1),
        |word| matches!(word, W::Act(_)),
    )?;
    // The control: another one does come.
    body.give(body.act(2, LONG)).map(|_| ())
}

/// The lamps of the check of what is trusted: the spec trusts the first, of the second only what its stream
/// says, and says nothing of the third.
const TRUSTED: [(u32, &str, bool); 3] = [
    (LAMP, "lamp", true),
    (LAMP + 1, "sconce", false),
    (LAMP + 2, "candle", false),
];

fn an_end_is_trusted_where_the_spec_trusts_the_device(subject: &Subject, folder: &Path) -> Checked {
    let mut parts = Parts::start(subject, folder)?;
    parts.greet(Who::Room)?;
    parts.register_lamps(0, &TRUSTED.map(|(number, name, _)| (number, name)))?;
    parts.greet(Who::Mind)?;
    let mut known: Vec<Device> = Vec::new();
    while known.len() < TRUSTED.len() {
        let more = parts.until(
            Who::Mind,
            "Register of the ready lamps",
            |word| match word {
                W::Register(register) => Some(register.devices),
                _ => None,
            },
        )?;
        for device in more {
            if device.state() == DeviceState::Ready
                && known.iter().all(|old| old.number != device.number)
            {
                known.push(device);
            }
        }
    }
    let mut number = 0;
    for (at_room, name, trusted) in TRUSTED {
        let lamp = known
            .iter()
            .find(|device| device.name.ends_with(name))
            .ok_or_else(|| Failure(format!("the mind was not told of {name}: {known:?}")))?;
        // What the device side writes there counts for nothing, whichever it writes.
        for written in [false, true] {
            number += 1;
            let key = Some(Key {
                origin: parts.mind.core.origin,
                number,
            });
            let act = Act {
                device: lamp.number,
                r#type: kind::GLOW,
                key,
                arguments: Glow {
                    level: 5,
                    for_ms: 0,
                }
                .encode_to_vec(),
                epoch: lamp.epoch,
                ..Act::default()
            };
            parts.say(Who::Mind, W::Act(act))?;
            let got = parts.until(Who::Room, "Act", |word| match word {
                W::Act(act) => Some(act),
                _ => None,
            })?;
            ensure(
                got.key == key && got.device == at_room,
                format!("not the action under its key for {name}: {got:?}"),
            )?;
            parts.say(
                Who::Room,
                W::Report(Report {
                    key,
                    retry: got.retry,
                    what: Some(report::What::Ended(Ended {
                        outcome: Outcome::Done.into(),
                        trusted: written,
                        ..Ended::default()
                    })),
                }),
            )?;
            let end = parts.until(Who::Mind, "the end of the action", |word| match word {
                W::Report(Report {
                    key: of,
                    what: Some(report::What::Ended(ended)),
                    ..
                }) if of == key => Some(ended),
                _ => None,
            })?;
            ensure(
                end.trusted == trusted,
                format!("of {name}, where the device side wrote {written}: {end:?}"),
            )?;
        }
    }
    Ok(())
}

fn what_a_lost_device_did_is_unknown(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    let act = body.give(body.act(1, LONG))?;
    body.report(&act, report::What::Running(Running::default()))?;
    body.parts.room.speaks = false;
    let end = body.end(body.key(1))?;
    ensure(
        end.outcome() == Outcome::Unspecified,
        format!("of an action whose device is gone it says: {end:?}"),
    )
}

fn a_stop_goes_before_what_waits(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    body.give(body.act(1, LONG))?;
    let stop = Stop {
        what: Some(stop::What::One(StopOne {
            key: Some(body.key(1)),
            retry: 0,
        })),
        ..Stop::default()
    };
    body.parts
        .say_on(Who::Mind, Lane::Urgent, W::Stop(stop.clone()))?;
    body.parts.say(Who::Mind, W::Stop(stop))?;
    // Which of the two comes first is the way's matter. One of them has to be on the urgent lane.
    let until = Instant::now() + Duration::from_secs(3);
    while let Some(heard) = body.parts.next(Who::Room, until)? {
        if matches!(heard.word, Some(W::Stop(_))) && heard.lane == Lane::Urgent {
            return Ok(());
        }
    }
    Err("no Stop on the urgent lane within 3 s".into())
}

fn a_stop_passes_a_part_that_reads_nothing(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    body.parts.mind.way.read_sure(false);
    // Far more than the way to the mind holds.
    for sequence in 1..=200 {
        body.parts.say(
            Who::Room,
            W::Event(Event {
                device: LAMP,
                stream: kind::ASKED,
                sequence,
                data: Asked {
                    level: 1,
                    for_ms: 1,
                }
                .encode_to_vec(),
                ..Event::default()
            }),
        )?;
    }
    body.parts.nothing(
        Who::Room,
        "the core cut the room off",
        Duration::from_secs(1),
        |word| matches!(word, W::Bye(_)),
    )?;
    body.parts
        .say_on(Who::Mind, Lane::Urgent, W::Stop(Stop::default()))?;
    let until = Instant::now() + Duration::from_secs(3);
    while let Some(heard) = body.parts.next(Who::Room, until)? {
        if matches!(heard.word, Some(W::Stop(_))) {
            return Ok(());
        }
    }
    Err("the halt did not reach the device within 3 s".into())
}

/// The contract lets the package of a kind be 64 KiB at most. This says so much of one that goes on.
fn say_of_a_package(parts: &mut Parts, bytes: usize) -> Checked {
    const PIECE: usize = 2_048;
    for _ in 0..bytes / PIECE {
        parts.say(
            Who::Room,
            W::Package(Package {
                kind: Some(kind::version()),
                data: vec![0; PIECE],
                more: true,
            }),
        )?;
    }
    Ok(())
}

fn is_bye(word: &W) -> bool {
    matches!(word, W::Bye(_))
}

fn a_part_over_a_limit_is_cut_off_alone(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    say_of_a_package(&mut body.parts, 70 << 10)?;
    body.parts
        .until(Who::Room, "Bye", |word| is_bye(&word).then_some(()))?;
    body.parts.room.speaks = false;
    body.parts.nothing(
        Who::Mind,
        "the other part was cut off too",
        Duration::from_secs(1),
        is_bye,
    )?;
    // It is still served.
    let key = body.key(1);
    body.parts.say(
        Who::Mind,
        W::Ask(Ask {
            key: Some(key),
            ..Ask::default()
        }),
    )?;
    body.parts
        .until(Who::Mind, "answer to Ask", |word| match word {
            W::Report(report) if report.key == Some(key) => Some(()),
            _ => None,
        })
}

fn a_limit_is_counted_anew_in_a_new_session(subject: &Subject, folder: &Path) -> Checked {
    let mut body = Body::start(subject, folder)?;
    say_of_a_package(&mut body.parts, 40 << 10)?;
    body.parts.greet(Who::Room)?;
    say_of_a_package(&mut body.parts, 40 << 10)?;
    body.parts.nothing(
        Who::Room,
        "what it said in the session before was counted",
        Duration::from_secs(1),
        is_bye,
    )
}
