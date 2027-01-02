//! When a part is started again, on a clock that the test turns.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::collections::BTreeSet;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adam_contract::body::v1beta1::{Plugin, Spec};
use adam_contract::core::v1beta1::Program;
use adam_core_linux::body::spec::Part;
use adam_core_linux::parts::{self, Starter};
use adam_core_linux::way::Configured;
use prost::Message as _;
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, advance, sleep};

#[derive(Default)]
struct Seen {
    /// Each start that was tried, with the part and when.
    starts: Vec<(String, Instant)>,
    /// The starts that have ended.
    ended: BTreeSet<usize>,
    /// Those of them that the core had end.
    sent_away: BTreeSet<usize>,
    /// What the next starts do.
    next: Next,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Next {
    #[default]
    Runs,
    EndsAtOnce,
    DoesNotStart,
}

#[derive(Clone, Default)]
struct Fake {
    seen: Arc<Mutex<Seen>>,
    news: Arc<Notify>,
}

impl Fake {
    fn set(&self, next: Next) {
        self.seen.lock().unwrap().next = next;
    }

    /// Ends the last start, and tells of it.
    fn end_the_last(&self) {
        let mut seen = self.seen.lock().unwrap();
        let last = seen.starts.len() - 1;
        seen.ended.insert(last);
        self.news.notify_one();
    }

    fn send_the_last_away(&self) {
        let mut seen = self.seen.lock().unwrap();
        let last = seen.starts.len() - 1;
        seen.sent_away.insert(last);
        drop(seen);
        self.end_the_last();
    }

    fn names(&self) -> Vec<String> {
        let seen = self.seen.lock().unwrap();
        seen.starts.iter().map(|(name, _)| name.clone()).collect()
    }

    /// The seconds between each start and the one before it.
    fn waits(&self) -> Vec<u64> {
        let seen = self.seen.lock().unwrap();
        let pairs = seen.starts.windows(2);
        pairs.map(|two| (two[1].1 - two[0].1).as_secs()).collect()
    }
}

impl Starter for Fake {
    type Running = usize;

    fn start(&mut self, part: &Part) -> io::Result<usize> {
        let mut seen = self.seen.lock().unwrap();
        seen.starts.push((part.name.clone(), Instant::now()));
        let this = seen.starts.len() - 1;
        match seen.next {
            Next::Runs => {}
            Next::EndsAtOnce => {
                seen.ended.insert(this);
                self.news.notify_one();
            }
            Next::DoesNotStart => return Err(io::Error::other("no")),
        }
        Ok(this)
    }

    fn runs(&self, running: &usize) -> bool {
        !self.seen.lock().unwrap().ended.contains(running)
    }

    fn was_sent_away(&self, running: &usize) -> bool {
        self.seen.lock().unwrap().sent_away.contains(running)
    }

    fn news(&self) -> Arc<Notify> {
        self.news.clone()
    }
}

fn spec(parts: &[(&str, &str)]) -> Option<Configured> {
    let plugins = parts.iter().map(|(name, key)| Plugin {
        name: (*name).to_owned(),
        key: (*key).to_owned(),
        remembers: !key.is_empty(),
        program: Some(Program::default()),
        ..Plugin::default()
    });
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: plugins.collect(),
        ..Spec::default()
    };
    Some(Configured {
        revision: 1,
        spec: spec.encode_to_vec().into(),
    })
}

async fn passes(seconds: u64) {
    sleep(Duration::from_secs(seconds)).await;
}

