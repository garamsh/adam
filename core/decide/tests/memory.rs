// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! What the core keeps of a part that remembers: nothing that was said is lost or comes twice, and the state is
//! the one that the part wrote.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use adam_core_decide::{
    Event as Event_, Input, InputWhat, NotTaken, Out, Part, Record, State, Taken,
};
use adam_link::word::Word as W;
use adam_link::{Input as Input_, *};
use bench::{ARM, Bench, GROW, MIND, act, hello, limb, part, said};

fn comes(bench: &mut Bench, max_word: u32) {
    bench.core.opened(
        MIND,
        Part {
            remembers: true,
            ..part("mind")
        },
    );
    bench.gather();
    let uses = vec![Use {
        kind: limb().name,
        holds: true,
        ..Use::default()
    }];
    let hello = Hello {
        can: vec![Addition::Memory.into()],
        uses,
        max_word,
        ..hello()
    };
    bench.say(MIND, W::Hello(hello));
}

/// A mind that has been told everything.
fn begin() -> Bench {
    let mut bench = Bench::new();
    comes(&mut bench, 8_192);
    // The arm answers that it has let go of what the mind before held.
    for (_, word) in bench.heard(ARM) {
        if let W::Stop(stop) = word {
            bench.say(ARM, bench::stopped(stop.epoch));
        }
    }
    bench.out.clear();
    bench
}

fn say(bench: &mut Bench, key: &str, text: &str) -> Result<Taken, NotTaken> {
    let taken = bench.core.said("mind", key, "person", true, text.into());
    bench.gather();
    taken
}

fn keep(number: u64, data: &str, inputs: &[u64]) -> Keep {
    Keep {
        number,
        data: data.into(),
        inputs: inputs.to_vec(),
        ..Keep::default()
    }
}

fn snapshot(number: u64, data: &str) -> Keep {
    Keep {
        snapshot: true,
        ..keep(number, data, &[])
    }
}

/// `Key.origin` of what the mind does.
fn origin(bench: &Bench) -> u64 {
    let records = bench.core.records();
    let mut origins = records.iter().filter_map(|record| match record {
        Record::Memory(memory) => Some(memory.origin),
        _ => None,
    });
    origins.next().unwrap()
}

/// What the mind heard of its memory, in order.
fn told(bench: &mut Bench) -> Vec<String> {
    let heard = bench
        .heard(MIND)
        .into_iter()
        .filter_map(|(_, word)| match word {
            W::Hello(_) => Some("hello".into()),
            W::Register(_) => Some("register".into()),
            W::Recall(recall) => {
                let what = if recall.snapshot {
                    "snapshot"
                } else {
                    "record"
                };
                Some(format!(
                    "{what} {} {}",
                    recall.number,
                    String::from_utf8(recall.data).unwrap()
                ))
            }
            W::Input(input) => Some(match input.what.unwrap() {
                input::What::Said(data) => format!(
                    "input {} {}",
                    input.number,
                    String::from_utf8(data).unwrap()
                ),
                input::What::Cancel(_) => format!("cancel {}", input.number),
                input::What::Halted(_) => format!("halted {}", input.number),
                input::What::Late(_) => format!("late {}", input.number),
            }),
            W::Ready(ready) => Some(format!("ready {}", ready.next_record)),
            W::Kept(kept) if kept.kept => Some(format!("kept {}", kept.number)),
            W::Kept(kept) => Some(format!("refused {} {:?}", kept.number, kept.why())),
            _ => None,
        });
    heard.collect()
}

