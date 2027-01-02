// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Hundreds of random lives of a body: words are lost, links cut, and the thing, the user and the core killed at
//! any moment. What the user was told is held against what the thing really did.

#[path = "body/package.rs"]
mod package;
#[path = "body/world.rs"]
mod world;

use std::collections::{BTreeMap, BTreeSet};

use adam_core_decide::{ActionId, Record};
use adam_link::{DeviceState, Outcome, Why, report};
use world::{BEND, FEEL, GROW, Silence, World};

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
    late: usize,
    halts: u64,
}

/// A life up to now, with what the user sent in it, and which of that it had stopped before.
struct Life {
    world: World,
    sent: BTreeMap<ActionId, (u32, Vec<u8>)>,
    late: BTreeSet<ActionId>,
}

fn begin(seed: u64, steps: u64) -> Life {
    let mut world = World::new(seed);
    let mut sent = BTreeMap::<ActionId, (u32, Vec<u8>)>::new();
    let mut late = BTreeSet::new();
    world.loses = true;
    for step in 0..steps {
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
                        && !late.contains(*id)
                        && matches!(world.end(**id), Some(report::What::NotStarted(_)))
                });
                if let Some((id, (kind, arguments))) = again.map(|(id, what)| (*id, what.clone())) {
                    world.act_again(id, kind, &arguments);
                }
            }
            110..130 => {
                if let Some((id, _)) = sent.iter().next_back() {
                    world.user_stops(*id);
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
                world.core.halt("host", "");
            }
            160..170 => {
                if let Some(number) = world.core.halted() {
                    world.core.resume(number);
                }
            }
            170 => world.full = true,
            171..180 => world.full = false,
            180..182 => world.shorten_disk(),
            182..186 => {
                let many = world.dice.next() % 3;
                if let Some(id) = world.act_too_late(GROW, &[]) {
                    sent.insert(id, (GROW, Vec::new()));
                    late.insert(id);
                }
                // Two halts, of which the disk takes the second first.
                if many == 0 {
                    world.full = true;
                    world.core.halt("host", "");
                    world.wait(20);
                    world.full = false;
                    world.core.halt("host", "");
                }
            }
            186..189 => world.thing_says(DeviceState::Ready, 0),
            189..192 => world.thing_says(DeviceState::Away, 50),
            192..200 => world.thing_says(DeviceState::Ready, 50),
            200 => world.thing.is_unsure = true,
            201..205 => world.deaf_acts(),
            _ => {}
        }
    }
    Life { world, sent, late }
}

fn live(seed: u64, seen: &mut Seen) {
    let Life {
        mut world,
        sent,
        late,
    } = begin(seed, 1_500);
    for id in &late {
        assert!(
            !world.thing.began.contains_key(id),
            "seed {seed}: {id:?} began"
        );
    }
    seen.late += late.len();
    world.thing.is_unsure = false;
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
        // One that was ended before can be over only now.
        while world.core.halted().is_some() && world.core.resume(number).is_none() {
            assert!(world.now_us < by_us, "seed {seed}: the halt is not written");
            world.tick(5_000);
        }
    }
    world.until("the thing is registered", 20_000, |world| {
        world.thing.is_registered
    });
    world.thing_says(DeviceState::Ready, 50);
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
            seen.late,
        ] {
            assert!(count > 10, "{seen:?}");
        }
    }
}

/// Whoever falls silent, and however it does, soon nobody waits any more.
#[test]
fn every_wait_has_an_end() {
    let mut waited = [0; 4];
    for seed in 0..120 {
        let Life {
            mut world, sent, ..
        } = begin(seed, 300);
        let way = (seed % 4) as usize;
        // What runs is waited for until its sender stops it or is gone.
        for id in sent.keys() {
            world.user_stops(*id);
        }
        world.deaf_goes();
        world.silence = [
            Silence::OnlyAlive,
            Silence::All,
            Silence::OnlyAlive,
            Silence::None,
        ][way];
        world.is_disk_silent = way >= 2;
        // What a disk refuses is given to it again for ever.
        world.full = false;
        let own = |world: &World| -> Vec<ActionId> {
            let own = sent.keys().filter(|id| id.origin == world.user.origin);
            own.copied().collect()
        };
        waited[way] += own(&world)
            .iter()
            .filter(|id| world.end(**id).is_none())
            .count();
        for _ in 0..100_000 / 50 {
            world.tick(50_000);
        }
        if world.silence != Silence::All {
            for id in own(&world) {
                assert!(world.end(id).is_some(), "seed {seed}: {id:?} has no end");
            }
        }
        if !world.is_disk_silent {
            assert!(
                world.core.is_idle(),
                "seed {seed}: {:?}",
                world.core.open().collect::<Vec<_>>()
            );
        }
    }
    assert!(waited.iter().all(|count| *count > 3), "{waited:?}");
}
