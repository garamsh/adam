// Says to clippy that the helpers here are test code too.
#![cfg(test)]

//! Who remembers hears how each of its actions ended, whoever died meanwhile, and until its own state holds it.

#[path = "body/bench.rs"]
#[expect(dead_code, reason = "each test uses a part of the bench")]
mod bench;
#[path = "body/package.rs"]
mod package;

use std::collections::BTreeMap;

use adam_core_decide::{ActionId, Event, Kind, Out, Part, Record};
use adam_link::word::Word as W;
use adam_link::*;
use bench::{
    ARM, Bench, DIG, FEEL, GROW, MIND, PEEK, act, device, ended, hello, limb, part, register, said,
    why,
};

fn mind_comes(bench: &mut Bench) {
    let remembers = Part {
        remembers: true,
        ..part("mind")
    };
    bench.core.opened(MIND, remembers);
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
    arm_lets_go(bench);
}

/// The arm answers every stop, so that its device is free.
fn arm_lets_go(bench: &mut Bench) {
    let heard = bench.heard(ARM);
    for (lane, word) in heard {
        match word {
            W::Stop(Stop {
                what: Some(stop::What::Release(_) | stop::What::Halt(_)),
                epoch,
            }) => bench.say(ARM, bench::stopped(epoch)),
            // It is looked at later.
            word => bench.out.push(Out::Send {
                link: ARM,
                session: 0,
                lane,
                words: vec![Word { word: Some(word) }],
            }),
        }
    }
}

fn mark(bench: &Bench) -> u64 {
    let mut marks = bench.disk.iter().filter_map(|record| match record {
        Record::Unit { mark, .. } => Some(*mark),
        _ => None,
    });
    marks.next_back().unwrap()
}

fn arm_comes(bench: &mut Bench, mark: u64) {
    bench.join(ARM, "arm");
    bench.say(ARM, register(mark, vec![device(7, "left")]));
    arm_lets_go(bench);
}

/// An arm, and a mind whose memory the core keeps.
fn begin() -> Bench {
    let mut bench = Bench::empty(vec![limb()]);
    arm_comes(&mut bench, 0);
    mind_comes(&mut bench);
    bench
}

/// The next action of this type.
fn starts(bench: &mut Bench, number: u64, kind: u32) -> ActionId {
    let origin = origin(bench);
    let id = ActionId { origin, number };
    bench.say(MIND, W::Act(act(id, kind, &[])));
    id
}

fn origin(bench: &Bench) -> u64 {
    let records = bench.core.records();
    let mut origins = records.iter().filter_map(|record| match record {
        Record::Memory(memory) => Some(memory.origin),
        _ => None,
    });
    origins.next().unwrap()
}

fn done() -> report::What {
    ended(Outcome::Done, Why::Unspecified)
}

fn running() -> report::What {
    report::What::Running(Running::default())
}

/// What the core answers when the mind asks for the action.
fn answer(bench: &mut Bench, id: ActionId) -> report::What {
    bench.heard(MIND);
    let ask = Ask {
        key: Some(id.into()),
        ..Ask::default()
    };
    bench.say(MIND, W::Ask(ask));
    bench.reports(MIND, id).pop().unwrap()
}

fn settle(bench: &mut Bench, number: u64, ids: &[ActionId]) {
    let keep = Keep {
        number,
        settles: ids.iter().map(|id| Key::from(*id)).collect(),
        ..Keep::default()
    };
    bench.heard(MIND);
    bench.say(MIND, W::Keep(keep));
    let kept = bench.heard(MIND).pop();
    assert!(
        matches!(kept, Some((_, W::Kept(Kept { kept: true, .. })))),
        "{kept:?}"
    );
}

/// How often the arm was told since the last time that it may forget the action.
fn settled(bench: &mut Bench, id: ActionId) -> usize {
    let heard = bench.heard(ARM).into_iter();
    let keys = heard.filter_map(|(_, word)| match word {
        W::Settle(settle) => Some(settle.keys),
        _ => None,
    });
    keys.flatten().filter(|key| *key == id.into()).count()
}

