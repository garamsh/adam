// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Hundreds of random lives of a body: words are lost, links cut, and the thing, the user and the core killed at
//! any moment. What the user was told is held against what the thing really did.

#[path = "body/package.rs"]
mod package;
#[path = "body/world.rs"]
#[expect(dead_code, reason = "each test uses a part of the world")]
mod world;

use std::collections::BTreeMap;

use adam_core_decide::{ActionId, Record};
use adam_link::word::Word as W;
use adam_link::{Outcome, Stop, StopOne, Why, report, stop};
use world::{BEND, FEEL, GROW, World};

const LIVES: u64 = 400;

/// What happened in all lives, to see that they held what they are for.
#[derive(Default, Debug)]
struct Seen {
    began: usize,
    done: usize,
    stopped: usize,
    restarted: usize,
    not_started: usize,
    unknown: usize,
    again: usize,
    halts: u64,
}

fn live(seed: u64, seen: &mut Seen) {
    let mut world = World::new(seed);
    let mut sent = BTreeMap::<ActionId, (u32, Vec<u8>)>::new();
    world.loses = true;
    for step in 0..1_500 {
        world.tick(1_000 + step % 7 * 1_000);
        match world.dice.next() % 900 {
            0..90 => {
                let kind = [BEND, FEEL, GROW, GROW][(world.dice.next() % 4) as usize];
                let arguments: &[u8] = match (kind, world.dice.one_in(4)) {
                    (BEND, _) => &[8, 5],
                    (GROW, true) => &[10, 1, b'x'],
                    _ => &[],
                };
                if let Some(id) = world.act(kind, arguments) {
                    sent.insert(id, (kind, arguments.to_vec()));
                }
            }
            90..110 => {
                // What never started may be sent again under its key.
                let again = sent.iter().find(|(id, _)| {
                    id.origin == world.user.origin
                        && matches!(world.end(**id), Some(report::What::NotStarted(_)))
                });
                if let Some((id, (kind, _))) = again.map(|(id, what)| (*id, what.clone())) {
                    world.act_again(id, kind, if kind == BEND { &[8, 5] } else { &[] });
                }
            }
            110..130 => {
                if let Some((id, _)) = sent.iter().next_back() {
                    let what = Some(stop::What::One(StopOne {
                        key: Some((*id).into()),
                        retry: 0,
                    }));
                    world.user_says(W::Stop(Stop { what, epoch: 0 }));
                }
            }
            130..133 => world.cut = true,
            133..150 => world.cut = false,
            150..152 => world.reconnect(),
            152..154 => world.kill_thing(false),
            154..156 => world.kill_thing(true),
            156..158 => world.kill_core(),
            158 => world.kill_user(),
            159 => {
                world.core.halt();
            }
            160..170 => {
                if let Some(number) = world.core.halted() {
                    world.core.resume(number);
                }
            }
            170 => world.full = true,
            171..180 => world.full = false,
            180..182 => world.shorten_disk(),
            _ => {}
        }
    }
    world.loses = false;
    world.cut = false;
    world.full = false;
    world.until("the disk holds everything", 10_000, |world| {
        world.is_written()
    });
    if let Some(number) = world.core.halted() {
        seen.halts += number;
        world.until("a halt reaches the thing", 20_000, |world| {
            world.thing.session != 0 && world.thing.running() == 0
        });
        // It can be ended once it is on the disk.
        let by_us = world.now_us + 20_000_000;
        while world.core.resume(number).is_none() {
            assert!(world.now_us < by_us, "seed {seed}: the halt is not written");
            world.tick(5_000);
        }
    }
    world.until("everything is over", 60_000, |world| {
        world.core.open().count() == 0 && world.thing.holds() == 0 && world.is_ready()
    });

    for (id, began) in &world.thing.began {
        assert_eq!(began.len(), 1, "seed {seed}: {id:?} began {began:?}");
    }
    for ((id, retry), told) in &world.user.told {
        let ends: Vec<_> = told
            .iter()
            .filter(|what| !matches!(what, report::What::Sent(_) | report::What::Running(_)))
            .collect();
        let began = world
            .thing
            .began
            .get(id)
            .is_some_and(|began| began.contains(retry));
        let refused = |what: &&report::What| matches!(what, report::What::NotStarted(not) if not.why() != Why::Unspecified);
        // What the core refuses can be refused again under the same sending, since it was never sent.
        if ends.len() > 1 {
            assert!(
                ends.iter().rev().skip(1).all(refused),
                "seed {seed}: {id:?} {told:?}"
            );
        }
        for end in ends {
            match end {
                report::What::NotStarted(_) => {
                    seen.not_started += 1;
                    let last = told.last() == Some(end);
                    assert!(
                        !last || !began,
                        "seed {seed}: {id:?} was said to have never started"
                    );
                }
                report::What::Ended(end) => match end.outcome() {
                    Outcome::Done => {
                        seen.done += 1;
                        assert!(
                            world.thing.done.contains(id),
                            "seed {seed}: {id:?} was not done"
                        );
                    }
                    Outcome::Stopped => {
                        seen.stopped += 1;
                        seen.restarted += usize::from(end.why() == Why::Restarted);
                        // Who was started anew does not know how far it had got.
                        let done = world.thing.done.contains(id);
                        assert!(
                            !done || end.why() == Why::Restarted,
                            "seed {seed}: {id:?} was done"
                        );
                    }
                    Outcome::Unspecified => seen.unknown += 1,
                    Outcome::Failed => panic!("seed {seed}: nothing fails here"),
                },
                _ => {}
            }
        }
        seen.again += usize::from(*retry > 0);
    }
    // Each that the last session of the user sent has its end.
    for id in sent.keys().filter(|id| id.origin == world.user.origin) {
        assert!(world.end(*id).is_some(), "seed {seed}: {id:?} has no end");
    }
    seen.began += world.thing.began.len();

    // The disk makes the same state, and nothing of an action is left in it.
    let short = world.core.records();
    assert!(
        short
            .iter()
            .all(|r| !matches!(r, Record::Opened(_) | Record::Stopped(_))),
        "{short:?}"
    );
    let again = |world: &World| world::core(99, world.now_us, 1, world.disk.clone()).records();
    world.until("the disk has the state of the core", 20_000, |world| {
        again(world) == short
    });
}

/// Each thread takes its share, so the whole takes seconds.
#[test]
fn nothing_is_done_twice_and_nothing_untrue_is_told() {
    let threads = 4;
    let shares = (0..threads).map(|share| {
        std::thread::spawn(move || {
            let mut seen = Seen::default();
            (share..LIVES)
                .step_by(threads as usize)
                .for_each(|seed| live(seed, &mut seen));
            seen
        })
    });
    let shares: Vec<_> = shares.collect();
    for share in shares {
        let seen = share.join().unwrap();
        println!("{seen:?}");
        for count in [
            seen.done,
            seen.stopped,
            seen.restarted,
            seen.not_started,
            seen.unknown,
            seen.again,
        ] {
            assert!(count > 10, "{seen:?}");
        }
    }
}
