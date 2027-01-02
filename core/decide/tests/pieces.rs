// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Pieces of an action: what goes, what waits for a slow reader, and what is left out.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/kinds.rs"]
mod kinds;
#[path = "body/package.rs"]
#[expect(dead_code, reason = "the kind of one limb is for other tests")]
mod package;

use adam_core_decide::{ActionId, Lane, Lost, Out, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{ARM, Bench, MIND, act, ended, hello, limits, part, register, said, why};
use kinds::kinds;

const FILL: u32 = 1;
const STEER: u32 = 2;
const LOOK: u32 = 3;

fn hose() -> Device {
    let kind = kinds()
        .into_iter()
        .find(|kind| kind.name == "never.seen/hose/v1");
    Device {
        kind: Some(kind.unwrap().version()),
        limits: Some(Limits {
            max_ahead: 1_000,
            ..limits()
        }),
        ..bench::device(7, "left")
    }
}

fn with_flow(room: u32) -> Hello {
    Hello {
        can: vec![Addition::Flow.into()],
        room,
        ..hello()
    }
}

fn arm_comes(bench: &mut Bench, room: u32, mark: u64) {
    bench.core.opened(ARM, part("arm"));
    bench.say(ARM, W::Hello(with_flow(room)));
    bench.say(ARM, register(mark, vec![hose()]));
}

fn mind_comes(bench: &mut Bench, room: u32) -> ActionId {
    bench.core.opened(MIND, part("mind"));
    let uses = vec![Use {
        kind: "never.seen/hose/v1".into(),
        holds: true,
        ..Use::default()
    }];
    bench.say(
        MIND,
        W::Hello(Hello {
            uses,
            ..with_flow(room)
        }),
    );
    ActionId {
        origin: bench.origin(MIND),
        number: 1,
    }
}

/// An arm and a mind with this much room, and an action of this type that runs.
fn running(rooms: (u32, u32), kind: u32) -> (Bench, ActionId) {
    let mut bench = Bench::empty(kinds());
    arm_comes(&mut bench, rooms.0, 0);
    let id = mind_comes(&mut bench, rooms.1);
    bench.say(MIND, W::Act(act(id, kind, &[])));
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    bench.out.clear();
    (bench, id)
}

fn bytes(id: ActionId, position: u64, data: &[u8]) -> Piece {
    Piece {
        key: Some(id.into()),
        position,
        data: data.to_vec(),
        ..Piece::default()
    }
}

/// The `n`th direction to steer to.
fn aim(id: ActionId, n: u64) -> Piece {
    Piece {
        count: 1,
        ..bytes(id, n, &[8, 1 + n as u8 % 90])
    }
}

fn reached(id: ActionId, position: u64) -> W {
    W::Reached(Reached {
        key: Some(id.into()),
        retry: 0,
        position,
    })
}

fn pieces(bench: &mut Bench, link: LinkId) -> Vec<(Lane, Piece)> {
    let pieces = bench
        .heard(link)
        .into_iter()
        .filter_map(|(lane, word)| match word {
            W::Piece(piece) => Some((lane, piece)),
            _ => None,
        });
    pieces.collect()
}

type LinkId = adam_core_decide::LinkId;

fn positions(bench: &mut Bench, link: LinkId) -> Vec<u64> {
    pieces(bench, link)
        .iter()
        .map(|(_, piece)| piece.position)
        .collect()
}

#[test]
fn every_piece_goes_once_and_waits_for_room() {
    // Room for two pieces of 84 bytes.
    let (mut bench, id) = running((200, 0), FILL);
    for at in 0..5 {
        bench.say(MIND, W::Piece(bytes(id, at * 84, &[at as u8; 84])));
    }
    let first = pieces(&mut bench, ARM);
    assert!(first.iter().all(|(lane, _)| *lane == Lane::Sure));
    assert_eq!(
        first.iter().map(|(_, p)| p.position).collect::<Vec<_>>(),
        [0, 84]
    );
    // Half a piece makes no room.
    bench.say(ARM, reached(id, 42));
    assert_eq!(positions(&mut bench, ARM), []);
    assert!(matches!(&bench.heard(MIND)[..], [(Lane::Newest, W::Reached(r))] if r.position == 42));
    bench.say(ARM, reached(id, 168));
    let next = pieces(&mut bench, ARM);
    assert_eq!(
        next.iter().map(|(_, p)| p.data[0]).collect::<Vec<_>>(),
        [2, 3]
    );
    // Nobody applies what was not sent.
    bench.say(ARM, reached(id, 1_000_000));
    assert!(matches!(&bench.heard(MIND)[..], [_, (_, W::Reached(r))] if r.position == 336));
}

#[test]
fn a_piece_is_cut_to_what_its_reader_takes() {
    let (mut bench, id) = running((1_000, 0), FILL);
    bench.say(
        ARM,
        W::Hello(Hello {
            max_word: 256,
            ..with_flow(100)
        }),
    );
    bench.say(ARM, register(0, vec![hose()]));
    let id = ActionId { number: 2, ..id };
    bench.say(MIND, W::Act(act(id, FILL, &[])));
    let data: Vec<u8> = (0..250).collect();
    bench.say(
        MIND,
        W::Piece(Piece {
            last: true,
            ..bytes(id, 0, &data)
        }),
    );
    let mut got: Vec<u8> = Vec::new();
    for _ in 0..10 {
        for (_, piece) in pieces(&mut bench, ARM) {
            assert_eq!(piece.position, got.len() as u64);
            got.extend(&piece.data);
            assert!(piece.data.len() + 16 <= 100);
            assert_eq!(piece.last, got.len() == data.len());
        }
        bench.say(ARM, reached(id, got.len() as u64));
    }
    assert_eq!(got, data);
}

#[test]
fn of_directions_only_the_newest_waits() {
    let (mut bench, id) = running((40, 0), STEER);
    for n in 0..8 {
        bench.say(MIND, W::Piece(aim(id, n)));
    }
    let first = pieces(&mut bench, ARM);
    assert!(
        matches!(&first[..], [(Lane::Newest, a), (Lane::Newest, b)] if (a.position, b.position) == (0, 1))
    );
    bench.say(ARM, reached(id, 2));
    assert_eq!(positions(&mut bench, ARM), [7]);
    // One that comes late is left out, and the last one is never lost.
    bench.say(MIND, W::Piece(aim(id, 5)));
    bench.say(ARM, reached(id, 8));
    assert_eq!(positions(&mut bench, ARM), []);
    bench.say(
        MIND,
        W::Piece(Piece {
            last: true,
            ..aim(id, 8)
        }),
    );
    assert!(matches!(&pieces(&mut bench, ARM)[..], [(Lane::Sure, last)] if last.last));
}

#[test]
fn a_piece_from_further_on_takes_the_place_of_what_is_behind_it() {
    let (mut bench, id) = running((40, 0), STEER);
    let steps = |position| Piece {
        count: 50,
        ..aim(id, position)
    };
    for position in [0, 10, 20] {
        bench.say(MIND, W::Piece(steps(position)));
    }
    assert_eq!(positions(&mut bench, ARM), [0, 10]);
    // The first is over where the second begins, and not at its own end.
    bench.say(ARM, reached(id, 10));
    assert_eq!(positions(&mut bench, ARM), [20]);
}

#[test]
fn an_action_ends_with_a_piece_that_is_wrong_and_its_sender_hears_which() {
    let wrong: [(u32, Piece); 4] = [
        (FILL, bytes(ActionId::default(), 1, b"gap")),
        (FILL, bytes(ActionId::default(), 0, b"")),
        (
            STEER,
            Piece {
                data: vec![8, 91],
                ..aim(ActionId::default(), 0)
            },
        ),
        (
            STEER,
            Piece {
                data: vec![16, 1],
                ..aim(ActionId::default(), 0)
            },
        ),
    ];
    for (kind, piece) in wrong {
        let (mut bench, id) = running((200, 0), kind);
        let key = Some(id.into());
        bench.say(
            MIND,
            W::Piece(Piece {
                key,
                ..piece.clone()
            }),
        );
        let heard = bench.heard(ARM);
        assert!(!heard.iter().any(|(_, word)| matches!(word, W::Piece(_))));
        assert!(
            heard.iter().any(|(_, word)| matches!(word, W::Stop(_))),
            "{piece:?}"
        );
        bench.say(ARM, said(id, ended(Outcome::Stopped, Why::Stopped)));
        let last = bench.reports(MIND, id).pop().unwrap();
        assert_eq!(why(&last), (Some(Outcome::Stopped), Why::BadPiece));
        assert_ne!(bench.core.session(MIND), 0);
    }
    // One that waits never begins.
    let (mut bench, id) = running((200, 0), FILL);
    let id = ActionId { number: 2, ..id };
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, FILL, &[])));
    bench.say(MIND, W::Piece(bytes(id, 5, b"gap")));
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::Invalid));
    bench.write();
    bench.gather();
    assert!(
        !bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)))
    );
}