#[test]
fn what_is_said_is_heard_once_it_is_on_the_disk_and_a_repeat_is_the_same() {
    let mut bench = begin();
    bench.writes = false;
    let first = say(&mut bench, "a", "one").unwrap();
    assert_eq!(first.number, 1);
    assert!(first.ticket.is_some());
    assert_eq!(say(&mut bench, "a", "one"), Ok(first));
    assert_eq!(told(&mut bench), [""; 0]);
    bench.write();
    bench.gather();
    assert_eq!(told(&mut bench), ["input 1 one"]);
    bench.writes = true;
    let again = Taken {
        number: 1,
        ticket: None,
    };
    assert_eq!(say(&mut bench, "a", "one"), Ok(again));
    bench.say(MIND, W::Keep(keep(1, "x", &[1])));
    // Also when the state holds it, and after a start.
    assert_eq!(say(&mut bench, "a", "one"), Ok(again));
    bench.restart();
    assert_eq!(say(&mut bench, "a", "one"), Ok(again));
    bench.disk = bench.core.records();
    bench.restart();
    assert_eq!(say(&mut bench, "a", "one"), Ok(again));
    assert_eq!(say(&mut bench, "", "two").unwrap().number, 2);
    assert_eq!(say(&mut bench, "", "two").unwrap().number, 3);
}

#[test]
fn a_key_names_one_thing_also_when_that_was_taken_in() {
    let mut bench = begin();
    say(&mut bench, "a", "one").unwrap();
    bench.core.cancel("mind", "b", "person").unwrap();
    bench.gather();
    for round in 0..3 {
        let other = Err(NotTaken::OtherUnderKey);
        assert_eq!(say(&mut bench, "a", "two"), other, "{round}");
        assert_eq!(bench.core.cancel("mind", "a", "person"), other);
        assert_eq!(say(&mut bench, "b", "one"), other);
        // The answer was lost, and the mind may be at the next task by now.
        let again = Taken {
            number: 2,
            ticket: None,
        };
        assert_eq!(bench.core.cancel("mind", "b", "person"), Ok(again));
        if round == 0 {
            bench.say(MIND, W::Keep(keep(1, "x", &[1, 2])));
        } else {
            bench.disk = bench.core.records();
            bench.restart();
        }
    }
    let next = bench.core.cancel("mind", "c", "person").unwrap();
    assert_eq!(next.number, 3);
    assert_eq!(bench.core.cancel("mind", "d", "person").unwrap().number, 4);
}

#[test]
fn a_name_as_long_as_the_body_contract_allows_goes_on_whole() {
    let mut bench = begin();
    let name = "가".repeat(85) + "a";
    assert_eq!(name.len(), 256);
    bench
        .core
        .said("mind", "", &name, true, b"x".to_vec())
        .unwrap();
    bench.gather();
    let heard = bench.heard(MIND);
    let [(_, W::Input(input))] = &heard[..] else {
        panic!("{heard:?}")
    };
    assert_eq!(input.source, name);
    let longer = bench
        .core
        .said("mind", "", &(name + "a"), true, b"x".to_vec());
    assert_eq!(longer, Err(NotTaken::TooLarge));
}

#[test]
fn what_the_disk_refuses_was_not_said() {
    let mut bench = begin();
    bench.writes = false;
    say(&mut bench, "a", "one").unwrap();
    let (ticket, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record);
    bench.wait(2_000);
    assert_eq!(bench.waiting, []);
    bench.writes = true;
    assert_eq!(say(&mut bench, "a", "one").unwrap().number, 2);
    assert_eq!(told(&mut bench), ["input 2 one"]);
}

#[test]
fn a_part_hears_first_its_state_then_its_devices_then_what_was_said_meanwhile() {
    let mut bench = begin();
    bench.say(MIND, W::Keep(keep(1, "one", &[])));
    bench.say(MIND, W::Keep(keep(2, "two", &[])));
    bench.say(MIND, W::Keep(snapshot(1, "up to one")));
    assert_eq!(told(&mut bench), ["kept 1", "kept 2", "kept 1"]);
    bench.core.closed(MIND);
    say(&mut bench, "a", "while it was away").unwrap();
    let all = [
        "hello",
        "snapshot 1 up to one",
        "record 2 two",
        "register",
        "input 1 while it was away",
        "ready 3",
    ];
    comes(&mut bench, 8_192);
    assert_eq!(told(&mut bench), all);
    // And the same after a start of the core, before any device is back.
    bench.restart();
    comes(&mut bench, 8_192);
    assert_eq!(told(&mut bench), all);
}

