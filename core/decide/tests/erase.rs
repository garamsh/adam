// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Forgetting what a part remembers, and what things keep of its actions.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{ActionId, Lost, NotTaken, Out, Part, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{ARM, Bench, DIG, FEEL, MIND, act, device, ended, hello, limb, part, register, said};

fn mind_comes(bench: &mut Bench) {
    let remembers = Part {
        remembers: true,
        ..part("mind")
    };
    bench.core.opened(MIND, remembers);
    mind_says_hello(bench);
}

fn mind_says_hello(bench: &mut Bench) {
    let uses = vec![Use {
        kind: limb().name,
        holds: true,
        ..Use::default()
    }];
    let hello = Hello {
        can: vec![Addition::Memory.into()],
        uses,
        max_word: 8_192,
        ..hello()
    };
    bench.say(MIND, W::Hello(hello));
}

fn arm_comes(bench: &mut Bench, mark: u64, can_erase: bool) {
    bench.core.opened(ARM, part("arm"));
    let can = can_erase.then_some(Addition::Erase.into());
    let hello = Hello {
        can: can.into_iter().collect(),
        ..hello()
    };
    bench.say(ARM, W::Hello(hello));
    bench.say(ARM, register(mark, vec![device(7, "left")]));
}

fn mark(bench: &Bench) -> u64 {
    let mut marks = bench.disk.iter().filter_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    marks.next_back().unwrap()
}

fn origin(bench: &Bench) -> u64 {
    let records = bench.core.records();
    let mut origins = records.iter().filter_map(|record| match record {
        Record::Memory(memory) => Some(memory.origin),
        _ => None,
    });
    origins.next().unwrap()
}

/// A mind that has said, heard and done something: one action is over and another one runs.
fn begin(can_erase: bool) -> (Bench, u64) {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench, 0, can_erase);
    mind_comes(&mut bench);
    for key in ["a", "b"] {
        say(&mut bench, key, "secret").unwrap();
    }
    let keep = |number, snapshot| {
        W::Keep(Keep {
            number,
            snapshot,
            data: b"secret".to_vec(),
            inputs: vec![1],
            ..Keep::default()
        })
    };
    for word in [keep(1, false), keep(1, true), keep(2, false)] {
        bench.say(MIND, word);
    }
    let origin = origin(&bench);
    for number in [1, 2] {
        bench.say(MIND, W::Act(act(ActionId { origin, number }, DIG, &[])));
    }
    let over = ActionId { origin, number: 1 };
    bench.say(ARM, said(over, ended(Outcome::Done, Why::Unspecified)));
    bench.out.clear();
    (bench, origin)
}

fn say(bench: &mut Bench, key: &str, text: &str) -> Result<adam_core_decide::Taken, NotTaken> {
    let taken = bench.core.said("mind", key, "person", true, text.into());
    bench.gather();
    taken
}

fn forget(bench: &mut Bench) {
    assert!(bench.core.forget("mind").is_some());
    bench.gather();
}

fn left(bench: &Bench) -> Vec<&str> {
    bench.core.left_to_erase("mind").into_iter().collect()
}

/// The origins that the arm was told to erase since this was asked last.
fn erases(bench: &mut Bench) -> Vec<u64> {
    let heard = bench.heard(ARM).into_iter();
    let erases = heard.filter_map(|(_, word)| match word {
        W::Erase(erase) => Some(erase.origin),
        _ => None,
    });
    erases.collect()
}

