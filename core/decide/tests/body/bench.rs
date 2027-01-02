//! A core on its own, whose words are said and heard one by one.

use adam_core_decide::{
    ActionId, Core, Joined, Kind, Lane, LinkId, Now, Out, Part, Record, Settings, Ticket,
};
use adam_link::word::Word as W;
use adam_link::*;

pub const ARM: LinkId = 1;
pub const MIND: LinkId = 2;
pub const OTHER: LinkId = 3;

pub const BEND: u32 = 1;
pub const FEEL: u32 = 2;
pub const GROW: u32 = 3;
pub const CATCH: u32 = 4;
pub const DIG: u32 = 5;
pub const PEEK: u32 = 6;

pub struct Bench {
    pub core: Core,
    pub now_us: u64,
    /// All that came out and was not looked at.
    pub out: Vec<Out>,
    /// What is on the disk.
    pub disk: Vec<Record>,
    /// Writes are answered at once.
    pub writes: bool,
    pub waiting: Vec<(Ticket, Record)>,
}

pub fn part(name: &str) -> Part {
    Part {
        name: name.into(),
        joined: Joined::All,
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        shares_memory: false,
        asks_to_register: false,
        reach: adam_link::Reach::Unspecified,
        remembers: false,
        may_halt: false,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

pub fn hello() -> Hello {
    Hello {
        versions: vec![1],
        max_word: 4_096,
        lost_after_ms: 60_000,
        ..Hello::default()
    }
}

pub fn limb() -> Kind {
    Kind::parse(&crate::package::limb()).unwrap()
}

pub fn limits() -> Limits {
    Limits {
        safe_within_ms: 10,
        max_open: 8,
        max_arguments: 64,
        dead_within_ms: 50,
        guard: Guard::DeviceTimeout.into(),
        ..Limits::default()
    }
}

pub fn device(number: u32, name: &str) -> Device {
    Device {
        number,
        name: name.into(),
        kind: Some(limb().version()),
        limits: Some(limits()),
        state: DeviceState::Ready.into(),
        ..Device::default()
    }
}

pub fn register(mark: u64, devices: Vec<Device>) -> W {
    W::Register(Register {
        unit: Some(Unit {
            mark,
            ..Unit::default()
        }),
        devices,
        more: false,
    })
}

fn start(run: u64, kinds: Vec<Kind>, records: Vec<Record>) -> Core {
    let settings = Settings {
        run,
        max_word: 65_536,
        max_event: 4_096,
        room: 4_096,
        readers: 2,
    };
    let mut last = run << 32;
    let random = Box::new(move || {
        last += 1;
        last
    });
    Core::new(settings, kinds, random, Now { us: 1, unix_ns: 0 }, records)
}

impl Bench {
    pub fn empty(kinds: Vec<Kind>) -> Self {
        Self {
            core: start(1, kinds, Vec::new()),
            now_us: 1,
            out: Vec::new(),
            disk: Vec::new(),
            writes: true,
            waiting: Vec::new(),
        }
    }

    /// An arm with the device `left`, and a mind that holds it.
    pub fn new() -> Self {
        let mut bench = Self::empty(vec![limb()]);
        bench.join(ARM, "arm");
        bench.say(ARM, register(0, vec![device(7, "left")]));
        bench.user(MIND, "mind");
        bench.out.clear();
        bench
    }

    pub fn join(&mut self, link: LinkId, name: &str) {
        self.core.opened(link, part(name));
        self.say(link, W::Hello(hello()));
    }

    pub fn user(&mut self, link: LinkId, name: &str) {
        self.core.opened(link, part(name));
        self.user_says_hello(link, true);
    }

    /// A part that uses the device and does not hold it.
    pub fn reader(&mut self, link: LinkId, name: &str) {
        self.core.opened(link, part(name));
        self.user_says_hello(link, false);
    }

    pub fn user_says_hello(&mut self, link: LinkId, holds: bool) {
        let uses = vec![Use {
            kind: limb().name,
            holds,
            ..Use::default()
        }];
        self.say(link, W::Hello(Hello { uses, ..hello() }));
    }

    /// The core is killed and another begins with the same disk.
    pub fn restart(&mut self) {
        self.restart_with(vec![limb()]);
    }

    pub fn restart_with(&mut self, kinds: Vec<Kind>) {
        self.core = start(2, kinds, self.disk.clone());
        self.out.clear();
        self.waiting.clear();
    }

    pub fn say(&mut self, link: LinkId, word: W) {
        self.say_word(link, Word { word: Some(word) });
    }

    pub fn say_word(&mut self, link: LinkId, word: Word) {
        let now = Now {
            us: self.now_us,
            unix_ns: 0,
        };
        self.core.heard(link, word, now);
        self.gather();
    }

    pub fn gather(&mut self) {
        loop {
            let out = self.core.take();
            if out.is_empty() {
                return;
            }
            for out in out {
                if let Out::Write { ticket, record } = &out {
                    self.waiting.push((*ticket, record.clone()));
                }
                self.out.push(out);
            }
            if self.writes {
                self.write();
            }
        }
    }

    /// The disk takes all that it was given.
    pub fn write(&mut self) {
        for (ticket, record) in std::mem::take(&mut self.waiting) {
            self.disk.push(record);
            self.core.written(ticket);
        }
    }

    pub fn wait(&mut self, ms: u64) {
        for _ in 0..ms / 50 {
            self.now_us += 50_000;
            self.core.tick(Now {
                us: self.now_us,
                unix_ns: 0,
            });
            self.gather();
        }
    }

    /// What a link was sent since this was called last, without signs of life.
    pub fn heard(&mut self, by: LinkId) -> Vec<(Lane, W)> {
        let mut heard = Vec::new();
        self.out.retain(|out| match out {
            Out::Send {
                link, lane, words, ..
            } if *link == by => {
                heard.extend(words.iter().map(|word| (*lane, word.word.clone().unwrap())));
                false
            }
            _ => true,
        });
        heard.retain(|(_, word)| !matches!(word, W::Alive(_)));
        heard
    }

    pub fn origin(&mut self, link: LinkId) -> u64 {
        let hello = self.out.iter().rev().find_map(|out| match out {
            Out::Send {
                link: to, words, ..
            } if *to == link => match &words[0].word {
                Some(W::Hello(hello)) => Some(hello.origin),
                _ => None,
            },
            _ => None,
        });
        hello.unwrap()
    }

    /// The reports that the link was sent of this action since it was asked last.
    pub fn reports(&mut self, by: LinkId, id: ActionId) -> Vec<report::What> {
        let reports = self
            .heard(by)
            .into_iter()
            .filter_map(|(_, word)| match word {
                W::Report(report) if report.key == Some(id.into()) => report.what,
                _ => None,
            });
        reports.collect()
    }
}

/// How a report says that an action did not begin or ended.
pub fn why(what: &report::What) -> (Option<Outcome>, Why) {
    match what {
        report::What::Ended(ended) => (Some(ended.outcome()), ended.why()),
        report::What::NotStarted(not) => (None, not.why()),
        other => panic!("no end: {other:?}"),
    }
}

pub fn act(id: ActionId, kind: u32, arguments: &[u8]) -> Act {
    Act {
        device: 1,
        r#type: kind,
        key: Some(id.into()),
        arguments: arguments.to_vec(),
        epoch: u32::MAX,
        ..Act::default()
    }
}

pub fn ended(outcome: Outcome, why: Why) -> report::What {
    report::What::Ended(Ended {
        outcome: outcome.into(),
        why: why.into(),
        ..Ended::default()
    })
}

pub fn said(id: ActionId, what: report::What) -> W {
    W::Report(Report {
        key: Some(id.into()),
        retry: 0,
        what: Some(what),
    })
}

pub fn stopped(epoch: u32) -> W {
    W::Stopped(Stopped {
        epoch,
        ..Stopped::default()
    })
}