#[test]
fn the_origin_of_a_part_is_on_the_disk_before_the_part_hears_it_and_stays() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    comes(&mut bench, 8_192);
    assert_eq!(told(&mut bench), [""; 0]);
    bench.write();
    bench.gather();
    let origin = bench.origin(MIND);
    bench.writes = true;
    comes(&mut bench, 8_192);
    assert_eq!(bench.origin(MIND), origin);
    bench.restart();
    comes(&mut bench, 8_192);
    assert_eq!(bench.origin(MIND), origin);
}

#[test]
fn who_comes_while_its_state_is_written_hears_what_became_of_it() {
    for taken in [true, false] {
        let mut bench = begin();
        bench.writes = false;
        bench.say(MIND, W::Keep(keep(1, "one", &[])));
        bench.say(MIND, W::Keep(keep(2, "two", &[])));
        bench.core.closed(MIND);
        comes(&mut bench, 8_192);
        assert_eq!(told(&mut bench), [""; 0]);
        let (ticket, record) = bench.waiting.remove(0);
        match taken {
            true => bench.core.written(ticket),
            false => bench.core.not_written(ticket, record),
        }
        bench.gather();
        let heard = told(&mut bench);
        assert_eq!(heard.contains(&"record 1 one".to_string()), taken);
        assert_eq!(
            heard.last().unwrap(),
            if taken { "ready 2" } else { "ready 1" }
        );
        assert_eq!(bench.waiting, []);
    }
}

#[test]
fn a_write_is_answered_when_it_is_on_the_disk_and_refused_with_all_behind_it() {
    let mut bench = begin();
    bench.writes = false;
    for number in 1..=3 {
        bench.say(MIND, W::Keep(keep(number, "x", &[])));
    }
    assert_eq!(bench.waiting.len(), 1, "one after the other");
    let (ticket, _) = bench.waiting.remove(0);
    bench.core.written(ticket);
    bench.gather();
    assert_eq!(told(&mut bench), ["kept 1"]);
    let (ticket, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record);
    bench.gather();
    let no = ["refused 2 NoRoom", "refused 3 NoRoom"];
    assert_eq!(told(&mut bench), no);
    bench.writes = true;
    bench.say(MIND, W::Keep(keep(2, "y", &[])));
    assert_eq!(told(&mut bench), ["kept 2"]);
}

#[test]
fn a_write_that_is_not_the_next_or_settles_what_is_open_is_refused() {
    let mut bench = begin();
    bench.say(MIND, W::Keep(keep(2, "x", &[])));
    bench.say(MIND, W::Keep(keep(1, "x", &[])));
    bench.say(MIND, W::Keep(keep(1, "x", &[])));
    bench.say(MIND, W::Keep(snapshot(2, "x")));
    bench.say(MIND, W::Keep(snapshot(1, "x")));
    bench.say(MIND, W::Keep(snapshot(0, "x")));
    let number = [
        "refused 2 Number",
        "kept 1",
        "refused 1 Number",
        "refused 2 Number",
        "kept 1",
        "refused 0 Number",
    ];
    assert_eq!(told(&mut bench), number);

    let id = adam_core_decide::ActionId {
        origin: origin(&bench),
        number: 1,
    };
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    bench.out.clear();
    let settles = Keep {
        settles: vec![id.into()],
        ..keep(2, "x", &[])
    };
    bench.say(MIND, W::Keep(settles.clone()));
    assert_eq!(told(&mut bench), ["refused 2 OpenKey"]);
    let end = report::What::Ended(Ended {
        outcome: Outcome::Done.into(),
        ..Ended::default()
    });
    bench.say(ARM, said(id, end));
    bench.say(MIND, W::Keep(settles));
    assert_eq!(told(&mut bench), ["kept 2"]);
}