fn late(bench: &mut Bench) -> Vec<report::What> {
    let heard = bench.heard(MIND).into_iter();
    let late = heard.filter_map(|(_, word)| match word {
        W::Input(Input {
            what: Some(input::What::Late(report)),
            ..
        }) => report.what,
        _ => None,
    });
    late.collect()
}

#[test]
fn an_end_is_told_until_the_state_of_the_part_holds_it() {
    for starts_anew in [false, true] {
        for shortest in [false, true] {
            let mut bench = begin();
            let id = starts(&mut bench, 1, GROW);
            bench.core.closed(MIND);
            bench.gather();
            bench.say(ARM, said(id, done()));
            assert_eq!(settled(&mut bench, id), 1, "it is on the core's disk");
            if shortest {
                bench.disk = bench.core.records();
            }
            if starts_anew {
                bench.restart();
            }
            mind_comes(&mut bench);
            for _ in 0..2 {
                let end = answer(&mut bench, id);
                assert_eq!(why(&end), (Some(Outcome::Done), Why::Unspecified));
            }
            // The same once more is no new action.
            bench.say(MIND, W::Act(act(id, GROW, &[])));
            assert_eq!(why(&bench.reports(MIND, id)[0]).0, Some(Outcome::Done));
            settle(&mut bench, 1, &[id]);
            let forgotten = (Some(Outcome::Unspecified), Why::NoMemory);
            assert_eq!(why(&answer(&mut bench, id)), forgotten);
            bench.restart();
            let ends = bench.core.records();
            assert!(!ends.iter().any(|one| matches!(one, Record::Ended(_))));
        }
    }
}

#[test]
fn what_a_thing_keeps_for_a_part_it_keeps_until_the_part_settles_it() {
    let mut bench = begin();
    let id = starts(&mut bench, 1, DIG);
    bench.say(ARM, said(id, done()));
    assert_eq!(settled(&mut bench, id), 0);
    // Nor when it says the end again in another session.
    let mark = mark(&bench);
    arm_comes(&mut bench, mark);
    bench.say(ARM, said(id, done()));
    assert_eq!(settled(&mut bench, id), 0);
    bench.restart();
    arm_comes(&mut bench, mark);
    mind_comes(&mut bench);
    bench.say(ARM, said(id, done()));
    assert_eq!(settled(&mut bench, id), 0);
    settle(&mut bench, 1, &[id]);
    assert_eq!(settled(&mut bench, id), 1);
}

#[test]
fn only_what_needs_its_sender_ends_with_its_session_and_the_rest_is_led_on() {
    for starts_anew in [false, true] {
        let mut bench = begin();
        let (dig, grow) = (starts(&mut bench, 1, DIG), starts(&mut bench, 2, GROW));
        for id in [dig, grow] {
            bench.say(ARM, said(id, running()));
        }
        bench.heard(ARM);
        bench.core.closed(MIND);
        bench.gather();
        let stopped: Vec<Key> = bench
            .heard(ARM)
            .into_iter()
            .filter_map(|(_, word)| match word {
                W::Stop(Stop {
                    what: Some(stop::What::One(one)),
                    ..
                }) => one.key,
                _ => None,
            })
            .collect();
        assert!(stopped.iter().all(|key| *key == grow.into()) && !stopped.is_empty());
        if starts_anew {
            let mark = mark(&bench);
            bench.restart();
            arm_comes(&mut bench, mark);
            bench.say(ARM, said(dig, running()));
        }
        mind_comes(&mut bench);
        assert!(matches!(answer(&mut bench, dig), report::What::Running(_)));
        bench.say(ARM, said(dig, done()));
        assert_eq!(bench.reports(MIND, dig).len(), 1, "it hears the end itself");
    }
}

