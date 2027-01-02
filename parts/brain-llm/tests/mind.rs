//! The deciding of the brain, with a model and devices made up in memory.

#![expect(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use adam_brain_llm::mind::{
    Activity, Config, Dev, Effect, Event, Mind, Names, News, Refused, Said, State,
};
use adam_brain_llm::provider::{
    Block, Call, Failure, FailureKind, Reply, Request, Stop, Turn, Usage,
};
use adam_sdk::brain::Cause;
use adam_sdk::end::Outcome;
use adam_sdk::kinds::{command, files, text};
use bytes::Bytes;

struct Prefixed;

impl Names for Prefixed {
    fn call(&self, record: u64, call: usize, step: u32) -> Option<String> {
        Some(format!("b-{record}-{call}-{step}"))
    }

    fn text(&self, record: u64) -> Option<String> {
        Some(format!("b-{record}"))
    }
}

type Model = fn(&Request) -> Result<Reply, Failure>;

/// What outlives a run of the brain: its records, what the devices did and what the model was sent.
struct World {
    config: Config,
    model: Model,
    log: Vec<Vec<u8>>,
    inputs: BTreeMap<u64, Said>,
    done: BTreeMap<String, News>,
    sent: Vec<String>,
    asked: Vec<Request>,
    reports: Vec<(Activity, bool)>,
    said: Vec<String>,
    /// The newest snapshot, and the record it stands for all up to.
    snapshot: Option<(u64, Vec<u8>)>,
    /// The keys of the commands that run.
    sleeping: Vec<String>,
    /// The contents that were written.
    written: Vec<Vec<u8>>,
    /// How often a text is refused for a halt.
    halted: u32,
    /// Whether each input is given twice.
    redelivers: bool,
    /// What happened, in order.
    order: Vec<&'static str>,
}

/// The write at which a run ends, and whether the core stored it first.
type Kill = Option<(usize, bool)>;

impl World {
    fn new(model: Model) -> Self {
        Self {
            config: Config {
                model: "made-up".to_owned(),
                window: 100_000,
                max_tokens: 1_000,
                instructions: String::new(),
                max_steps: 0,
                max_cost: 0,
                max_time: Duration::ZERO,
                max_command: Duration::ZERO,
                results_folder: String::new(),
                programs: Vec::new(),
                visible_tools: Vec::new(),
                price: [1_000_000; 4],
                parts_wait: Duration::from_secs(10),
            },
            model,
            log: Vec::new(),
            inputs: BTreeMap::new(),
            done: BTreeMap::new(),
            sent: Vec::new(),
            asked: Vec::new(),
            reports: Vec::new(),
            said: Vec::new(),
            order: Vec::new(),
            halted: 0,
            written: Vec::new(),
            sleeping: Vec::new(),
            snapshot: None,
            redelivers: false,
        }
    }

    fn hears(mut self, number: u64, text: &str) -> Self {
        let said = Said::Words {
            source: "person".to_owned(),
            trusted: true,
            text: text.to_owned(),
        };
        self.inputs.insert(number, said);
        self
    }