#[test]
fn what_a_part_cannot_say_ends_its_session() {
    let many = Keep {
        inputs: vec![1; 257],
        ..keep(1, "x", &[])
    };
    let foreign = Keep {
        settles: vec![Key {
            origin: 9,
            number: 1,
        }],
        ..keep(1, "x", &[])
    };
    for wrong in [many, foreign] {
        let mut bench = begin();
        bench.say(MIND, W::Keep(wrong));
        assert_eq!(bench.core.session(MIND), 0);
    }
    let mut bench = begin();
    bench.say(
        MIND,
        W::Keep(Keep {
            more: true,
            ..keep(1, "x", &[])
        }),
    );
    bench.say(MIND, W::Keep(keep(2, "x", &[])));
    assert_eq!(bench.core.session(MIND), 0);
    // The arm has no memory.
    for wrong in [W::Keep(keep(1, "x", &[])), W::Doing(Doing::default())] {
        let mut bench = begin();
        bench.say(ARM, wrong);
        assert_eq!(bench.core.session(ARM), 0);
    }
}

#[test]
fn large_things_go_in_several_words_both_ways() {
    let mut bench = begin();
    let large = "0123456789".repeat(3_000);
    for (at, some) in large.as_bytes().chunks(7_000).enumerate() {
        let more = (at + 1) * 7_000 < large.len();
        bench.say(
            MIND,
            W::Keep(Keep {
                data: some.to_vec(),
                more,
                ..keep(1, "", &[])
            }),
        );
    }
    assert_eq!(told(&mut bench), ["kept 1"]);
    say(&mut bench, "", &large).unwrap();
    bench.out.clear();
    comes(&mut bench, 8_192);
    let (mut recalled, mut heard, mut last) = (Vec::new(), Vec::new(), (true, true));
    for (_, word) in bench.heard(MIND) {
        assert!(
            Word {
                word: Some(word.clone())
            }
            .encoded_len()
                <= 8_192
        );
        match word {
            W::Recall(recall) => {
                recalled.extend(recall.data);
                last.0 = recall.more;
            }
            W::Input(Input_ {
                what: Some(input::What::Said(data)),
                more,
                ..
            }) => {
                heard.extend(data);
                last.1 = more;
            }
            _ => {}
        }
    }
    assert_eq!(
        (recalled, heard, last),
        (large.clone().into(), large.into(), (false, false))
    );
}

#[test]
fn what_a_part_does_not_take_in_has_a_limit_and_a_halt_gets_through() {
    let mut bench = begin();
    assert_eq!(
        say(&mut bench, "", &"a".repeat((1 << 20) + 1)),
        Err(NotTaken::TooLarge)
    );
    assert_eq!(
        say(&mut bench, &"a".repeat(129), "x"),
        Err(NotTaken::TooLarge)
    );
    for number in 1..=256 {
        assert_eq!(say(&mut bench, "", "x").unwrap().number, number);
    }
    assert_eq!(say(&mut bench, "", "x"), Err(NotTaken::Full));
    assert_eq!(bench.core.cancel("mind", "", "person").unwrap().number, 257);
    assert_eq!(bench.core.cancel("mind", "", "person").unwrap().number, 257);
    bench.core.halt();
    bench.core.halt();
    bench.gather();
    assert!(told(&mut bench).ends_with(&["cancel 257".into(), "halted 258".into()]));
    bench.say(MIND, W::Keep(keep(1, "x", &[1, 2, 3])));
    assert_eq!(say(&mut bench, "", "x").unwrap().number, 259);

    let mut bench = begin();
    for _ in 0..4 {
        say(&mut bench, "", &"a".repeat(1 << 20)).unwrap();
    }
    assert_eq!(say(&mut bench, "", "x"), Err(NotTaken::Full));
}

