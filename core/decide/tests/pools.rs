// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Large events in shared memory: who is told of which pool, who reads which slot, and when it is free again.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{LinkId, Out, Part};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{ARM, Bench, MIND, OTHER, device, hello, limb, part, register};

const ANGLE: u32 = 1;
const BUMP: u32 = 2;

fn shares(name: &str) -> Part {
    Part {
        shares_memory: true,
        ..part(name)
    }
}

fn with_pools(holds: Option<bool>) -> W {
    let uses = holds.map(|holds| Use {
        kind: limb().name,
        holds,
        ..Use::default()
    });
    W::Hello(Hello {
        can: vec![Addition::Pool.into()],
        uses: uses.into_iter().collect(),
        ..hello()
    })
}

fn arm_comes(bench: &mut Bench) {
    bench.core.opened(ARM, shares("arm"));
    bench.say(ARM, with_pools(None));
    bench.say(ARM, register(0, vec![device(7, "left")]));
}

/// An arm that shares memory with a pool of three slots, and two readers, of which each shares memory too.
fn begin() -> Bench {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench);
    for (link, name) in [(MIND, "mind"), (OTHER, "other")] {
        bench.core.opened(link, shares(name));
        bench.say(link, with_pools(Some(false)));
    }
    bench.say(ARM, W::Pool(pool(5)));
    bench.out.clear();
    bench
}

fn pool(number: u32) -> Pool {
    Pool {
        pool: number,
        device: 7,
        stream: ANGLE,
        slots: 3,
        slot_bytes: 1_000,
        closed: false,
    }
}

fn event(pool: u32, slot: u32, sequence: u64) -> W {
    W::Event(Event {
        device: 7,
        stream: ANGLE,
        sequence,
        data: vec![8, sequence as u8],
        slot: Some(Slot {
            pool,
            slot,
            length: 900,
        }),
        ..Event::default()
    })
}

fn back(pool: u32, slot: u32) -> W {
    W::SlotFree(SlotFree { pool, slot })
}

/// What a part was told of pools, and which slots and events came.
fn told(bench: &mut Bench, link: LinkId) -> Vec<String> {
    let heard = bench
        .heard(link)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Pool(pool) if pool.closed => Some(format!("closed {}", pool.pool)),
            W::Pool(pool) => Some(format!(
                "pool {} of {} times {}",
                pool.pool, pool.slots, pool.slot_bytes
            )),
            W::Event(event) => Some(match event.slot {
                Some(slot) => format!("{} in {}.{}", event.sequence, slot.pool, slot.slot),
                None => format!("{}", event.sequence),
            }),
            W::SlotFree(free) => Some(format!("free {}.{}", free.pool, free.slot)),
            _ => None,
        });
    heard.collect()
}

#[test]
fn a_slot_is_free_when_all_have_given_it_back_and_a_newer_one_is_there() {
    let mut bench = begin();
    bench.say(ARM, event(5, 0, 1));
    for link in [MIND, OTHER] {
        assert_eq!(
            told(&mut bench, link),
            ["pool 1 of 3 times 1000", "1 in 1.0"]
        );
    }
    bench.say(MIND, back(1, 0));
    bench.say(ARM, event(5, 1, 2));
    assert_eq!(told(&mut bench, MIND), ["2 in 1.1"]);
    // The other one still reads the first, and that holds up nobody.
    assert_eq!(told(&mut bench, OTHER), [""; 0]);
    assert_eq!(told(&mut bench, ARM), [""; 0]);
    bench.say(MIND, back(1, 1));
    bench.say(ARM, event(5, 2, 3));
    // The second was read by one alone, and is not the newest any more.
    assert_eq!(told(&mut bench, ARM), ["free 5.1"]);
    assert_eq!(told(&mut bench, MIND), ["3 in 1.2"]);
    bench.say(OTHER, back(1, 0));
    assert_eq!(told(&mut bench, OTHER), ["3 in 1.2"]);
    assert_eq!(told(&mut bench, ARM), ["free 5.0"]);
}

#[test]
fn what_a_part_reads_is_free_when_its_session_ends() {
    let mut bench = begin();
    bench.say(ARM, event(5, 0, 1));
    bench.say(MIND, back(1, 0));
    bench.say(ARM, event(5, 1, 2));
    bench.out.clear();
    bench.core.closed(OTHER);
    bench.gather();
    assert_eq!(told(&mut bench, ARM), ["free 5.0"]);
    // Who comes later gets the newest.
    bench.core.opened(OTHER, shares("other"));
    bench.say(OTHER, with_pools(Some(false)));
    assert_eq!(
        told(&mut bench, OTHER),
        ["pool 1 of 3 times 1000", "2 in 1.1"]
    );
}