/// Waits so many seconds, in which both parts are there and the arm answers every stop.
fn lives(bench: &mut Bench, seconds: u32) {
    for _ in 0..seconds {
        let epochs: Vec<u32> = bench
            .out
            .iter()
            .filter_map(|out| match out {
                Out::Send {
                    link: ARM, words, ..
                } => match &words[0].word {
                    Some(W::Stop(stop)) if stop.epoch != 0 => Some(stop.epoch),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        for epoch in epochs {
            bench.say(ARM, bench::stopped(epoch));
        }
        for link in [ARM, MIND] {
            bench.say(link, W::Alive(Alive::default()));
        }
        bench.wait(1_000);
    }
}

fn nothing_of_it_is_on(records: &[Record], before: u64) {
    for record in records {
        let text = format!("{record:?}");
        assert!(!text.contains("115, 101, 99, 114, 101, 116"), "{text}");
        match record {
            Record::Memory(memory) => assert_ne!(memory.origin, before),
            Record::Ended(end) => assert_ne!(end.id.origin, before),
            _ => {}
        }
    }
}

#[test]
fn a_part_that_is_forgotten_begins_anew_and_knows_nothing() {
    let (mut bench, before) = begin(true);
    forget(&mut bench);
    let lost = bench.out.iter().find_map(|out| match out {
        Out::Lost { link: MIND, why } => Some(why),
        _ => None,
    });
    assert_eq!(lost, Some(&Lost::Forgotten));
    assert_eq!(erases(&mut bench), [before]);
    bench.say(
        ARM,
        W::Erased(Erased {
            unit: 0,
            origin: before,
        }),
    );
    assert!(left(&bench).is_empty());
    // A new core does not know how many went without a record.
    for (starts_anew, next) in [(false, 1), (true, 1_025)] {
        bench.out.clear();
        if starts_anew {
            bench.restart();
            mind_comes(&mut bench);
        } else {
            mind_says_hello(&mut bench);
        }
        let heard: Vec<W> = bench
            .heard(MIND)
            .into_iter()
            .map(|(_, word)| word)
            .collect();
        assert!(matches!(&heard[0], W::Hello(hello) if hello.origin != before));
        assert!(matches!(
            heard.last(),
            Some(W::Ready(Ready { next_record: 1, next_action, .. })) if *next_action == next
        ));
        let something = |word: &W| matches!(word, W::Recall(_) | W::Input(_));
        assert!(!heard.iter().any(something), "{heard:?}");
        nothing_of_it_is_on(&bench.core.records(), before);
    }
    // What was said is known by its key, and no number comes twice.
    for (key, number) in [("a", 1), ("b", 2)] {
        assert_eq!(say(&mut bench, key, "secret").unwrap().number, number);
    }
    // Once it is forgotten, its key stands for it with whatever content, and nothing is said.
    assert_eq!(say(&mut bench, "b", "other").unwrap().number, 2);
    assert_eq!(say(&mut bench, "c", "new").unwrap().number, 3);
    // The same numbers of actions are new ones.
    let after = origin(&bench);
    assert_ne!(after, before);
    assert_eq!(bench.core.open().count(), 0);
}

#[test]
fn a_part_of_which_nothing_is_kept_has_nothing_to_forget() {
    let mut bench = Bench::new();
    assert_eq!(bench.core.forget("arm"), None);
    assert_ne!(bench.core.session(ARM), 0);
}

#[test]
fn an_erase_goes_again_until_it_is_answered() {
    let (mut bench, before) = begin(true);
    bench.writes = false;
    forget(&mut bench);
    lives(&mut bench, 1);
    assert_eq!(erases(&mut bench), [0; 0], "the disk does not hold it yet");
    bench.write();
    bench.writes = true;
    bench.gather();
    assert_eq!(erases(&mut bench), [before]);
    lives(&mut bench, 29);
    assert_eq!(erases(&mut bench), [0; 0], "one is enough for a while");
    lives(&mut bench, 2);
    assert_eq!(erases(&mut bench), [before]);
    let mark = mark(&bench);
    arm_comes(&mut bench, mark, true);
    assert_eq!(erases(&mut bench), [before], "it may have been lost");
    for shortest in [false, true] {
        if shortest {
            bench.disk = bench.core.records();
        }
        bench.restart();
        assert_eq!(left(&bench), ["arm"]);
        arm_comes(&mut bench, mark, true);
        assert_eq!(erases(&mut bench), [before], "the core died");
    }
    // Not what was asked.
    bench.say(ARM, W::Erased(Erased { unit: 0, origin: 9 }));
    assert_eq!(left(&bench), ["arm"]);
    bench.say(
        ARM,
        W::Erased(Erased {
            unit: 0,
            origin: before,
        }),
    );
    assert!(left(&bench).is_empty());
    assert_eq!(bench.core.open().count(), 0, "what ran is ended with it");
    bench.restart();
    arm_comes(&mut bench, mark, true);
    lives(&mut bench, 40);
    assert_eq!(erases(&mut bench), [0; 0]);
}

#[test]
fn a_unit_that_cannot_erase_is_left_as_long_as_something_runs_there() {
    let (mut bench, origin) = begin(false);
    forget(&mut bench);
    let runs = ActionId { origin, number: 2 };
    let heard = bench.heard(ARM);
    let stops = |word: &W| matches!(word, W::Stop(Stop { what: Some(stop::What::One(one)), .. }) if one.key == Some(runs.into()));
    assert!(heard.iter().any(|(_, word)| stops(word)));
    assert!(!heard.iter().any(|(_, word)| matches!(word, W::Erase(_))));
    assert_eq!(left(&bench), ["arm"]);
    bench.say(ARM, said(runs, ended(Outcome::Stopped, Why::Unspecified)));
    lives(&mut bench, 1);
    assert!(left(&bench).is_empty());
}

#[test]
fn a_unit_that_is_away_is_named_until_it_is_back() {
    for forgets_too in [false, true] {
        let (mut bench, before) = begin(true);
        bench.core.closed(ARM);
        forget(&mut bench);
        lives(&mut bench, 100);
        assert_eq!(left(&bench), ["arm"]);
        let mark = if forgets_too { 0 } else { mark(&bench) };
        arm_comes(&mut bench, mark, true);
        if forgets_too {
            // Who lost its memory has nothing to erase.
            assert_eq!(erases(&mut bench), [0; 0]);
        } else {
            assert_eq!(erases(&mut bench), [before]);
            bench.say(
                ARM,
                W::Erased(Erased {
                    unit: 0,
                    origin: before,
                }),
            );
        }
        assert!(left(&bench).is_empty(), "{forgets_too}");
    }
}

#[test]
fn what_is_said_behind_it_is_not_forgotten() {
    let (mut bench, before) = begin(true);
    bench.writes = false;
    forget(&mut bench);
    say(&mut bench, "c", "new").unwrap();
    mind_says_hello(&mut bench);
    assert_eq!(
        bench.heard(MIND).len(),
        1,
        "a Bye, and nothing before the disk holds it"
    );
    // The disk takes what came behind it first.
    let (ticket, record) = bench.waiting.remove(0);
    assert!(matches!(record, Record::Forget { .. }));
    bench.core.not_written(ticket, record);
    bench.write();
    bench.wait(1_500);
    bench.write();
    bench.writes = true;
    bench.gather();
    let new = |bench: &mut Bench| {
        let heard = bench.heard(MIND).into_iter();
        let inputs = heard.filter_map(|(_, word)| match word {
            W::Input(input) => Some(input.number),
            _ => None,
        });
        inputs.collect::<Vec<_>>()
    };
    assert_eq!(new(&mut bench), [3]);
    bench.restart();
    mind_comes(&mut bench);
    assert_eq!(new(&mut bench), [3]);
    nothing_of_it_is_on(&bench.core.records(), before);
}

/// The core is killed right before or right after its n-th write, for each n, while it forgets. Before the first
/// write all is as it was, and after it the rest is done.
#[test]
fn a_core_that_dies_while_it_forgets_goes_on_with_it() {
    for at in 0..8 {
        let (mut bench, before) = begin(true);
        let mark = mark(&bench);
        bench.writes = false;
        assert!(bench.core.forget("mind").is_some());
        bench.gather();
        let mut is_begun = false;
        for write in 0.. {
            if write == at || bench.waiting.is_empty() {
                break;
            }
            let (ticket, record) = bench.waiting.remove(0);
            is_begun |= matches!(record, Record::Forget { .. });
            bench.disk.push(record);
            bench.core.written(ticket);
            bench.gather();
            if !erases(&mut bench).is_empty() {
                bench.say(
                    ARM,
                    W::Erased(Erased {
                        unit: 0,
                        origin: before,
                    }),
                );
            }
        }
        bench.restart();
        bench.writes = true;
        arm_comes(&mut bench, mark, true);
        if !is_begun {
            assert_eq!(origin(&bench), before);
            assert!(left(&bench).is_empty());
            continue;
        }
        if !left(&bench).is_empty() {
            assert_eq!(erases(&mut bench), [before], "killed at {at}");
            bench.say(
                ARM,
                W::Erased(Erased {
                    unit: 0,
                    origin: before,
                }),
            );
        }
        assert!(left(&bench).is_empty());
        nothing_of_it_is_on(&bench.core.records(), before);
        assert_eq!(bench.core.open().count(), 0);
    }
}

#[test]
fn what_is_open_of_something_forgotten_has_to_stop_after_a_start_too() {
    let (mut bench, origin) = begin(true);
    bench.writes = false;
    forget(&mut bench);
    bench.disk.push(bench.waiting[0].1.clone());
    bench.restart();
    let runs = ActionId { origin, number: 2 };
    assert!(bench.core.records().contains(&Record::Stopped(runs)));
}

#[test]
fn a_unit_is_found_by_any_action_that_went_to_it() {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench, 0, true);
    mind_comes(&mut bench);
    let origin = origin(&bench);
    for number in [1, 2] {
        let id = ActionId { origin, number };
        bench.say(MIND, W::Act(act(id, FEEL, &[])));
        bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
        let keep = Keep {
            number,
            settles: vec![id.into()],
            ..Keep::default()
        };
        bench.say(MIND, W::Keep(keep));
    }
    let feels = bench
        .disk
        .iter()
        .filter(|one| matches!(one, Record::Opened(_)));
    assert_eq!(feels.count(), 1, "only the first has to be on the disk");
    for shortest in [false, true] {
        if shortest {
            bench.disk = bench.core.records();
        }
        bench.restart();
    }
    mind_comes(&mut bench);
    forget(&mut bench);
    assert_eq!(left(&bench), ["arm"]);
}

#[test]
fn no_unit_erases_before_that_is_on_the_disk() {
    let (mut bench, first) = begin(true);
    forget(&mut bench);
    bench.say(
        ARM,
        W::Erased(Erased {
            unit: 0,
            origin: first,
        }),
    );
    mind_says_hello(&mut bench);
    lives(&mut bench, 1);
    let second = origin(&bench);
    bench.say(
        MIND,
        W::Act(act(
            ActionId {
                origin: second,
                number: 1,
            },
            DIG,
            &[],
        )),
    );
    // The first is still asked for elsewhere, and the second is not written.
    bench.out.clear();
    bench.writes = false;
    forget(&mut bench);
    mind_says_hello(&mut bench);
    assert!(bench.core.forget("mind").is_some());
    bench.gather();
    let at = bench
        .waiting
        .iter()
        .rposition(|(_, one)| matches!(one, Record::Forget { .. }));
    let (ticket, record) = bench.waiting.remove(at.unwrap());
    bench.core.written(ticket);
    bench.gather();
    assert!(matches!(record, Record::Forget { .. }));
    assert_eq!(erases(&mut bench), [0; 0]);
    assert_eq!(left(&bench), ["arm"]);
    bench.write();
    bench.gather();
    assert_eq!(erases(&mut bench), [second]);
}

#[test]
fn a_unit_that_has_to_erase_is_not_forgotten_for_a_new_one() {
    let (mut bench, origin) = begin(true);
    // Nothing is open there.
    let runs = ActionId { origin, number: 2 };
    bench.say(ARM, said(runs, ended(Outcome::Done, Why::Unspecified)));
    bench.core.closed(ARM);
    forget(&mut bench);
    bench.core.opened(ARM, part("arm"));
    bench.say(ARM, W::Hello(hello()));
    bench.out.clear();
    for number in 1..=64 {
        let unit = Unit {
            number,
            name: format!("u{number}"),
            ..Unit::default()
        };
        let devices = vec![device(number, "left")];
        bench.say(
            ARM,
            W::Register(Register {
                unit: Some(unit),
                devices,
                more: false,
            }),
        );
    }
    let heard = bench.heard(ARM).into_iter();
    let taken = heard.filter(|(_, word)| matches!(word, W::Registered(one) if one.taken));
    assert_eq!(taken.count(), 63);
    assert_eq!(left(&bench), ["arm"]);
}

#[test]
fn what_the_disk_refused_of_something_forgotten_is_not_written() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    mind_comes(&mut bench);
    bench.core.halt("host", "");
    bench.gather();
    // The memory and the input that says so are refused, and the halt is taken.
    for (ticket, record) in std::mem::take(&mut bench.waiting) {
        match record {
            Record::Halted { .. } => bench.core.written(ticket),
            record => bench.core.not_written(ticket, record),
        }
    }
    forget(&mut bench);
    bench.wait(2_000);
    let given: Vec<Record> = bench.waiting.iter().map(|(_, one)| one.clone()).collect();
    assert!(matches!(given[..], [Record::Forget { .. }]), "{given:?}");
}

/// The disk holds the memory before only when that was forgotten, so the part has to wait for the new one.
#[test]
fn a_part_waits_for_the_memory_that_it_begins_with() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    mind_comes(&mut bench);
    forget(&mut bench);
    bench.out.clear();
    let (ticket, record) = bench.waiting.remove(0);
    assert!(matches!(record, Record::Memory(_)));
    bench.core.written(ticket);
    bench.gather();
    assert_eq!(bench.heard(MIND).len(), 0);
    bench.write();
    bench.gather();
    assert_ne!(bench.core.session(MIND), 0);
}