#[test]
fn a_state_has_a_limit_and_a_snapshot_makes_room() {
    let mut bench = begin();
    let some = "a".repeat(1 << 20);
    for number in 1..=8 {
        bench.say(MIND, W::Keep(keep(number, &some, &[])));
    }
    bench.out.clear();
    bench.say(MIND, W::Keep(keep(9, "x", &[])));
    // What stays behind it counts too.
    bench.say(MIND, W::Keep(snapshot(7, &some.repeat(8))));
    bench.say(MIND, W::Keep(snapshot(8, "x")));
    bench.say(MIND, W::Keep(keep(9, "x", &[])));
    let expected = ["refused 9 NoRoom", "refused 7 NoRoom", "kept 8", "kept 9"];
    assert_eq!(told(&mut bench), expected);
    let states = bench
        .core
        .records()
        .into_iter()
        .filter(|one| matches!(one, Record::State(_)));
    assert_eq!(states.count(), 2);
}

#[test]
fn a_state_has_a_limit_for_its_records_and_for_what_is_under_way() {
    let mut bench = begin();
    for number in 1..=1_024 {
        bench.say(MIND, W::Keep(keep(number, "", &[])));
    }
    bench.out.clear();
    bench.say(MIND, W::Keep(keep(1_025, "", &[])));
    bench.say(MIND, W::Keep(snapshot(1, "")));
    bench.say(MIND, W::Keep(keep(1_025, "", &[])));
    let expected = ["refused 1025 NoRoom", "kept 1", "kept 1025"];
    assert_eq!(told(&mut bench), expected);

    let mut bench = begin();
    bench.say(MIND, W::Keep(keep(1, "x", &[])));
    bench.out.clear();
    bench.writes = false;
    for _ in 0..3 {
        bench.say(MIND, W::Keep(snapshot(1, &"a".repeat(4 << 20))));
    }
    assert_eq!(told(&mut bench), ["refused 1 NoRoom"]);
}

/// A way closes on a part for which more than 16 MiB or 4,096 words wait.
#[test]
fn what_a_hello_is_answered_with_fits_on_a_way() {
    let mut bench = begin();
    bench.say(MIND, W::Keep(keep(1, "x", &[])));
    bench.say(MIND, W::Keep(snapshot(1, &"a".repeat(4 << 20))));
    for number in 2..=1_025 {
        let most = "a".repeat(4 << 10);
        bench.say(MIND, W::Keep(keep(number, &most, &[])));
    }
    assert!(told(&mut bench).iter().all(|told| told.starts_with("kept")));
    bench.core.closed(MIND);
    for _ in 0..256 {
        say(&mut bench, "", &"a".repeat(16 << 10)).unwrap();
    }
    bench.core.cancel("mind", "", "person").unwrap();
    bench.gather();
    bench.out.clear();
    comes(&mut bench, 8_192);
    let heard = bench.heard(MIND);
    let bytes: usize = heard
        .iter()
        .map(|(_, word)| {
            let word = Some(word.clone());
            Word { word }.encoded_len()
        })
        .sum();
    assert!(
        heard.len() < 4_000 && bytes < 13 << 20,
        "{} {bytes}",
        heard.len()
    );
}

#[test]
fn an_action_that_was_taken_is_not_started_again_in_a_later_session() {
    for (core_starts_anew, shortest) in [(false, false), (true, false), (true, true)] {
        let mut bench = begin();
        let origin = origin(&bench);
        let id = adam_core_decide::ActionId { origin, number: 7 };
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        bench.say(ARM, said(id, bench::ended(Outcome::Done, Why::Unspecified)));
        bench.core.closed(MIND);
        bench.gather();
        if shortest {
            bench.disk = bench.core.records();
        }
        if core_starts_anew {
            bench.restart();
            bench.join(ARM, "arm");
        }
        comes(&mut bench, 8_192);
        bench.out.clear();
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        let heard = bench.heard(ARM);
        assert!(!heard.iter().any(|(_, word)| matches!(word, W::Act(_))));
        let (outcome, _) = bench::why(&bench.reports(MIND, id)[0]);
        assert!(outcome.is_some());
    }
}