#[test]
fn who_sends_more_than_it_may_breaks_the_contract() {
    // The device takes 1,000 ahead, and the core holds 4,096 bytes of each part.
    let (mut bench, id) = running((100, 0), FILL);
    bench.say(MIND, W::Piece(bytes(id, 0, &[0; 1_000])));
    assert_ne!(bench.core.session(MIND), 0);
    bench.say(MIND, W::Piece(bytes(id, 1_000, &[0; 1])));
    assert_eq!(bench.core.session(MIND), 0);

    let (mut bench, id) = running((0, 100), FILL);
    bench.say(ARM, W::Piece(bytes(id, 0, &[0; 4_080])));
    assert_ne!(bench.core.session(ARM), 0);
    bench.say(ARM, W::Piece(bytes(id, 4_080, &[0; 1])));
    let broken = Out::Lost {
        link: ARM,
        why: Lost::Broken("more pieces are on their way than the core has room for".into()),
    };
    assert!(bench.out.contains(&broken));
}

#[test]
fn a_late_piece_of_who_held_the_device_is_not_used() {
    let (mut bench, id) = running((1_000, 0), FILL);
    bench.say(MIND, W::Piece(bytes(id, 0, b"now")));
    assert_eq!(positions(&mut bench, ARM), [0]);
    // It lets go, and its pieces are still on their way.
    let what = Some(stop::What::Release(StopRelease {
        devices: vec![1],
        ..StopRelease::default()
    }));
    bench.say(MIND, W::Stop(Stop { what, epoch: 0 }));
    bench.say(MIND, W::Piece(bytes(id, 3, b"late")));
    assert_eq!(positions(&mut bench, ARM), []);
    assert_ne!(bench.core.session(MIND), 0);

    // Another one comes, and knows the name of the action.
    let (mut bench, id) = running((1_000, 0), FILL);
    bench.core.closed(MIND);
    mind_comes(&mut bench, 0);
    bench.say(MIND, W::Piece(bytes(id, 0, b"late")));
    assert_eq!(positions(&mut bench, ARM), []);
}