#[test]
fn a_reader_that_shares_no_memory_gets_the_event_without_it() {
    let mut bench = begin();
    bench.core.closed(OTHER);
    bench.reader(OTHER, "other");
    bench.heard(OTHER);
    bench.say(ARM, event(5, 0, 1));
    bench.say(ARM, event(5, 1, 2));
    assert_eq!(told(&mut bench, OTHER), ["1", "2"]);
}

#[test]
fn a_new_pool_takes_the_place_of_the_last_and_what_is_read_goes_on() {
    let mut bench = begin();
    bench.say(ARM, event(5, 0, 1));
    told(&mut bench, MIND);
    bench.say(ARM, W::Pool(pool(6)));
    let memory: Vec<_> = bench
        .out
        .iter()
        .filter_map(|out| match out {
            Out::Memory { pool, of } => Some((*pool, *of)),
            _ => None,
        })
        .collect();
    assert_eq!(memory, [(1, None), (2, Some((ARM, 6)))]);
    bench.say(ARM, event(6, 0, 2));
    assert_eq!(told(&mut bench, MIND), ["closed 1"]);
    // Nobody writes the old pool any more, so the arm does not hear of its slots.
    bench.say(MIND, back(1, 0));
    assert_eq!(
        told(&mut bench, MIND),
        ["pool 2 of 3 times 1000", "2 in 2.0"]
    );
    assert_eq!(told(&mut bench, ARM), [""; 0]);
}

#[test]
fn the_pools_of_a_part_end_with_it() {
    let mut bench = begin();
    bench.say(ARM, event(5, 0, 1));
    told(&mut bench, MIND);
    bench.core.closed(ARM);
    bench.gather();
    assert_eq!(told(&mut bench, MIND), ["closed 1"]);
    bench.say(MIND, back(1, 0));
    arm_comes(&mut bench);
    bench.say(ARM, W::Pool(pool(5)));
    bench.say(ARM, event(5, 0, 2));
    assert_eq!(
        told(&mut bench, MIND),
        ["pool 2 of 3 times 1000", "2 in 2.0"]
    );
}

#[test]
fn who_says_what_cannot_be_of_a_pool_is_cut_off() {
    let wrong = [
        (ARM, W::Pool(pool(5))),
        (
            ARM,
            W::Pool(Pool {
                slots: 1,
                ..pool(6)
            }),
        ),
        (
            ARM,
            W::Pool(Pool {
                slots: 65,
                ..pool(6)
            }),
        ),
        (
            ARM,
            W::Pool(Pool {
                slot_bytes: 0,
                ..pool(6)
            }),
        ),
        (
            ARM,
            W::Pool(Pool {
                slot_bytes: (2 << 30) + 1,
                ..pool(6)
            }),
        ),
        (
            ARM,
            W::Pool(Pool {
                stream: BUMP,
                ..pool(6)
            }),
        ),
        (ARM, event(6, 0, 2)),
        (ARM, event(5, 3, 2)),
        // The newest event is in it.
        (ARM, event(5, 0, 2)),
        (MIND, back(1, 1)),
        (MIND, back(2, 0)),
    ];
    for (link, word) in wrong {
        let mut bench = begin();
        bench.say(ARM, event(5, 0, 1));
        bench.say(link, word.clone());
        for other in [ARM, MIND, OTHER] {
            assert_eq!(bench.core.session(other) == 0, other == link, "{word:?}");
        }
    }
}

#[test]
fn a_part_shares_memory_only_where_both_sides_can() {
    for (can, way) in [(true, false), (false, true)] {
        let mut bench = Bench::empty(vec![limb()]);
        bench.core.opened(
            ARM,
            Part {
                shares_memory: way,
                ..part("arm")
            },
        );
        let hello = if can {
            with_pools(None)
        } else {
            W::Hello(hello())
        };
        bench.say(ARM, hello);
        bench.say(ARM, register(0, vec![device(7, "left")]));
        bench.say(ARM, W::Pool(pool(5)));
        assert_eq!(bench.core.session(ARM), 0);
    }
}