    /// Runs one brain until it has nothing to do, or is killed. It returns its state.
    fn run(&mut self, kill: Kill) -> Option<State> {
        let mut mind = Mind::new(self.config.clone());
        let mut events = VecDeque::from([Event::Started {
            next_record: self.log.len() as u64 + 1,
            unregistered: Vec::new(),
        }]);
        let after = self.snapshot.as_ref().map_or(0, |(up_to, _)| *up_to);
        if let Some((_, data)) = &self.snapshot {
            events.push_back(Event::Snapshot { data: data.clone() });
        }
        for (at, data) in self.log.iter().enumerate().skip(after as usize) {
            events.push_back(Event::Record {
                number: at as u64 + 1,
                data: data.clone(),
            });
        }
        let devices = [command::KIND, files::KIND, text::KIND].map(|kind| Dev {
            name: kind.to_owned(),
            kind: kind.to_owned(),
        });
        events.push_back(Event::CaughtUp);
        events.push_back(Event::Devices(devices.to_vec()));
        for (number, said) in &self.inputs {
            for _ in 0..=u8::from(self.redelivers) {
                events.push_back(Event::Input {
                    number: *number,
                    said: said.clone(),
                });
            }
        }
        let mut writes = 0;
        let mut taken = 0;
        let mut now = Duration::from_secs(1);
        let mut wakes: Option<Duration> = None;
        // A timer runs out only when nothing else is left to happen.
        while let Some(event) = events.pop_front().or_else(|| {
            let at = wakes.take()?;
            now = now.max(at);
            Some(Event::Timer)
        }) {
            taken += 1;
            assert!(taken < 2_000, "the brain does not come to rest");
            for effect in mind.step(&Prefixed, now, event) {
                match effect {
                    Effect::Write {
                        number, data, held, ..
                    } => {
                        let killed = kill.is_some_and(|(at, _)| at == writes);
                        if !killed || kill.is_some_and(|(_, stored)| stored) {
                            assert_eq!(number, self.log.len() as u64 + 1);
                            self.log.push(data);
                            for input in held {
                                self.inputs.remove(&input);
                            }
                        }
                        if killed {
                            return None;
                        }
                        writes += 1;
                        self.order.push("write");
                        events.push_back(Event::Stored(number));
                    }
                    Effect::Snapshot { up_to, data } => {
                        let killed = kill.is_some_and(|(at, _)| at == writes);
                        if !killed || kill.is_some_and(|(_, stored)| stored) {
                            self.snapshot = Some((up_to, data));
                        }
                        if killed {
                            return None;
                        }
                        writes += 1;
                        events.push_back(Event::SnapshotStored(up_to));
                    }
                    Effect::Ask(request) => {
                        let answer = (self.model)(&request);
                        self.asked.push(*request);
                        events.push_back(Event::Answered {
                            answer,
                            used: Usage {
                                input: 10,
                                ..Usage::default()
                            },
                            jitter: 0.0,
                        });
                    }
                    Effect::Send(intent) => {
                        assert!(!self.done.contains_key(&intent.key), "sent twice");
                        if intent.action == text::SAY && self.halted > 0 {
                            self.halted -= 1;
                            let news = News::NotStarted {
                                unexplained: false,
                                again: false,
                                refused: Refused::ForNow,
                                text: "the body is halted".to_owned(),
                            };
                            events.push_back(Event::Acted {
                                key: intent.key,
                                news,
                            });
                            continue;
                        }
                        // A command that sleeps does not end by itself.
                        if intent.action == command::START
                            && command::Start::decode(&intent.args).unwrap().script == "sleep"
                        {
                            self.sleeping.push(intent.key);
                            continue;
                        }
                        let detail = match intent.action.as_str() {
                            command::START => command::Ran {
                                how: command::How::Exit(0),
                                head: Bytes::from_static(b"ran"),
                                ..command::Ran::default()
                            }
                            .encode(),
                            text::SAY => {
                                self.said
                                    .push(text::Say::decode(&intent.args).unwrap().text);
                                Bytes::new()
                            }
                            files::READ => files::Content {
                                content: Bytes::from_static(b"one two two"),
                                digest: Bytes::from_static(&[7; 32]),
                                size: 11,
                            }
                            .encode(),
                            files::WRITE => {
                                let write = files::Write::decode(&intent.args).unwrap();
                                self.written.push(write.content.to_vec());
                                Bytes::new()
                            }
                            _ => Bytes::new(),
                        };
                        let news = News::Ended {
                            outcome: Outcome::Done,
                            text: String::new(),
                            detail: detail.to_vec(),
                            trusted: false,
                        };
                        self.sent.push(intent.key.clone());
                        self.done.insert(intent.key.clone(), news.clone());
                        events.push_back(Event::Acted {
                            key: intent.key,
                            news,
                        });
                    }
                    Effect::Look(key) if self.sleeping.contains(&key) => {}
                    Effect::Cancel(key) if self.sleeping.contains(&key) => {
                        self.sleeping.retain(|sleeping| *sleeping != key);
                        let news = News::Ended {
                            outcome: Outcome::Stopped,
                            text: "cancelled".to_owned(),
                            detail: Vec::new(),
                            trusted: false,
                        };
                        self.done.insert(key.clone(), news.clone());
                        events.push_back(Event::Acted { key, news });
                    }
                    Effect::Look(key) => {
                        let news = self.done.get(&key).cloned().unwrap_or(News::NotStarted {
                            unexplained: true,
                            again: false,
                            refused: Refused::ForGood,
                            text: String::new(),
                        });
                        events.push_back(Event::Acted { key, news });
                    }
                    Effect::Wait(time) => {
                        wakes = Some(now + time);
                    }
                    Effect::Report {
                        activity, no_work, ..
                    } => {
                        if activity == Activity::Working {
                            self.order.push("working");
                        }
                        self.reports.push((activity, no_work));
                    }
                    Effect::Used { .. } | Effect::GiveUp | Effect::Cancel(_) => {}
                }
            }
        }
        Some(mind.state().clone())
    }
}