#[test]
fn pieces_come_right_behind_their_action_and_wait_with_it() {
    let mut bench = Bench::empty(kinds());
    arm_comes(&mut bench, 1_000, 0);
    let id = mind_comes(&mut bench, 0);
    bench.out.clear();
    bench.writes = false;
    bench.say(MIND, W::Act(act(id, FILL, &[])));
    bench.say(MIND, W::Piece(bytes(id, 0, b"one")));
    bench.say(MIND, W::Piece(bytes(id, 3, b"two")));
    assert_eq!(bench.heard(ARM), []);
    bench.write();
    bench.gather();
    let heard: Vec<W> = bench.heard(ARM).into_iter().map(|(_, word)| word).collect();
    assert!(
        matches!(&heard[..], [W::Act(_), W::Piece(a), W::Piece(b)] if a.data == b"one" && b.data == b"two")
    );
}

#[test]
fn the_end_comes_behind_all_that_was_given() {
    let (mut bench, id) = running((0, 100), LOOK);
    for at in 0..3 {
        bench.say(ARM, W::Piece(bytes(id, at * 80, &[at as u8; 80])));
    }
    bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    let mut got = Vec::new();
    for at in 1..=3 {
        for (_, word) in bench.heard(MIND) {
            match word {
                W::Piece(piece) => got.push(piece.data[0]),
                W::Report(_) => got.push(99),
                other => panic!("{other:?}"),
            }
        }
        bench.say(MIND, reached(id, at * 80));
    }
    assert_eq!(got, [0, 1, 2, 99]);
    assert_eq!(bench.core.open().count(), 0);
}