#[test]
fn what_is_known_late_is_an_input() {
    for starts_anew in [false, true] {
        let mut bench = begin();
        let (dig, grow) = (starts(&mut bench, 1, DIG), starts(&mut bench, 2, GROW));
        let mark = mark(&bench);
        bench.heard(MIND);
        bench.core.closed(ARM);
        for _ in 0..25 {
            bench.say(MIND, W::Alive(Alive::default()));
            bench.wait(1_000);
        }
        for id in [dig, grow] {
            let end = (Some(Outcome::Unspecified), Why::NoAnswer);
            assert_eq!(why(&answer(&mut bench, id)), end);
        }
        // Its state holds that nobody can tell, of one of them.
        settle(&mut bench, 1, &[grow]);
        if starts_anew {
            bench.disk = bench.core.records();
            bench.restart();
            mind_comes(&mut bench);
        }
        arm_comes(&mut bench, mark);
        bench.say(ARM, said(grow, running()));
        bench.say(ARM, said(grow, running()));
        assert!(matches!(late(&mut bench)[..], [report::What::Running(_)]));
        bench.say(ARM, said(dig, done()));
        bench.say(ARM, said(grow, done()));
        let ends = late(&mut bench);
        assert_eq!(ends.len(), 2);
        assert!(ends.iter().all(|end| why(end).0 == Some(Outcome::Done)));
        // The other one can still be asked for.
        assert_eq!(why(&answer(&mut bench, dig)).0, Some(Outcome::Done));
        settle(&mut bench, 2, &[dig]);
        assert_eq!(bench.core.open().count(), 0);
        let ends = bench.core.records();
        assert!(!ends.iter().any(|one| matches!(one, Record::Ended(_))));
    }
}

#[test]
fn what_never_started_is_told_as_that_and_can_be_sent_again() {
    for starts_anew in [false, true] {
        let mut bench = begin();
        let id = starts(&mut bench, 1, GROW);
        bench.core.closed(MIND);
        bench.gather();
        let not_started = report::What::NotStarted(NotStarted {
            why: Why::Busy.into(),
            text: String::new(),
        });
        bench.say(ARM, said(id, not_started));
        let mark = mark(&bench);
        if starts_anew {
            bench.restart();
            arm_comes(&mut bench, mark);
        }
        mind_comes(&mut bench);
        assert_eq!(why(&answer(&mut bench, id)), (None, Why::Busy));
        bench.heard(ARM);
        let again = Act {
            retry: 1,
            ..act(id, GROW, &[])
        };
        bench.say(MIND, W::Act(again));
        let acts = bench.heard(ARM);
        let sent = acts.iter().find_map(|(_, word)| match word {
            W::Act(act) => Some(act.retry),
            _ => None,
        });
        assert_eq!(sent, Some(1));
        // Of the one before nothing is left.
        bench.restart();
        assert_eq!(bench.core.open().collect::<Vec<_>>(), [id]);
        let ends = bench.core.records();
        assert!(!ends.iter().any(|one| matches!(one, Record::Ended(_))));
    }
}

#[test]
fn what_is_on_no_disk_never_started() {
    let mut bench = begin();
    starts(&mut bench, 1, GROW);
    bench.writes = false;
    let id = starts(&mut bench, 2, GROW);
    bench.restart();
    bench.writes = true;
    arm_comes(&mut bench, 0);
    mind_comes(&mut bench);
    assert_eq!(why(&answer(&mut bench, id)), (None, Why::Unspecified));
}

#[test]
fn the_ends_of_a_part_have_a_limit_and_what_can_be_done_again_makes_room() {
    let mut bench = begin();
    for number in 1..=300 {
        let id = starts(&mut bench, number, FEEL);
        bench.say(ARM, said(id, done()));
        assert_eq!(
            why(&bench.reports(MIND, id).pop().unwrap()).0,
            Some(Outcome::Done)
        );
    }
    for number in 301..=556 {
        let id = starts(&mut bench, number, GROW);
        bench.say(ARM, said(id, done()));
    }
    let id = starts(&mut bench, 557, GROW);
    assert_eq!(why(&bench.reports(MIND, id)[0]), (None, Why::Busy));
    let origin = id.origin;
    settle(
        &mut bench,
        1,
        &[ActionId {
            origin,
            number: 400,
        }],
    );
    bench.heard(ARM);
    starts(&mut bench, 557, GROW);
    assert!(
        bench
            .heard(ARM)
            .iter()
            .any(|(_, word)| matches!(word, W::Act(_)))
    );
}

