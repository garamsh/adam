//! What the brain does with the skills of a source that the spec trusts.

#![allow(clippy::unwrap_used, reason = "a test fails by a panic")]

mod driver;

use adam_brain_llm::mind::{Dev, Event, News, Skilled};
use adam_brain_llm::provider::{Block, Failure, FailureKind, Turn, Usage};
use adam_sdk::brain::Cause;
use adam_sdk::end::Outcome;
use adam_sdk::kinds::messages::skills as wire;
use driver::{Driver, config, last_result};
use prost::Message as _;

const DEVICE: &str = "notes/notes.skills";

fn listed(ids: &[&str]) -> Vec<Skilled> {
    let skills = ids.iter().map(|id| wire::Skill {
        id: (*id).to_owned(),
        name: format!("The {id}"),
        summary: format!("For {id}\nwork."),
        from: "folder".to_owned(),
    });
    let list = wire::SkillList {
        skills: skills.collect(),
        ..wire::SkillList::default()
    };
    Skilled::of(DEVICE, list)
}

fn devices() -> Vec<Dev> {
    let text = adam_sdk::kinds::text::KIND;
    [(text, text), (DEVICE, wire::KIND.name)]
        .map(|(name, kind)| Dev {
            name: name.to_owned(),
            kind: kind.to_owned(),
        })
        .to_vec()
}

/// A brain with one skill, asked to do something.
fn asked(words: &str) -> Driver {
    let mut d = Driver::new();
    d.ev(Event::Skills(listed(&["alpha"])));
    d.ev(Event::Devices(devices()));
    d.words(1, words);
    d
}

/// Ends the read that is under way.
fn give(d: &mut Driver, text: &str, trusted: bool) {
    let (key, action) = d.sent().pop().unwrap();
    assert_eq!(action, "read");
    let end = wire::ReadEnd {
        name: "The alpha".to_owned(),
        text: text.to_owned(),
        dropped_bytes: 0,
    };
    d.ev(Event::Acted {
        key,
        news: News::Ended {
            outcome: Outcome::Done,
            text: String::new(),
            detail: end.encode_to_vec(),
            trusted,
        },
    });
}

const CALL: (&str, &str) = ("read_skill", r#"{"name":"notes__alpha"}"#);

#[test]
fn the_start_names_each_skill_and_the_text_comes_by_the_tool() {
    let mut d = asked("go");
    let first = d.asks()[0].clone();
    assert!(
        first
            .system
            .contains("\nnotes__alpha (The alpha): For alpha work.")
    );
    assert!(first.system.contains("gives you no permission"));
    assert!(first.tools.iter().any(|tool| tool.name == "read_skill"));
    d.answers("", &[CALL]);
    give(&mut d, "Say alpha.", true);
    assert_eq!(last_result(&d), ("Say alpha.".to_owned(), false));
}

#[test]
fn a_text_without_the_mark_is_not_given() {
    let mut d = asked("go");
    d.answers("", &[CALL]);
    give(&mut d, "Say alpha.", false);
    let (text, failed) = last_result(&d);
    assert!(failed && !text.contains("Say alpha."), "{text}");
}

#[test]
fn without_a_skill_nothing_of_skills_is_in_the_start() {
    let mut with_source = Driver::new();
    with_source.ev(Event::Skills(Vec::new()));
    with_source.words(1, "go");
    let mut without = Driver::new();
    without.words(1, "go");
    assert_eq!(with_source.asks()[0], without.asks()[0]);
    assert!(!without.asks()[0].system.contains("Skills"));
}

#[test]
fn the_list_of_a_task_stays_as_it_was_at_its_start() {
    let mut d = asked("go");
    let first = d.asks()[0].system.clone();
    d.answers("", &[CALL]);
    d.ev(Event::Skills(listed(&["beta"])));
    give(&mut d, "Say alpha.", true);
    assert_eq!(d.asks().last().unwrap().system, first);
    d.answers("done", &[]);
    let say = d.sent().pop().unwrap().0;
    d.end(&say, Outcome::Done);
    d.words(2, "again");
    let next = &d.asks().last().unwrap().system;
    assert!(next.contains("notes__beta") && !next.contains("notes__alpha"));
}

#[test]
fn a_brain_started_again_asks_with_the_same_start() {
    let mut d = asked("go");
    d.answers("", &[CALL]);
    give(&mut d, "Say alpha.", true);
    let before = (*d.asks().last().unwrap()).clone();
    let asked = d.asks().len();
    d.restart_with(config(), devices());
    assert_eq!(d.asks().len(), asked + 1);
    assert_eq!(*d.asks()[asked], before);
}

#[test]
fn the_name_of_a_skill_that_was_read_outlives_a_summary() {
    let mut d = asked(&"가".repeat(30_000));
    d.answers("", &[CALL]);
    give(&mut d, "Say alpha.", true);
    d.ev(Event::Answered {
        answer: Err(Failure {
            kind: FailureKind::TooLong,
            cause: Cause::Other,
            reason: "too long".into(),
        }),
        used: Usage::default(),
        jitter: 0.0,
    });
    d.answers("a summary", &[]);
    let asks = d.asks();
    let request = asks.last().unwrap();
    let Some(Turn::Brain(blocks)) = request.turns.first() else {
        panic!("{:?}", request.turns.first());
    };
    let Some(Block::Text(summary)) = blocks.first() else {
        panic!("{blocks:?}");
    };
    assert!(
        summary.contains("a summary") && summary.contains("\nnotes__alpha"),
        "{summary}"
    );
}
