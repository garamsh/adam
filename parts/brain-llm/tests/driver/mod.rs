//! A mind driven by hand, whose writes are stored at once unless the test holds them.

#![allow(dead_code, reason = "each file of tests uses a part of it")]
#![allow(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

use std::time::Duration;

use adam_brain_llm::mind::{Config, Dev, Effect, Event, Mind, Names, News, Refused, Said};
use adam_brain_llm::provider::{Block, Call, Reply, Request, Stop, Turn, Usage};
use adam_sdk::end::Outcome;
use adam_sdk::kinds::{command, files, text};

pub struct Keys;
impl Names for Keys {
    fn call(&self, r: u64, c: usize, s: u32) -> Option<String> {
        Some(format!("b-{r}-{c}-{s}"))
    }
    fn text(&self, r: u64) -> Option<String> {
        Some(format!("b-{r}"))
    }
}
pub fn config() -> Config {
    Config {
        model: "m".into(),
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
        price: [0; 4],
        parts_wait: Duration::from_secs(10),
    }
}
fn devices() -> Vec<Dev> {
    [command::KIND, files::KIND, text::KIND]
        .map(|kind| Dev {
            name: kind.into(),
            kind: kind.into(),
        })
        .to_vec()
}
/// Where the brain says its answers, and nothing else.
pub fn chat() -> Vec<Dev> {
    vec![Dev {
        name: "user.text".into(),
        kind: text::KIND.into(),
    }]
}
/// A brain whose writes the test can hold back.
pub struct Driver {
    pub m: Mind,
    pub now: u64,
    pub log: Vec<Effect>,
    pub hold: bool,
    pub pending: Vec<u64>,
}
impl Driver {
    pub fn new() -> Self {
        Self::with(None)
    }
    pub fn with(snapshot: Option<&[u8]>) -> Self {
        let mut d = Driver {
            m: Mind::new(config()),
            now: 1000,
            log: vec![],
            hold: false,
            pending: vec![],
        };
        d.ev(Event::Started {
            next_record: 10,
            unregistered: Vec::new(),
        });
        if let Some(s) = snapshot {
            d.ev(Event::Snapshot { data: s.to_vec() });
        }
        d.ev(Event::CaughtUp);
        d.ev(Event::Devices(devices()));
        d
    }
    /// A brain with no computer yet, whose core says that `parts` have not registered.
    pub fn awaiting(parts: &[&str]) -> Self {
        let mut d = Driver {
            m: Mind::new(config()),
            now: 1000,
            log: vec![],
            hold: false,
            pending: vec![],
        };
        d.ev(Event::Devices(chat()));
        d.ev(Event::Started {
            next_record: 10,
            unregistered: parts.iter().map(|part| (*part).to_owned()).collect(),
        });
        d.ev(Event::CaughtUp);
        d
    }
    /// Lets the time pass and wakes the brain.
    pub fn pass(&mut self, time: Duration) {
        self.now += u64::try_from(time.as_millis()).unwrap();
        self.ev(Event::Timer);
    }
    /// The names of the tools of the newest request.
    pub fn offered(&self) -> Vec<String> {
        let tools = &self.asks().last().unwrap().tools;
        tools.iter().map(|tool| tool.name.clone()).collect()
    }
    /// Takes an event; writes are stored at once unless `hold`.
    pub fn ev(&mut self, e: Event) {
        let mut q = vec![e];
        while let Some(e) = q.pop() {
            for f in self.m.step(&Keys, Duration::from_millis(self.now), e) {
                match &f {
                    Effect::Write { number, .. } => {
                        if self.hold {
                            self.pending.push(*number)
                        } else {
                            q.push(Event::Stored(*number))
                        }
                    }
                    Effect::Snapshot { up_to, .. } => q.push(Event::SnapshotStored(*up_to)),
                    _ => {}
                }
                self.log.push(f);
            }
        }
    }
    pub fn free(&mut self) {
        self.hold = false;
        for n in std::mem::take(&mut self.pending) {
            self.ev(Event::Stored(n));
        }
    }
    /// Starts a new mind from what is written so far.
    pub fn restart(&mut self, config: Config) {
        self.restart_with(config, devices());
    }
    /// Starts again on a body that has `there`.
    pub fn restart_with(&mut self, config: Config, there: Vec<Dev>) {
        let records: Vec<(u64, Vec<u8>)> = (self.log.iter())
            .filter_map(|effect| match effect {
                Effect::Write { number, data, .. } => Some((*number, data.clone())),
                _ => None,
            })
            .collect();
        self.m = Mind::new(config);
        self.ev(Event::Started {
            next_record: records.last().map_or(10, |(number, _)| number + 1),
            unregistered: Vec::new(),
        });
        for (number, data) in records {
            self.ev(Event::Record { number, data });
        }
        self.ev(Event::CaughtUp);
        self.ev(Event::Devices(there));
    }
    pub fn words(&mut self, n: u64, t: &str) {
        self.ev(Event::Input {
            number: n,
            said: Said::Words {
                source: "p".into(),
                trusted: true,
                text: t.into(),
            },
        })
    }
    pub fn stop(&mut self, n: u64) {
        self.ev(Event::Input {
            number: n,
            said: Said::Stop {
                reason: "cancelled".into(),
            },
        })
    }
    pub fn answers(&mut self, t: &str, calls: &[(&str, &str)]) {
        let calls = calls
            .iter()
            .enumerate()
            .map(|(i, (n, a))| Call {
                id: format!("c{i}"),
                name: n.to_string(),
                input: a.to_string(),
            })
            .collect();
        self.ev(Event::Answered {
            answer: Ok(Reply {
                raw: "raw".into(),
                text: t.into(),
                calls,
                stop: Stop::Done,
            }),
            used: Usage::default(),
            jitter: 0.0,
        })
    }
    pub fn end(&mut self, key: &str, outcome: Outcome) {
        let detail = command::Ran {
            how: command::How::Exit(0),
            ..Default::default()
        }
        .encode()
        .to_vec();
        self.ev(Event::Acted {
            key: key.into(),
            news: News::Ended {
                outcome,
                text: String::new(),
                detail,
                trusted: false,
            },
        })
    }
    pub fn sent(&self) -> Vec<(String, String)> {
        self.log
            .iter()
            .filter_map(|e| match e {
                Effect::Send(i) => Some((i.key.clone(), i.action.clone())),
                _ => None,
            })
            .collect()
    }
    pub fn asks(&self) -> Vec<&Request> {
        self.log
            .iter()
            .filter_map(|e| match e {
                Effect::Ask(r) => Some(&**r),
                _ => None,
            })
            .collect()
    }
    pub fn cancels(&self) -> Vec<String> {
        self.log
            .iter()
            .filter_map(|e| match e {
                Effect::Cancel(k) => Some(k.clone()),
                _ => None,
            })
            .collect()
    }
    pub fn says(&self) -> Vec<String> {
        self.log
            .iter()
            .filter_map(|e| match e {
                Effect::Send(i) if i.action == text::SAY => {
                    Some(text::Say::decode(&i.args).unwrap().text)
                }
                _ => None,
            })
            .collect()
    }
}
pub fn refused(d: &mut Driver, key: &str, refused: Refused, why: &str) {
    d.ev(Event::Acted {
        key: key.into(),
        news: News::NotStarted {
            unexplained: false,
            again: false,
            refused,
            text: why.into(),
        },
    });
}
pub fn last_result(d: &Driver) -> (String, bool) {
    let request = *d.asks().last().unwrap();
    let Some(Turn::Brain(blocks)) = request.turns.last() else {
        panic!("{:?}", request.turns.last());
    };
    let Some(Block::Result { text, failed, .. }) = blocks.last() else {
        panic!("{blocks:?}");
    };
    (text.clone(), *failed)
}