#[test]
fn an_action_that_never_started_can_be_sent_again_in_a_later_session() {
    let mut bench = begin();
    bench.core.closed(ARM);
    comes(&mut bench, 8_192);
    let origin = bench.origin(MIND);
    let id = adam_core_decide::ActionId { origin, number: 1 };
    for _ in 0..2 {
        bench.say(MIND, W::Act(act(id, GROW, &[])));
        assert_eq!(bench::why(&bench.reports(MIND, id)[0]), (None, Why::Away));
        comes(&mut bench, 8_192);
    }
}

#[test]
fn a_part_that_cannot_remember_as_the_spec_says_does_not_fit() {
    for (can, max_word) in [(vec![], 8_192), (vec![Addition::Memory.into()], 8_191)] {
        let mut bench = Bench::new();
        comes(&mut bench, 8_192);
        let hello = Hello {
            can,
            max_word,
            ..hello()
        };
        bench.say(MIND, W::Hello(hello));
        assert_eq!(bench.core.session(MIND), 0);
        let lost = bench.out.iter().any(|out| {
            matches!(
                out,
                Out::Lost {
                    why: adam_core_decide::Lost::DoesNotFit(_),
                    ..
                }
            )
        });
        assert!(lost);
    }
}

#[test]
fn a_body_is_idle_only_when_its_minds_are_there_and_have_said_so() {
    let doing = |busy| {
        W::Doing(Doing {
            busy,
            activity: b"thinks".to_vec(),
        })
    };
    let mut bench = begin();
    assert!(
        !bench.core.is_idle(),
        "it has not said yet whether it works"
    );
    bench.say(MIND, doing(false));
    assert!(bench.core.is_idle());
    let out = bench
        .out
        .iter()
        .find(|out| matches!(out, Out::Doing { .. }));
    let expected = Out::Doing {
        link: MIND,
        busy: false,
        activity: b"thinks".to_vec(),
    };
    assert_eq!(out, Some(&expected));
    bench.say(MIND, doing(true));
    assert!(!bench.core.is_idle());
    bench.say(MIND, doing(false));
    // What was said and is not in its state yet.
    say(&mut bench, "", "x").unwrap();
    assert!(!bench.core.is_idle());
    bench.say(MIND, W::Keep(keep(1, "x", &[1])));
    assert!(bench.core.is_idle());
    bench.core.closed(MIND);
    bench.gather();
    assert!(!bench.core.is_idle(), "it is not there");
    bench.restart();
    assert!(!bench.core.is_idle(), "it is not there yet");
    comes(&mut bench, 8_192);
    bench.say(MIND, doing(false));
    assert!(bench.core.is_idle());
}

#[test]
fn what_is_said_while_a_part_starts_is_kept_and_its_actions_find_the_device_away() {
    let mut bench = begin();
    bench.restart();
    say(&mut bench, "a", "one").unwrap();
    comes(&mut bench, 8_192);
    say(&mut bench, "b", "two").unwrap();
    let origin = bench.origin(MIND);
    assert_eq!(
        told(&mut bench)[2..],
        ["input 1 one", "ready 1", "input 2 two"]
    );
    // The arm is not back yet.
    let id = adam_core_decide::ActionId { origin, number: 1 };
    bench.say(MIND, W::Act(act(id, GROW, &[])));
    assert_eq!(bench::why(&bench.reports(MIND, id)[0]), (None, Why::Away));
}

/// The mind of the test: its state is the texts that it took in, in order.
#[derive(Default)]
struct Mind {
    state: Vec<String>,
    next: u64,
    /// Given to the core and not answered: the number of the record, and how long the state is with it.
    asked: Option<(u64, usize)>,
    inputs: Vec<(u64, String)>,
}