#[tokio::test(start_paused = true)]
async fn a_part_that_keeps_ending_waits_longer_each_time() {
    for next in [Next::EndsAtOnce, Next::DoesNotStart] {
        let fake = Fake::default();
        fake.set(next);
        let (_core, configured) = watch::channel(spec(&[("arm", "")]));
        let keeping = tokio::spawn(parts::keep(configured, fake.clone()));

        passes(200).await;

        assert_eq!(fake.waits()[..9], [0, 1, 2, 4, 8, 16, 32, 60, 60]);
        keeping.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_part_that_ran_a_minute_is_started_again_at_once() {
    let fake = Fake::default();
    fake.set(Next::EndsAtOnce);
    let (_core, configured) = watch::channel(spec(&[("arm", "")]));
    tokio::spawn(parts::keep(configured, fake.clone()));
    // It has come to wait 4 s, and the start after that wait runs.
    passes(2).await;
    fake.set(Next::Runs);
    passes(100).await;

    let ended = Instant::now();
    fake.end_the_last();
    passes(1).await;

    let last = fake.seen.lock().unwrap().starts.last().unwrap().1;
    assert_eq!(last, ended);
    // And the next quick end is the first again.
    let before = fake.names().len();
    fake.end_the_last();
    passes(2).await;
    assert_eq!(fake.names().len(), before + 1);
}

#[tokio::test(start_paused = true)]
async fn a_part_that_the_core_has_end_is_started_again_at_once_and_counts_no_fault() {
    let fake = Fake::default();
    let (_core, configured) = watch::channel(spec(&[("llm", "one")]));
    tokio::spawn(parts::keep(configured, fake.clone()));
    passes(1).await;

    for _ in 0..8 {
        fake.send_the_last_away();
        passes(1).await;
    }
    // The first end by its own fault after them is the first still.
    fake.end_the_last();
    passes(1).await;

    assert_eq!(fake.names().len(), 10);
}

/// A part gives up a core that did not run, and ends: that is no fault of the part.
#[tokio::test(start_paused = true)]
async fn a_part_that_ends_after_the_core_was_away_is_started_again_at_once_each_time() {
    let fake = Fake::default();
    let (_core, configured) = watch::channel(spec(&[("brain", "")]));
    let keeping = tokio::spawn(parts::keep(configured, fake.clone()));
    passes(1).await;
    for round in 1..=4 {
        // The clock goes on, and nothing of the core runs meanwhile.
        advance(Duration::from_secs(30)).await;
        fake.end_the_last();
        passes(1).await;
        assert_eq!(fake.names().len(), 1 + round, "round {round}");
    }

    // Long after, an end is counted again: at once after the first, then after a wait.
    passes(20).await;
    fake.end_the_last();
    passes(1).await;
    fake.end_the_last();
    sleep(Duration::from_millis(500)).await;
    assert_eq!(fake.names().len(), 6);
    passes(1).await;
    assert_eq!(fake.names().len(), 7);
    keeping.abort();
}

#[tokio::test(start_paused = true)]
async fn a_part_that_the_spec_changes_is_started_at_once_and_no_other() {
    let fake = Fake::default();
    let (core, configured) = watch::channel(spec(&[("arm", ""), ("llm", "one")]));
    tokio::spawn(parts::keep(configured, fake.clone()));
    passes(1).await;
    // The second of them keeps ending, and has come to wait.
    fake.set(Next::EndsAtOnce);
    fake.end_the_last();
    passes(20).await;
    let before = fake.names().len();
    fake.set(Next::Runs);

    core.send(spec(&[("arm", ""), ("llm", "two")])).unwrap();
    passes(1).await;

    assert_eq!(fake.names()[before..], ["llm"]);
    assert_eq!(fake.names().iter().filter(|name| *name == "arm").count(), 1);
}

#[tokio::test(start_paused = true)]
async fn nothing_is_started_again_when_the_core_is_gone() {
    let fake = Fake::default();
    let (core, configured) = watch::channel(spec(&[("arm", "")]));
    let keeping = tokio::spawn(parts::keep(configured, fake.clone()));
    passes(1).await;

    drop(core);
    keeping.await.unwrap();
    fake.end_the_last();
    passes(100).await;

    assert_eq!(fake.names(), ["arm"]);
}