#[test]
fn output_that_leaves_something_out_goes_on_and_a_file_does_not() {
    for (kind, goes_on) in [(FILL, true), (LOOK, false)] {
        let (mut bench, id) = running((0, 1_000), kind);
        bench.say(ARM, W::Piece(bytes(id, 0, b"one")));
        bench.say(ARM, W::Piece(bytes(id, 10, b"two")));
        let expected: &[u64] = if goes_on { &[0, 10] } else { &[0] };
        assert_eq!(positions(&mut bench, MIND), expected);
        assert_eq!(bench.core.session(ARM) != 0, goes_on);
    }
}

#[test]
fn a_device_does_not_wait_for_a_reader_that_is_gone() {
    let (mut bench, id) = running((0, 20), LOOK);
    bench.say(ARM, W::Piece(bytes(id, 0, &[1; 50])));
    bench.heard(ARM);
    bench.core.closed(MIND);
    bench.gather();
    let reached = |bench: &mut Bench| {
        let all = bench
            .heard(ARM)
            .into_iter()
            .filter_map(|(_, word)| match word {
                W::Reached(reached) => Some(reached.position),
                _ => None,
            });
        all.collect::<Vec<u64>>()
    };
    assert_eq!(reached(&mut bench), [50]);
    bench.say(ARM, W::Piece(bytes(id, 50, &[1; 50])));
    assert_eq!(reached(&mut bench), [100]);
}