fn answer(text: &str, calls: &[(&str, &str)], turn: usize) -> Result<Reply, Failure> {
    let calls = calls
        .iter()
        .enumerate()
        .map(|(at, (name, input))| Call {
            id: format!("c{turn}-{at}"),
            name: (*name).to_owned(),
            input: (*input).to_owned(),
        })
        .collect();
    Ok(Reply {
        raw: format!("raw {turn}"),
        text: text.to_owned(),
        calls,
        stop: Stop::Done,
    })
}

/// Writes a file and runs it, and then says so.
fn works(request: &Request) -> Result<Reply, Failure> {
    match request.turns.len() {
        1 => answer(
            "",
            &[
                ("write", r#"{"path":"a.sh","content":"echo ran"}"#),
                ("run", r#"{"command":"sh a.sh"}"#),
            ],
            1,
        ),
        turns => answer("I ran it.", &[], turns),
    }
}

#[test]
fn a_said_task_writes_a_file_runs_a_command_and_is_answered() {
    let mut world = World::new(works).hears(7, "do it");
    let state = world.run(None).unwrap();
    assert_eq!(world.said, ["I ran it."]);
    assert_eq!(world.sent.len(), 3);
    let Some(Turn::Brain(results)) = world.asked[1].turns.last() else {
        panic!("no results");
    };
    assert_eq!(
        results[1],
        Block::Result {
            call: "c1-1".to_owned(),
            text: "exit status 0\nran".to_owned(),
            failed: false,
        }
    );
    assert!(state.unanswered.is_empty() && state.intent.is_none());
    assert_eq!(world.reports.last(), Some(&(Activity::Idle, false)));
    // Busy is said before the input is written down.
    assert_eq!(world.order[..2], ["working", "write"]);
}

#[test]
fn a_kill_at_any_write_repeats_no_action_and_changes_no_request() {
    let mut whole = World::new(works).hears(7, "do it");
    let state = whole.run(None).unwrap();
    let mut kills = 0;
    for at in 0.. {
        for stored in [false, true] {
            let mut world = World::new(works).hears(7, "do it");
            if world.run(Some((at, stored))).is_some() {
                assert!(kills >= 20, "{kills}");
                return;
            }
            kills += 1;
            let after = world.run(None).unwrap();
            assert_eq!(world.sent.len(), 3, "write {at} {stored}");
            assert_eq!(world.said, ["I ran it."], "write {at} {stored}");
            assert_eq!(after.turns, state.turns, "write {at} {stored}");
            for request in &world.asked {
                assert!(whole.asked.contains(request), "write {at} {stored}");
            }
        }
    }
}

fn same(request: &Request) -> Result<Reply, Failure> {
    answer("", &[("run", r#"{"command":"true"}"#)], request.turns.len())
}

#[test]
fn the_same_call_again_and_again_stops_and_is_counted_anew_after_an_input() {
    let mut world = World::new(same).hears(1, "go");
    let state = world.run(None).unwrap();
    assert_eq!(world.sent.len(), 8 + 1);
    assert!(world.said[0].starts_with("I stopped: the same call"));
    assert!(state.stopped);
    let state = {
        world.inputs.insert(
            2,
            Said::Words {
                source: "person".to_owned(),
                trusted: true,
                text: "again".to_owned(),
            },
        );
        world.run(None).unwrap()
    };
    // Eight more calls and one more report, not a stop at the first call.
    assert_eq!(world.sent.len(), 18);
    assert!(state.stopped);
}

fn overloaded(_: &Request) -> Result<Reply, Failure> {
    Err(Failure {
        kind: FailureKind::Retry { after: None },
        cause: Cause::Other,
        reason: "status 529 overloaded_error".to_owned(),
    })
}

#[test]
fn calls_without_an_answer_count_towards_the_limit_of_cost() {
    let mut world = World::new(overloaded).hears(1, "go");
    // Each call costs 10.
    world.config.max_cost = 30;
    let state = world.run(None).unwrap();
    assert_eq!(world.asked.len(), 3);
    assert!(state.stopped);
    assert!(world.said[0].starts_with("I stopped: the limit of cost"));
}

#[test]
fn a_model_that_never_answers_is_not_asked_for_ever() {
    let mut world = World::new(overloaded).hears(1, "go");
    world.run(None).unwrap();
    assert_eq!(world.asked.len(), 100);
}

#[test]
fn a_brain_that_ends_each_time_it_asks_stops_asking() {
    let mut world = World::new(works).hears(1, "go");
    for _ in 0..5 {
        // The third write of the first run is the record that the model is asked; later runs write
        // it first.
        let at = if world.log.is_empty() { 2 } else { 0 };
        assert!(world.run(Some((at, true))).is_none());
    }
    let state = world.run(None).unwrap();
    assert!(world.asked.is_empty());
    assert!(state.stopped);
}

fn refused(_: &Request) -> Result<Reply, Failure> {
    Err(Failure {
        kind: FailureKind::KeyRefused,
        cause: Cause::KeyRefused,
        reason: "the key was refused (status 401)".to_owned(),
    })
}

#[test]
fn a_stuck_brain_with_no_work_left_says_that_it_rests() {
    let mut world = World::new(refused).hears(1, "go");
    world.run(None).unwrap();
    assert_eq!(world.reports.last(), Some(&(Activity::Stuck, true)));
    assert!(world.said[0].contains("did not take the request"));
}

/// Runs eight long commands, one an answer, and summarises when it is asked to.
fn long(request: &Request) -> Result<Reply, Failure> {
    if request.system.starts_with("Summarise") {
        return answer("SUMMARY", &[], 0);
    }
    let last = request.turns.iter().rev().find_map(|turn| match turn {
        Turn::Model { calls, .. } => calls.first(),
        Turn::Brain(_) => None,
    });
    let step = last.map_or(0, |call| call.id[1..call.id.len() - 2].parse().unwrap());
    if step == 8 {
        return answer("done", &[], 9);
    }
    let input = format!(r#"{{"command":"echo {step} {}"}}"#, "x".repeat(3_000));
    answer("", &[("run", &input)], step + 1)
}

fn long_world() -> World {
    let mut world = World::new(long).hears(1, "count to eight");
    world.config.window = 5_000;
    world
}

#[test]
fn a_long_conversation_is_summarised_and_keeps_the_task_and_each_call_with_its_result() {
    let mut world = long_world();
    let state = world.run(None).unwrap();
    assert_eq!(world.said, ["done"]);
    assert!(world.snapshot.is_some());
    assert!(state.summary.is_some());
    let last = world.asked.last().unwrap();
    let Turn::Brain(first) = &last.turns[0] else {
        panic!("a request begins with the brain's turn");
    };
    let Block::Text(summary) = &first[0] else {
        panic!("no summary");
    };
    assert!(
        summary.contains("SUMMARY") && summary.contains("count to eight"),
        "{summary}"
    );
    assert!(last.turns.len() < 6, "{}", last.turns.len());
    for (at, turn) in last.turns.iter().enumerate() {
        if let Turn::Model { calls, .. } = turn {
            let Some(Turn::Brain(results)) = last.turns.get(at + 1) else {
                panic!("a call without its result");
            };
            for call in calls {
                assert!(results.iter().any(
                    |block| matches!(block, Block::Result { call: id, .. } if *id == call.id)
                ));
            }
        }
    }
}

#[test]
fn a_kill_at_any_write_of_a_long_conversation_changes_no_request() {
    let mut whole = long_world();
    whole.run(None).unwrap();
    for at in 0.. {
        for stored in [false, true] {
            let mut world = long_world();
            if world.run(Some((at, stored))).is_some() {
                assert!(at > 20, "{at}");
                return;
            }
            world.run(None).unwrap();
            assert_eq!(world.said, ["done"], "write {at} {stored}");
            for request in &world.asked {
                assert!(whole.asked.contains(request), "write {at} {stored}");
            }
        }
    }
}

/// Starts a command that does not end, and stops it when it is told that it still runs.
fn sleeps(request: &Request) -> Result<Reply, Failure> {
    let Some(Turn::Brain(blocks)) = request.turns.last() else {
        panic!("no turn of the brain");
    };
    match blocks.last() {
        Some(Block::Result { text, .. }) if text.starts_with("still running") => {
            let handle = text.rsplit(' ').next().unwrap();
            answer("", &[("stop", &format!(r#"{{"handle":"{handle}"}}"#))], 2)
        }
        Some(Block::Result { text, .. }) => answer(text, &[], 3),
        _ => answer("", &[("run", r#"{"command":"sleep","wait_seconds":5}"#)], 1),
    }
}

#[test]
fn a_command_that_takes_long_is_left_running_and_can_be_stopped() {
    let mut whole = World::new(sleeps).hears(1, "go");
    let state = whole.run(None).unwrap();
    assert_eq!(whole.said, ["the action ended stopped: cancelled"]);
    assert!(state.running.is_empty() && whole.sleeping.is_empty());
    for at in 0.. {
        for stored in [false, true] {
            let mut world = World::new(sleeps).hears(1, "go");
            if world.run(Some((at, stored))).is_some() {
                return;
            }
            world.run(None).unwrap();
            assert_eq!(
                world.said,
                ["the action ended stopped: cancelled"],
                "write {at} {stored}"
            );
            assert!(world.sleeping.is_empty(), "write {at} {stored}");
        }
    }
}

/// Leaves a command running, and says what it hears of it later.
fn leaves(request: &Request) -> Result<Reply, Failure> {
    let Some(Turn::Brain(blocks)) = request.turns.last() else {
        panic!("no turn of the brain");
    };
    match blocks.last() {
        Some(Block::Text(text)) if text.starts_with("From the command") => {
            answer("it ended", &[], 3)
        }
        Some(Block::Result { .. }) => answer("I left it running", &[], 2),
        _ => answer("", &[("run", r#"{"command":"sleep","wait_seconds":0}"#)], 1),
    }
}

#[test]
fn a_command_that_runs_past_its_longest_time_is_stopped_and_the_model_hears_of_it() {
    let mut world = World::new(leaves).hears(1, "go");
    world.config.max_command = Duration::from_secs(60);
    let state = world.run(None).unwrap();
    assert_eq!(world.said, ["I left it running", "it ended"]);
    assert!(world.sleeping.is_empty() && state.running.is_empty());
}

#[test]
fn a_task_stops_at_its_limit_of_time_even_while_it_waits_for_a_command() {
    let mut world = World::new(sleeps).hears(1, "go");
    world.config.max_time = Duration::from_secs(3);
    world.run(None).unwrap();
    assert!(
        world.said[0].starts_with("I stopped: the limit of time"),
        "{:?}",
        world.said
    );
}

/// Edits a file, first in a way that is not clear.
fn edits(request: &Request) -> Result<Reply, Failure> {
    let edit = |old: &str| format!(r#"{{"path":"a","old":"{old}","new":"three"}}"#);
    match request.turns.len() {
        1 => answer("", &[("edit", &edit("two"))], 1),
        3 => answer("", &[("edit", &edit("one"))], 2),
        turns => answer("edited", &[], turns),
    }
}

#[test]
fn an_edit_replaces_a_piece_that_is_there_once_and_survives_a_kill() {
    for at in 0.. {
        for stored in [false, true] {
            let mut world = World::new(edits).hears(1, "go");
            let killed = world.run(Some((at, stored))).is_none();
            if killed {
                world.run(None).unwrap();
            }
            assert_eq!(world.said, ["edited"], "write {at} {stored}");
            assert_eq!(
                world.written,
                [b"three two two".to_vec()],
                "write {at} {stored}"
            );
            if !killed {
                return;
            }
        }
    }
}

#[test]
fn a_text_that_a_halt_refused_goes_out_after_it() {
    let mut world = World::new(works).hears(1, "go");
    world.halted = 3;
    world.run(None).unwrap();
    assert_eq!(world.said, ["I ran it."]);
}

#[test]
fn an_input_that_is_given_twice_is_heard_once() {
    let mut world = World::new(|_| answer("done", &[], 1)).hears(1, "go");
    world.redelivers = true;
    world.run(None).unwrap();
    let asked = format!("{:?}", world.asked.last().unwrap().turns);
    assert_eq!(asked.matches("\"go\"").count(), 1, "{asked}");
}

fn unreadable(request: &Request) -> Result<Reply, Failure> {
    answer("", &[("nothing", "{}")], request.turns.len())
}

#[test]
fn three_calls_that_cannot_be_read_stop_the_task() {
    let mut world = World::new(unreadable).hears(1, "go");
    let state = world.run(None).unwrap();
    assert!(state.stopped);
    assert!(world.said[0].starts_with("I stopped: three tool calls"));
    assert_eq!(world.asked.len(), 3);
}

fn misses(request: &Request) -> Result<Reply, Failure> {
    match request.turns.len() {
        turns @ (1 | 3 | 5) => {
            let input = format!(r#"{{"path":"a","old":"no{turns}","new":"x"}}"#);
            answer("", &[("edit", &input)], turns)
        }
        turns => answer("gave up", &[], turns),
    }
}

#[test]
fn the_model_hears_of_three_failures_in_a_row_to_change_one_file() {
    let mut world = World::new(misses).hears(1, "go");
    world.run(None).unwrap();
    let asked = format!("{:?}", world.asked.last().unwrap().turns);
    assert_eq!(asked.matches("failed three times").count(), 1, "{asked}");
}