#[test]
fn a_part_that_the_spec_drops_keeps_its_memory_and_nobody_waits_for_it() {
    let (mut bench, before) = begin(true);
    bench.core.closed(MIND);
    bench.gather();
    assert!(!bench.core.is_idle());
    bench.core.retire("mind");
    bench.gather();
    let runs = ActionId {
        origin: before,
        number: 2,
    };
    bench.say(ARM, said(runs, ended(Outcome::Stopped, Why::Unspecified)));
    assert!(bench.core.is_idle());
    mind_comes(&mut bench);
    assert!(!bench.core.is_idle());
    assert_eq!(origin(&bench), before);
    bench.say(
        MIND,
        W::Act(act(
            ActionId {
                origin: before,
                number: 1,
            },
            DIG,
            &[],
        )),
    );
    let report = bench.reports(
        MIND,
        ActionId {
            origin: before,
            number: 1,
        },
    );
    assert_eq!(bench::why(&report[0]).0, Some(Outcome::Done));
}

/// The actions that the arm was told to forget since this was asked last.
fn settles(bench: &mut Bench) -> Vec<ActionId> {
    let heard = bench.heard(ARM).into_iter();
    let keys = heard.flat_map(|(_, word)| match word {
        W::Settle(settle) => settle.keys,
        _ => Vec::new(),
    });
    keys.map(ActionId::from).collect()
}