impl Mind {
    /// Hears what there is, and writes down what it has not.
    fn live(&mut self, bench: &mut Bench) {
        for (_, word) in bench.heard(MIND) {
            match word {
                W::Hello(_) => *self = Self::default(),
                W::Recall(recall) => {
                    if recall.snapshot {
                        self.state.clear();
                    }
                    let text = String::from_utf8(recall.data).unwrap();
                    self.state
                        .extend(text.split_terminator(' ').map(String::from));
                }
                W::Input(input) => {
                    let Some(input::What::Said(data)) = input.what else {
                        panic!("{input:?}")
                    };
                    self.inputs
                        .push((input.number, String::from_utf8(data).unwrap()));
                }
                W::Ready(ready) => self.next = ready.next_record,
                W::Kept(kept) => {
                    let (number, before) = self.asked.take().unwrap();
                    assert_eq!(kept.number, number);
                    match (kept.kept, kept.snapshot) {
                        (true, false) => self.next += 1,
                        (true, true) => {}
                        (false, _) => self.state.truncate(before),
                    }
                }
                _ => {}
            }
        }
        if self.next == 0 || self.asked.is_some() {
            return;
        }
        let before = self.state.len();
        if !self.inputs.is_empty() {
            let inputs = std::mem::take(&mut self.inputs);
            let (numbers, texts): (Vec<u64>, Vec<String>) = inputs.into_iter().unzip();
            self.asked = Some((self.next, before));
            let data: String = texts.iter().map(|text| format!("{text} ")).collect();
            self.state.extend(texts);
            bench.say(MIND, W::Keep(keep(self.next, &data, &numbers)));
        } else if self.next.is_multiple_of(3) {
            let data: String = self.state.iter().map(|text| format!("{text} ")).collect();
            self.asked = Some((self.next - 1, before));
            bench.say(MIND, W::Keep(snapshot(self.next - 1, &data)));
        }
    }
}

/// A host says ten things and says each again until it is taken, while the core is killed once: right before or
/// right after its n-th write, for each n. The mind is killed with it, or alone.
#[test]
fn nothing_said_is_lost_or_comes_twice_wherever_the_core_is_killed() {
    let mut kills = 0;
    for at in 0..40 {
        let mut bench = Bench::new();
        bench.writes = false;
        let mut mind = Mind::default();
        comes(&mut bench, 8_192);
        let (mut next, mut ticket, mut writes, mut killed) = (0, None, 0, false);
        for _ in 0..200 {
            if next < 10 && ticket.is_none() {
                // The same once more when the last answer was lost.
                let taken = say(&mut bench, &format!("k{next}"), &format!("t{next}")).unwrap();
                match taken.ticket {
                    Some(own) => ticket = Some(own),
                    None => next += 1,
                }
            }
            if !bench.waiting.is_empty() {
                let (own, record) = bench.waiting.remove(0);
                let (before, after) = (!killed && writes == at, !killed && writes + 1 == at);
                writes += 1;
                if !before {
                    bench.disk.push(record);
                }
                if before || after {
                    killed = true;
                    bench.restart();
                    ticket = None;
                    comes(&mut bench, 8_192);
                    continue;
                }
                bench.core.written(own);
                bench.gather();
                if ticket == Some(own) {
                    (ticket, next) = (None, next + 1);
                }
            } else if at % 7 == 0 && bench.now_us.is_multiple_of(11) {
                bench.core.closed(MIND);
                comes(&mut bench, 8_192);
            }
            bench.now_us += 1;
            mind.live(&mut bench);
        }
        kills += usize::from(killed);
        let expected: Vec<String> = (0..10).map(|n| format!("t{n}")).collect();
        assert_eq!(mind.state, expected, "killed at write {at}");
        // Both the disk as it was written and the shortest one hold the same.
        for records in [bench.disk.clone(), bench.core.records()] {
            bench.disk = records;
            bench.restart();
            bench.writes = true;
            comes(&mut bench, 8_192);
            mind.live(&mut bench);
            assert_eq!(mind.state, expected, "killed at write {at}");
        }
    }
    assert!(
        (21..40).contains(&kills),
        "each write has had its turn: {kills}"
    );
}