#[test]
fn after_a_loss_both_sides_go_on_behind_what_was_applied() {
    let (mut bench, id) = running((1_000, 30), FILL);
    for at in 0..3 {
        bench.say(MIND, W::Piece(bytes(id, at * 10, &[at as u8; 10])));
        bench.say(ARM, W::Piece(bytes(id, at * 10, &[at as u8; 10])));
    }
    assert_eq!(positions(&mut bench, ARM), [0, 10, 20]);
    assert_eq!(positions(&mut bench, MIND), [0]);
    bench.say(ARM, reached(id, 10));
    let mark = bench.disk.iter().find_map(|record| match record {
        adam_core_decide::Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    bench.core.closed(ARM);
    bench.say(MIND, W::Piece(bytes(id, 30, b"meanwhile")));
    arm_comes(&mut bench, 1_000, mark.unwrap());
    let asked = bench
        .heard(ARM)
        .into_iter()
        .find_map(|(_, word)| match word {
            W::Ask(ask) => Some(ask),
            W::Piece(_) => panic!("a piece before the answer"),
            _ => None,
        });
    // The mind was sent the first ten bytes alone.
    assert_eq!(asked.unwrap().from, 10);
    bench.say(ARM, said(id, report::What::Running(Running::default())));
    assert_eq!(positions(&mut bench, ARM), [10, 20, 30]);
    bench.say(ARM, W::Piece(bytes(id, 10, &[1; 10])));
    bench.say(MIND, reached(id, 10));
    assert_eq!(positions(&mut bench, MIND), [10]);
}

#[test]
fn a_long_flow_does_not_hold_up_a_short_one() {
    let (mut bench, fill) = running((360, 0), FILL);
    for at in 0..9 {
        bench.say(MIND, W::Piece(bytes(fill, at * 100, &[0; 100])));
    }
    let steer = ActionId { number: 2, ..fill };
    bench.say(MIND, W::Act(act(steer, STEER, &[])));
    bench.say(MIND, W::Piece(aim(steer, 0)));
    bench.heard(ARM);
    bench.say(ARM, reached(fill, 100));
    let next = pieces(&mut bench, ARM);
    assert_eq!(
        next[0].1.key,
        Some(steer.into()),
        "it goes before the rest of the long one"
    );
}

#[test]
fn an_action_with_pieces_needs_two_sides_that_know_them() {
    for (arm, mind, taken) in [
        (true, true, true),
        (false, true, false),
        (true, false, false),
    ] {
        let mut bench = Bench::empty(kinds());
        let flow = |knows| if knows { with_flow(1_000) } else { hello() };
        bench.core.opened(ARM, part("arm"));
        bench.say(ARM, W::Hello(flow(arm)));
        bench.say(ARM, register(0, vec![hose()]));
        bench.core.opened(MIND, part("mind"));
        let uses = vec![Use {
            kind: "never.seen/hose/v1".into(),
            holds: true,
            ..Use::default()
        }];
        bench.say(MIND, W::Hello(Hello { uses, ..flow(mind) }));
        let id = ActionId {
            origin: bench.origin(MIND),
            number: 1,
        };
        bench.say(MIND, W::Act(act(id, LOOK, &[])));
        let last = bench.reports(MIND, id).pop().unwrap();
        match taken {
            true => assert!(matches!(last, report::What::Sent(_))),
            false => assert_eq!(why(&last), (None, Why::NoType)),
        }
    }
}

#[test]
fn what_takes_pieces_does_not_go_on_after_a_start_of_the_core() {
    for (kind, stops) in [(FILL, true), (LOOK, false)] {
        let (bench, id) = running((200, 0), kind);
        let mut next = Bench::empty(kinds());
        next.disk = bench.disk.clone();
        next.restart_with(kinds());
        let records = next.core.records();
        assert_eq!(
            records.contains(&adam_core_decide::Record::Stopped(id)),
            stops
        );
    }
}

/// Random numbers that are the same each time for a seed.
struct Dice(u64);

impl Dice {
    fn below(&mut self, most: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        (self.0 >> 33) % most
    }
}

/// A side that sends bytes both ways as the contract asks, and one that reads them at its own pace, for many
/// sizes of room and with losses of the device's session at any moment.
#[test]
fn what_is_read_is_what_was_sent_whatever_the_room_and_the_losses() {
    const WHOLE: u64 = 5_000;
    let byte = |at: u64| (at * 7 % 251) as u8;
    let mut losses = 0;
    for seed in 0..100 {
        let mut dice = Dice(seed);
        let room = 17 + dice.below(300) as u32;
        let (mut bench, id) = running((room, 0), FILL);
        let mark = bench.disk.iter().find_map(|record| match record {
            adam_core_decide::Record::Unit { mark, .. } => Some(*mark),
            _ => None,
        });
        let (mut sent, mut told) = (0, 0);
        let mut got: Vec<u8> = Vec::new();
        // What the device holds and has not applied, as the core has to count it.
        let mut held: Vec<(u64, usize)> = Vec::new();
        let mut steps = 0;
        while told < WHOLE {
            steps += 1;
            assert!(
                steps < 200_000,
                "seed {seed}: stuck at {sent}, {told}, {}",
                got.len()
            );
            match dice.below(40) {
                0..20 => {
                    let size = (1 + dice.below(200)).min(WHOLE - sent);
                    // The limits of the device and of the core, for who counts each piece as 16 bytes more.
                    if size > 0 && sent + size <= told + 1_000 && sent - told < 400 {
                        let data: Vec<u8> = (sent..sent + size).map(byte).collect();
                        bench.say(MIND, W::Piece(bytes(id, sent, &data)));
                        sent += size;
                    }
                }
                20..39 => {
                    if !held.is_empty() {
                        let many = 1 + dice.below(held.len() as u64) as usize;
                        let (end, _) = held.drain(..many).next_back().unwrap();
                        bench.say(ARM, reached(id, end));
                    }
                }
                _ if dice.below(4) == 0 => {
                    losses += 1;
                    bench.core.closed(ARM);
                    bench.heard(ARM);
                    arm_comes(&mut bench, room, mark.unwrap());
                    bench.say(ARM, said(id, report::What::Running(Running::default())));
                }
                _ => {}
            }
            for (_, piece) in pieces(&mut bench, ARM) {
                let end = piece.position + piece.data.len() as u64;
                if end <= got.len() as u64 {
                    continue;
                }
                assert_eq!(piece.position, got.len() as u64, "seed {seed}");
                got.extend(&piece.data);
                held.push((end, piece.data.len() + 16));
                let all: usize = held.iter().map(|(_, size)| size).sum();
                assert!(
                    all <= room as usize,
                    "seed {seed}: {all} in a room of {room}"
                );
            }
            for (_, word) in bench.heard(MIND) {
                match word {
                    W::Reached(reached) => told = told.max(reached.position),
                    W::Bye(bye) => panic!("seed {seed}: {bye:?}"),
                    _ => {}
                }
            }
        }
        assert!(got.iter().copied().eq((0..WHOLE).map(byte)), "seed {seed}");
    }
    assert!(losses > 100, "{losses}");
}

#[test]
fn what_nobody_takes_is_left_out_at_last_and_holds_up_no_other() {
    for is_over in [true, false] {
        let (mut bench, id) = running((1_000, 20), LOOK);
        bench.say(ARM, W::Piece(bytes(id, 0, &[1; 4])));
        bench.say(ARM, W::Piece(bytes(id, 4, &[1; 4])));
        if is_over {
            bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
        }
        bench.heard(MIND);
        for _ in 0..61 {
            assert!(bench.core.open().count() == 1 && bench.reports(MIND, id).is_empty());
            for link in [ARM, MIND] {
                bench.say(link, W::Alive(Alive::default()));
            }
            bench.wait(10_000);
        }
        if !is_over {
            bench.say(ARM, said(id, ended(Outcome::Stopped, Why::Unspecified)));
        }
        let Some(report::What::Ended(end)) = bench.reports(MIND, id).pop() else {
            panic!("no end")
        };
        match is_over {
            true => {
                assert!(end.outcome() == Outcome::Done && end.text.ends_with("all that it gave)"))
            }
            false => assert_eq!(
                (end.outcome(), end.why()),
                (Outcome::Stopped, Why::BadPiece)
            ),
        }
        assert!(bench.core.is_idle());
    }
}

fn mark(bench: &Bench) -> u64 {
    let mut marks = bench.disk.iter().filter_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    marks.next_back().unwrap()
}

#[test]
fn an_end_and_what_was_given_before_it_are_told_without_the_device() {
    for comes_back in [false, true] {
        let (mut bench, id) = running((0, 100), LOOK);
        for at in 0..3 {
            bench.say(ARM, W::Piece(bytes(id, at * 80, &[at as u8; 80])));
        }
        bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
        let mark = mark(&bench);
        bench.core.closed(ARM);
        bench.gather();
        if comes_back {
            arm_comes(&mut bench, 0, mark);
        }
        for at in 0..2 {
            assert_eq!(positions(&mut bench, MIND), [at * 80], "{comes_back}");
            bench.say(MIND, reached(id, (at + 1) * 80));
        }
        let heard: Vec<W> = bench
            .heard(MIND)
            .into_iter()
            .map(|(_, word)| word)
            .collect();
        let [.., W::Piece(last), W::Report(report)] = &heard[..] else {
            panic!("{heard:?}")
        };
        assert_eq!(last.position, 160);
        let end = report.what.as_ref().unwrap();
        assert_eq!(why(end), (Some(Outcome::Done), Why::Unspecified));
    }
}

#[test]
fn a_word_of_pieces_from_before_a_start_of_the_core_is_no_mistake() {
    let (bench, id) = running((1_000, 1_000), FILL);
    let mark = mark(&bench);
    let mut next = Bench::empty(kinds());
    next.disk = bench.disk.clone();
    next.restart_with(kinds());
    arm_comes(&mut next, 1_000, mark);
    next.heard(ARM);
    next.say(ARM, reached(id, 0));
    next.say(ARM, W::Piece(bytes(id, 0, b"more")));
    assert_ne!(next.core.session(ARM), 0);
    let heard = next.heard(ARM);
    assert!(heard.iter().any(|(_, word)| *word == reached(id, 4)));
}