#[test]
fn nothing_is_settled_before_the_disk_holds_the_forgetting() {
    let (mut bench, origin) = begin(true);
    let [over, runs] = [1, 2].map(|number| ActionId { origin, number });
    bench.writes = false;
    forget(&mut bench);
    let end = || said(runs, ended(Outcome::Done, Why::Unspecified));
    bench.say(ARM, end());
    // The disk takes all but the forgetting.
    for (ticket, record) in std::mem::take(&mut bench.waiting) {
        match record {
            Record::Forget { .. } => bench.core.not_written(ticket, record),
            record => {
                bench.disk.push(record);
                bench.core.written(ticket);
            }
        }
    }
    bench.gather();
    // The arm says again what was not settled.
    for id in [over, runs] {
        bench.say(ARM, said(id, ended(Outcome::Done, Why::Unspecified)));
    }
    assert_eq!(settles(&mut bench), []);
    bench.writes = true;
    lives(&mut bench, 2);
    let mut settled = settles(&mut bench);
    settled.sort();
    settled.dedup();
    assert_eq!(settled, [over, runs]);
}

#[test]
fn an_older_forgetting_never_takes_the_place_of_a_newer_one() {
    for second_is_refused_too in [false, true] {
        let (mut bench, before) = begin(true);
        bench.writes = false;
        forget(&mut bench);
        let refuse = |bench: &mut Bench| {
            for (ticket, record) in std::mem::take(&mut bench.waiting) {
                bench.core.not_written(ticket, record);
            }
        };
        refuse(&mut bench);
        forget(&mut bench);
        if second_is_refused_too {
            refuse(&mut bench);
            lives(&mut bench, 2);
            let given = bench.waiting.iter().map(|(_, record)| record);
            let of: Vec<Option<u64>> = given
                .filter_map(|record| match record {
                    Record::Forget { erasure, .. } => Some(Some(erasure.origin)),
                    Record::Erase(_) => Some(None),
                    _ => None,
                })
                .collect();
            assert!(
                matches!(of[..], [Some(origin)] if origin != before),
                "the newer memory goes first: {of:?}"
            );
            bench.write();
        }
        bench.writes = true;
        bench.gather();
        lives(&mut bench, 3);
        mind_says_hello(&mut bench);
        let keep = Keep {
            number: 1,
            data: b"new".to_vec(),
            ..Keep::default()
        };
        bench.say(MIND, W::Keep(keep));
        let now = origin(&bench);
        lives(&mut bench, 3);
        assert!(erases(&mut bench).contains(&before));
        bench.restart();
        assert_eq!(origin(&bench), now);
        assert_eq!(left(&bench), ["arm"]);
        let records = bench.core.records();
        let is_state = |record: &Record| matches!(record, Record::State(_));
        assert!(records.iter().any(is_state), "the state is gone");
    }
}