#[test]
fn what_is_read_from_the_disk_in_another_order_is_the_same() {
    // The disk did not take the memory at first, so it comes behind what was said.
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    say(&mut bench, "a", "one").unwrap();
    let (ticket, record) = bench.waiting.remove(0);
    assert!(matches!(record, Record::Memory(_)));
    bench.core.not_written(ticket, record);
    bench.write();
    bench.wait(1_500);
    bench.write();
    let first = Input {
        part: "mind".into(),
        number: 1,
        key: "a".into(),
        at_unix_ns: 0,
        source: "person".into(),
        trusted: true,
        what: InputWhat::Said(b"one"[..].into()),
    };
    assert_eq!(bench.disk[0], Record::Input(first));
    bench.restart();
    bench.writes = true;
    assert_eq!(
        say(&mut bench, "a", "one"),
        Ok(Taken {
            number: 1,
            ticket: None
        })
    );
    comes(&mut bench, 8_192);
    assert_eq!(told(&mut bench), ["hello", "input 1 one", "ready 1"]);
    let state = |record: &Record| matches!(record, Record::State(State { .. }));
    assert!(!bench.disk.iter().any(state));
}

#[test]
fn what_was_said_is_heard_also_when_the_disk_had_no_room_for_the_memory() {
    let mut bench = Bench::empty(vec![limb()]);
    bench.writes = false;
    say(&mut bench, "a", "one").unwrap();
    let (ticket, record) = bench.waiting.remove(0);
    assert!(matches!(record, Record::Memory(_)));
    bench.core.not_written(ticket, record);
    bench.write();
    // The core is killed before it gives the memory out again.
    bench.restart();
    bench.writes = true;
    comes(&mut bench, 8_192);
    assert_ne!(bench.origin(MIND), 0);
    assert_eq!(told(&mut bench), ["hello", "input 1 one", "ready 1"]);
    bench.say(MIND, W::Keep(keep(1, "x", &[1])));
    bench.restart();
    assert_eq!(say(&mut bench, "", "two").unwrap().number, 2);
}

#[test]
fn a_part_that_remembers_against_the_spec_does_not_fit() {
    let mut bench = Bench::new();
    let hello = Hello {
        can: vec![Addition::Memory.into()],
        max_word: 8_192,
        ..hello()
    };
    bench.say(MIND, W::Hello(hello));
    assert_eq!(bench.core.session(MIND), 0);
    let bye = bench
        .heard(MIND)
        .into_iter()
        .find_map(|(_, word)| match word {
            W::Bye(bye) => Some(bye),
            _ => None,
        });
    let bye = bye.unwrap();
    assert_eq!(bye.why(), ByeWhy::DoesNotFit);
    assert!(bye.text.contains("remembers"), "{}", bye.text);
}

#[test]
fn what_a_call_used_is_handed_on_unread_and_one_that_is_too_large_ends_the_session() {
    let used = |bytes| {
        W::Used(Used {
            what: vec![b'u'; bytes],
        })
    };
    let told = |bench: &Bench| -> Vec<Out> {
        let events = bench.out.iter();
        let events = events.filter(|out| matches!(out, Out::Event(Event_::Used { .. })));
        events.cloned().collect()
    };
    let mut bench = begin();
    bench.say(MIND, used(1_024));
    let expected = Event_::Used {
        by: "mind".to_owned(),
        what: vec![b'u'; 1_024],
    };
    assert_eq!(told(&bench), [Out::Event(expected)]);
    assert_ne!(bench.core.session(MIND), 0);

    bench.out.clear();
    bench.say(MIND, used(1_025));
    assert_eq!(told(&bench), []);
    assert_eq!(bench.core.session(MIND), 0);
}