#[test]
fn what_is_kept_of_an_end_has_a_limit_and_the_text_says_what_is_missing() {
    let mut bench = begin();
    for number in 1..=5 {
        let id = starts(&mut bench, number, GROW);
        let end = Ended {
            outcome: Outcome::Done.into(),
            detail: vec![b'x'; 1 << 20],
            ..Ended::default()
        };
        bench.say(ARM, said(id, report::What::Ended(end)));
    }
    let records = bench.core.records();
    let ends = records.iter().filter_map(|record| match record {
        Record::Ended(end) => match &end.what {
            report::What::Ended(ended) => Some((ended.detail.len(), ended.text.as_str())),
            _ => None,
        },
        _ => None,
    });
    let ends: Vec<_> = ends.collect();
    assert_eq!(ends[3], (1 << 20, ""));
    assert_eq!(ends[4], (0, " (the detail does not fit)"));
}

/// The events since this was asked last, each with the place of the first write behind it.
fn events(bench: &mut Bench) -> Vec<(Event, Option<Record>)> {
    let out = std::mem::take(&mut bench.out);
    let events = out.iter().enumerate().filter_map(|(at, one)| match one {
        Out::Event(event) => {
            let write = out[at..].iter().find_map(|one| match one {
                Out::Write { record, .. } => Some(record.clone()),
                _ => None,
            });
            Some((event.clone(), write))
        }
        _ => None,
    });
    events.collect()
}

#[test]
fn what_happens_to_an_action_is_an_event_in_front_of_its_record() {
    let mut bench = begin();
    bench.out.clear();
    let id = starts(&mut bench, 1, GROW);
    let sent = events(&mut bench);
    let [
        (
            Event::Sent {
                by,
                unit,
                device,
                r#type,
                act,
            },
            Some(Record::Opened(opened)),
        ),
    ] = &sent[..]
    else {
        panic!("{sent:?}")
    };
    assert_eq!((&by[..], &unit[..], &device[..]), ("mind", "arm", "left"));
    assert_eq!((act.key, act.r#type), (Some(id.into()), GROW));
    assert_eq!(r#type, "grow");
    assert_eq!((opened.id, &opened.by[..]), (id, "mind"));
    bench.say(ARM, said(id, done()));
    let over = events(&mut bench);
    let [(Event::Ended { by, id: of, ended }, Some(Record::Ended(_)))] = &over[..] else {
        panic!("{over:?}")
    };
    assert_eq!((&by[..], *of, ended.outcome()), ("mind", id, Outcome::Done));
    // What the core refuses at once was never taken.
    starts(&mut bench, 2, 99);
    assert_eq!(events(&mut bench), []);
}

#[test]
fn what_a_thing_keeps_is_on_the_disk_also_when_it_can_be_done_again() {
    let mut bench = begin();
    starts(&mut bench, 1, GROW);
    let id = starts(&mut bench, 2, PEEK);
    bench.say(ARM, said(id, done()));
    let mark = mark(&bench);
    bench.restart();
    arm_comes(&mut bench, mark);
    bench.say(ARM, said(id, done()));
    assert_eq!(settled(&mut bench, id), 0);
    mind_comes(&mut bench);
    assert_eq!(why(&answer(&mut bench, id)).0, Some(Outcome::Done));
}

/// What the disk was given since this was asked last.
fn written(bench: &mut Bench) -> Vec<Record> {
    let given = std::mem::take(&mut bench.out).into_iter();
    let records = given.filter_map(|out| match out {
        Out::Write { record, .. } => Some(record),
        _ => None,
    });
    records.collect()
}

/// The disk refuses the next that it is given.
fn refuses(bench: &mut Bench) -> Record {
    let (ticket, record) = bench.waiting.remove(0);
    bench.core.not_written(ticket, record.clone());
    record
}

#[test]
fn an_end_that_the_disk_refused_is_not_written_when_it_is_settled() {
    let mut bench = begin();
    let id = starts(&mut bench, 1, GROW);
    bench.writes = false;
    bench.say(ARM, said(id, done()));
    assert!(matches!(refuses(&mut bench), Record::Ended(_)));
    bench.writes = true;
    settle(&mut bench, 1, &[id]);
    written(&mut bench);
    bench.wait(2_000);
    assert_eq!(written(&mut bench), []);
    // The state says it, and no end was written for it.
    bench.restart();
    assert_eq!(bench.core.open().count(), 0);
}

#[test]
fn that_nobody_can_tell_is_not_written_when_it_is_known_by_then() {
    let mut bench = begin();
    let id = starts(&mut bench, 1, GROW);
    let mark = mark(&bench);
    bench.core.closed(ARM);
    bench.writes = false;
    for _ in 0..25 {
        bench.say(MIND, W::Alive(Alive::default()));
        bench.wait(1_000);
        if !bench.waiting.is_empty() {
            break;
        }
    }
    let unknown = Record::Unknown {
        id,
        is_settled: false,
    };
    assert_eq!(refuses(&mut bench), unknown);
    bench.writes = true;
    arm_comes(&mut bench, mark);
    bench.say(ARM, said(id, done()));
    bench.wait(2_000);
    assert!(!bench.disk.contains(&unknown), "{:?}", bench.disk);
    bench.out.clear();
    bench.disk = bench.core.records();
    bench.restart();
    mind_comes(&mut bench);
    assert_eq!(why(&answer(&mut bench, id)).0, Some(Outcome::Done));
}

#[test]
fn that_nobody_can_tell_is_one_event() {
    let mut bench = begin();
    starts(&mut bench, 1, GROW);
    bench.core.closed(ARM);
    bench.out.clear();
    for _ in 0..25 {
        bench.say(MIND, W::Alive(Alive::default()));
        bench.wait(1_000);
    }
    assert_eq!(events(&mut bench).len(), 1);
    // It comes back and has forgotten the action, which is no news.
    arm_comes(&mut bench, 0);
    assert_eq!(bench.core.open().count(), 0);
    assert_eq!(events(&mut bench), []);
    assert_eq!(late(&mut bench), []);
}

/// Who came back does not get the rest of what an action gives, and one that takes pieces has to stop without them.
#[test]
fn an_action_with_pieces_is_not_read_on_in_another_session() {
    const RINSE: u32 = 4;
    let kind = Kind::parse(&package::package(include_str!("never_seen/hose.proto")).unwrap());
    let kind = kind.unwrap();
    let hose = Device {
        kind: Some(kind.version()),
        limits: Some(Limits {
            max_ahead: 1_000,
            ..bench::limits()
        }),
        ..device(7, "left")
    };
    let uses = vec![Use {
        kind: kind.name.clone(),
        holds: true,
        ..Use::default()
    }];
    let mut bench = Bench::empty(vec![kind]);
    let hello = |can: Vec<Addition>| Hello {
        can: can.into_iter().map(i32::from).collect(),
        room: 1_000,
        max_word: 8_192,
        ..hello()
    };
    bench.core.opened(ARM, part("arm"));
    bench.say(ARM, W::Hello(hello(vec![Addition::Flow])));
    bench.say(ARM, register(0, vec![hose]));
    let remembers = Part {
        remembers: true,
        ..part("mind")
    };
    bench.core.opened(MIND, remembers);
    let mind = Hello {
        uses,
        ..hello(vec![Addition::Flow, Addition::Memory])
    };
    bench.say(MIND, W::Hello(mind.clone()));
    let id = starts(&mut bench, 1, RINSE);
    bench.say(ARM, said(id, running()));
    let gives = |position| {
        W::Piece(Piece {
            key: Some(id.into()),
            position,
            data: vec![1; 4],
            ..Piece::default()
        })
    };
    bench.say(ARM, gives(0));
    let is_piece = |(_, word): &(_, W)| matches!(word, W::Piece(_));
    assert!(bench.heard(MIND).iter().any(is_piece));
    bench.heard(ARM);
    bench.say(MIND, W::Hello(mind));
    let heard = bench.heard(ARM);
    let is_stop = |word: &W| {
        matches!(
            word,
            W::Stop(Stop {
                what: Some(stop::What::One(_)),
                ..
            })
        )
    };
    assert!(heard.iter().any(|(_, word)| is_stop(word)));
    bench.say(ARM, gives(4));
    assert!(!bench.heard(MIND).iter().any(is_piece));
    let goes_on = bench.heard(ARM);
    assert!(
        goes_on
            .iter()
            .any(|(_, word)| matches!(word, W::Reached(reached) if reached.position == 8))
    );
    bench.say(ARM, said(id, ended(Outcome::Stopped, Why::Unspecified)));
    assert_eq!(why(&bench.reports(MIND, id)[0]).0, Some(Outcome::Stopped));
}

/// What the mind of the next test knows of its actions.
#[derive(Default)]
struct Mind {
    /// Its state, as the core keeps it: the actions that it has asked for, and those of which it has the end.
    asked: Vec<u64>,
    over: BTreeMap<u64, Option<Outcome>>,
    /// Given to the core and not answered.
    waits: Option<Keep>,
    next: u64,
    /// What it has asked for in this session, and whether it waits for the end of it.
    told: BTreeMap<u64, bool>,
}

impl Mind {
    fn hear(&mut self, bench: &mut Bench) {
        for (_, word) in bench.heard(MIND) {
            match word {
                W::Hello(_) => *self = Self::default(),
                W::Recall(recall) => self.take(&recall.data),
                W::Ready(ready) => self.next = ready.next_record,
                W::Kept(kept) => {
                    assert!(kept.kept);
                    let data = self.waits.take().unwrap().data;
                    self.take(&data);
                    self.next += 1;
                }
                W::Report(report) => {
                    let number = report.key.unwrap().number;
                    let what = report.what.unwrap();
                    if matches!(what, report::What::Sent(_) | report::What::Running(_)) {
                        self.told.insert(number, true);
                    } else if why(&what).0.is_none() {
                        // It never started, so it goes once more.
                        self.told.insert(number, false);
                    } else {
                        self.keep(
                            bench,
                            [1, number as u8, why(&what).0.unwrap() as u8],
                            number,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    fn take(&mut self, data: &[u8]) {
        match *data {
            [0, number] => self.asked.push(number.into()),
            [1, number, outcome] => {
                let outcome = Outcome::try_from(i32::from(outcome)).ok();
                let before = self.over.insert(number.into(), outcome);
                assert_eq!(before, None, "an end is told after it was settled");
            }
            _ => panic!("{data:?}"),
        }
    }

    fn keep<const N: usize>(&mut self, bench: &mut Bench, data: [u8; N], number: u64) {
        if self.waits.is_some() || self.next == 0 {
            return;
        }
        let origin = origin(bench);
        let settles = (N == 3).then_some(Key { origin, number });
        let keep = Keep {
            number: self.next,
            data: data.to_vec(),
            settles: settles.into_iter().collect(),
            ..Keep::default()
        };
        self.waits = Some(keep.clone());
        bench.say(MIND, W::Keep(keep));
    }

    /// Does the next of ten actions, each written down before it is sent.
    fn live(&mut self, bench: &mut Bench) {
        self.hear(bench);
        if self.next == 0 || self.waits.is_some() {
            return;
        }
        let open = self
            .asked
            .iter()
            .copied()
            .find(|one| !self.over.contains_key(one));
        match open {
            None if self.asked.len() < 10 => {
                let number = self.asked.len() as u64 + 1;
                self.keep(bench, [0, number as u8], number);
            }
            None => {}
            Some(number) => {
                let origin = origin(bench);
                let id = ActionId { origin, number };
                let word = match self.told.get(&number) {
                    // After a loss it asks first.
                    None => {
                        self.told.insert(number, false);
                        W::Ask(Ask {
                            key: Some(id.into()),
                            ..Ask::default()
                        })
                    }
                    Some(false) => W::Act(act(id, if number % 2 == 0 { DIG } else { GROW }, &[])),
                    Some(true) => return,
                };
                if matches!(word, W::Act(_)) {
                    self.told.insert(number, true);
                }
                bench.say(MIND, word);
            }
        }
    }
}

fn answers(key: Key, retry: u32, what: report::What) -> W {
    W::Report(Report {
        key: Some(key),
        retry,
        what: Some(what),
    })
}

/// The core is killed right before or right after its n-th write, for each n, and the mind with it. The arm does
/// what it is sent and remembers it. Each action is done once, and the mind has the end of each in its state once.
#[test]
fn no_end_is_lost_and_nothing_is_done_twice_wherever_the_core_is_killed() {
    let mut kills = 0;
    for at in 0..90 {
        let mut bench = Bench::empty(vec![limb()]);
        bench.writes = false;
        arm_comes(&mut bench, 0);
        mind_comes(&mut bench);
        let (mut mind, mut done_by_arm) =
            (Mind::default(), BTreeMap::<u64, (Key, u32, bool)>::new());
        let (mut writes, mut killed) = (0, false);
        for _ in 0..1_500 {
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
                    let marks = bench
                        .disk
                        .iter()
                        .filter(|one| matches!(one, Record::Unit { .. }));
                    let known = if marks.count() > 0 { mark(&bench) } else { 0 };
                    arm_comes(&mut bench, known);
                    for (key, retry, settled) in done_by_arm.values() {
                        if !settled {
                            bench.say(ARM, answers(*key, *retry, done()));
                        }
                    }
                    mind_comes(&mut bench);
                    continue;
                }
                bench.core.written(own);
                bench.gather();
            }
            bench.now_us += 1;
            for (_, word) in bench.heard(ARM) {
                match word {
                    W::Act(act) => {
                        let key = act.key.unwrap();
                        let before = done_by_arm.insert(key.number, (key, act.retry, false));
                        assert_eq!(before, None, "killed at {at}: {key:?} is done twice");
                        bench.say(ARM, answers(key, act.retry, done()));
                    }
                    W::Ask(ask) => {
                        let key = ask.key.unwrap();
                        let what = match done_by_arm.contains_key(&key.number) {
                            true => done(),
                            false => report::What::NotStarted(NotStarted::default()),
                        };
                        bench.say(ARM, answers(key, ask.retry, what));
                    }
                    W::Settle(settle) => {
                        for key in settle.keys {
                            if let Some((.., settled)) = done_by_arm.get_mut(&key.number) {
                                *settled = true;
                            }
                        }
                    }
                    W::Stop(Stop {
                        what: Some(stop::What::Release(_)),
                        epoch,
                    }) => {
                        bench.say(ARM, bench::stopped(epoch));
                    }
                    _ => {}
                }
            }
            mind.live(&mut bench);
        }
        kills += usize::from(killed);
        assert_eq!(mind.over.len(), 10, "killed at {at}: {:?}", mind.over);
        assert!(
            mind.over.values().all(|end| *end == Some(Outcome::Done)),
            "killed at {at}"
        );
        assert!(
            done_by_arm.values().all(|(.., settled)| *settled),
            "killed at {at}"
        );
        assert!(!bench.core.records().iter().any(|one| {
            matches!(
                one,
                Record::Opened(_) | Record::Ended(_) | Record::Stopped(_)
            )
        }));
    }
    assert!(
        (40..90).contains(&kills),
        "each write has had its turn: {kills}"
    );
}
