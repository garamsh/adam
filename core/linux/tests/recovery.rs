//! The deciding part with its store, killed before and after each write: no action is done twice, no end is lost,
//! and a halt that is on the disk holds.
//!
//! The thing lives through the kills with its memory, and the part that wants things begins anew each time.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "../../decide/tests/body/package.rs"]
mod package;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use adam_core_decide::{ActionId, Core, Joined, Kind, LinkId, Now, Out, Part, Record, Settings};
use adam_core_linux::store::{Room, Store};
use adam_link::word::Word as W;
use adam_link::*;

const THING: LinkId = 1;
const USER: LinkId = 2;
const BEND: u32 = 1;
const GROW: u32 = 3;

/// At which write the core is killed, and whether the write is done before.
#[derive(Clone, Copy, Debug)]
struct Kill {
    at: usize,
    after: bool,
}

#[derive(Clone)]
enum Kept {
    Running { retry: u32, steps: u32 },
    Over { retry: u32, what: report::What },
}

/// A thing with one device, which remembers its actions until it is told to forget them.
#[derive(Default)]
struct Thing {
    mark: u64,
    table: BTreeMap<ActionId, Kept>,
    /// How often each action really began.
    began: BTreeMap<ActionId, u32>,
}

fn ended(outcome: Outcome) -> report::What {
    report::What::Ended(Ended {
        outcome: outcome.into(),
        ..Ended::default()
    })
}

fn report(id: ActionId, retry: u32, what: report::What) -> W {
    W::Report(Report {
        key: Some(id.into()),
        retry,
        what: Some(what),
    })
}

impl Thing {
    fn hello() -> W {
        W::Hello(Hello {
            versions: vec![1],
            max_word: 4096,
            lost_after_ms: 1_000,
            ..Hello::default()
        })
    }

    fn register(&self) -> W {
        let limits = Limits {
            safe_within_ms: 10,
            max_open: 4,
            max_arguments: 64,
            dead_within_ms: 50,
            guard: Guard::DeviceTimeout.into(),
            ..Limits::default()
        };
        let device = Device {
            number: 7,
            name: "left".into(),
            kind: Some(Kind::parse(&package::limb()).unwrap().version()),
            limits: Some(limits),
            state: DeviceState::Ready.into(),
            ..Device::default()
        };
        let unit = Unit {
            mark: self.mark,
            ..Unit::default()
        };
        W::Register(Register {
            unit: Some(unit),
            devices: vec![device],
            more: false,
        })
    }

    /// Ends all that runs, and what is to be said of it. The same happens when the core is gone, which nobody is
    /// told then.
    fn stop_all(&mut self) -> Vec<W> {
        let mut says = Vec::new();
        for (id, kept) in &mut self.table {
            if let Kept::Running { retry, .. } = *kept {
                let what = ended(Outcome::Stopped);
                says.push(report(*id, retry, what.clone()));
                *kept = Kept::Over { retry, what };
            }
        }
        says
    }

    fn hear(&mut self, word: W) -> Vec<W> {
        let mut says = Vec::new();
        match word {
            W::Hello(_) => says.push(self.register()),
            W::Registered(registered) => {
                assert!(registered.taken, "{}", registered.text);
                if registered.mark != self.mark {
                    self.mark = registered.mark;
                    self.table.clear();
                }
                for (id, kept) in &self.table {
                    if let Kept::Over { retry, what } = kept {
                        says.push(report(*id, *retry, what.clone()));
                    }
                }
            }
            W::Act(act) => {
                let id = ActionId::from(act.key.unwrap());
                assert!(
                    !self.table.contains_key(&id),
                    "{id:?} came while it is kept"
                );
                *self.began.entry(id).or_default() += 1;
                let retry = act.retry;
                self.table.insert(id, Kept::Running { retry, steps: 2 });
                says.push(report(id, retry, report::What::Running(Running::default())));
            }
            W::Ask(ask) => {
                let id = ActionId::from(ask.key.unwrap());
                let (retry, what) = match self.table.get(&id) {
                    Some(Kept::Running { retry, .. }) => {
                        (*retry, report::What::Running(Running::default()))
                    }
                    Some(Kept::Over { retry, what }) => (*retry, what.clone()),
                    None => (ask.retry, report::What::NotStarted(NotStarted::default())),
                };
                says.push(report(id, retry, what));
            }
            W::Settle(settle) => {
                for key in settle.keys {
                    self.table.remove(&key.into());
                }
            }
            W::Stop(stop) => match stop.what {
                Some(stop::What::One(one)) => {
                    let id = ActionId::from(one.key.unwrap());
                    if let Some(Kept::Running { retry, .. }) = self.table.get(&id).cloned() {
                        let what = ended(Outcome::Stopped);
                        self.table.insert(
                            id,
                            Kept::Over {
                                retry,
                                what: what.clone(),
                            },
                        );
                        says.push(report(id, retry, what));
                    }
                }
                _ => {
                    says.extend(self.stop_all());
                    says.push(W::Stopped(Stopped {
                        epoch: stop.epoch,
                        ..Stopped::default()
                    }));
                }
            },
            _ => {}
        }
        says
    }

    fn step(&mut self) -> Vec<W> {
        let mut says = Vec::new();
        for (id, kept) in &mut self.table {
            if let Kept::Running { retry, steps } = kept {
                *steps = steps.saturating_sub(1);
                if *steps == 0 {
                    let (retry, what) = (*retry, ended(Outcome::Done));
                    *kept = Kept::Over {
                        retry,
                        what: what.clone(),
                    };
                    says.push(report(*id, retry, what));
                }
            }
        }
        says
    }
}

struct Body<'a> {
    folder: &'a Path,
    core: Core,
    /// None only while the core is started again.
    store: Option<Store>,
    thing: Thing,
    now_us: u64,
    runs: u64,
    /// Writes of all runs so far.
    writes: usize,
    kill: Option<Kill>,
    killed: bool,
    /// What is on the disk of each kind that the checks ask for.
    open_on_disk: BTreeSet<ActionId>,
    halted_on_disk: bool,
    origin: u64,
    device: Option<Device>,
    last: u64,
    /// Words on their way to the core.
    to_core: VecDeque<(LinkId, W)>,
}

fn start(folder: &Path, run: u64, now_us: u64) -> (Core, Store) {
    let (store, records) = Store::open(
        folder,
        Room {
            ends: 1 << 16,
            stops: 1 << 16,
        },
    )
    .unwrap();
    let settings = Settings {
        run,
        max_word: 4096,
        max_event: 1 << 20,
        room: 4096,
        readers: 2,
    };
    let mut random = run << 32;
    let random = Box::new(move || {
        random += 1;
        random
    });
    let now = Now {
        us: now_us,
        unix_ns: 0,
    };
    let kinds = vec![Kind::parse(&package::limb()).unwrap()];
    (Core::new(settings, kinds, random, now, records), store)
}

impl<'a> Body<'a> {
    fn new(folder: &'a Path, kill: Option<Kill>) -> Self {
        let (core, store) = start(folder, 1, 1);
        let mut body = Self {
            folder,
            core,
            store: Some(store),
            thing: Thing::default(),
            now_us: 1,
            runs: 1,
            writes: 0,
            kill,
            killed: false,
            open_on_disk: BTreeSet::new(),
            halted_on_disk: false,
            origin: 0,
            device: None,
            last: 0,
            to_core: VecDeque::new(),
        };
        body.connect();
        body
    }

    fn connect(&mut self) {
        let part = |name: &str| Part {
            name: name.into(),
            lost_after_ms: 1_000,
            away_after_ms: 20_000,
            joined: Joined::All,
            shares_memory: false,
            remembers: false,
            reach: adam_link::Reach::Unspecified,
            may_halt: false,
            asks_to_register: false,
            unguarded: Vec::new(),
            trusted: Vec::new(),
        };
        self.core.opened(THING, part("arm"));
        self.core.opened(USER, part("mind"));
        self.origin = 0;
        self.device = None;
        self.last = 0;
        self.to_core.push_back((THING, Thing::hello()));
        self.to_core.push_back((
            USER,
            W::Hello(Hello {
                versions: vec![1],
                max_word: 4096,
                lost_after_ms: 1_000,
                uses: vec![Use {
                    kind: "never.seen/limb/v1".into(),
                    holds: true,
                    ..Use::default()
                }],
                ..Hello::default()
            }),
        ));
    }

    fn now(&self) -> Now {
        Now {
            us: self.now_us,
            unix_ns: 0,
        }
    }

    /// The core is killed and started again on what the disk holds.
    fn restart(&mut self) {
        self.killed = true;
        self.runs += 1;
        // The store is let go before the next core takes it.
        self.store = None;
        let (core, store) = start(self.folder, self.runs, self.now_us);
        (self.core, self.store) = (core, Some(store));
        assert!(
            !self.halted_on_disk || self.core.halted().is_some(),
            "a halt that is on the disk is gone"
        );
        self.thing.stop_all();
        self.to_core.clear();
        self.connect();
    }

    /// Carries out what the core gives, until it is killed or has no more to give.
    fn carry_out(&mut self) {
        loop {
            let outs = self.core.take();
            if outs.is_empty() {
                return;
            }
            for out in outs {
                match out {
                    Out::Write { ticket, record } => {
                        let kill = self.kill.filter(|kill| kill.at == self.writes);
                        self.writes += 1;
                        if kill.is_some_and(|kill| !kill.after) {
                            return self.restart();
                        }
                        self.store.as_mut().unwrap().write(&record).unwrap();
                        self.note(&record);
                        if kill.is_some() {
                            return self.restart();
                        }
                        self.core.written(ticket);
                    }
                    Out::Send { link, words, .. } => {
                        for word in words {
                            let word = word.word.unwrap();
                            match link {
                                THING => self.reach_thing(word),
                                _ => self.reach_user(word),
                            }
                        }
                    }
                    Out::Stopped { .. }
                    | Out::Lost { .. }
                    | Out::Memory { .. }
                    | Out::Doing { .. }
                    | Out::Event(_)
                    | Out::MayRegister { .. } => {}
                }
            }
        }
    }

    fn note(&mut self, record: &Record) {
        match record {
            Record::Opened(opened) => {
                self.open_on_disk.insert(opened.id);
            }
            Record::Settled(id) => {
                self.open_on_disk.remove(id);
            }
            Record::Halted { .. } => self.halted_on_disk = true,
            Record::Resumed(_) => self.halted_on_disk = false,
            Record::Unit { .. }
            | Record::Forgotten(_)
            | Record::Stopped(_)
            | Record::Memory(_)
            | Record::Input(_)
            | Record::State(_)
            | Record::Unknown { .. }
            | Record::Ended(_)
            | Record::Forget { .. }
            | Record::Erase(_)
            | Record::Erased { .. } => {}
        }
    }

    fn reach_thing(&mut self, word: W) {
        if let W::Act(act) = &word {
            // Nothing that must not be done twice is sent before it is on the disk.
            let id = ActionId::from(act.key.unwrap());
            assert!(self.open_on_disk.contains(&id), "{id:?} is not on the disk");
        }
        if let W::Settle(settle) = &word {
            for key in &settle.keys {
                let id = ActionId::from(*key);
                assert!(
                    !self.open_on_disk.contains(&id),
                    "{id:?} is forgotten by the thing and not by the disk"
                );
            }
        }
        for said in self.thing.hear(word) {
            self.to_core.push_back((THING, said));
        }
    }

    fn reach_user(&mut self, word: W) {
        match word {
            W::Hello(hello) => self.origin = hello.origin,
            W::Register(register) => self.device = register.devices.into_iter().next(),
            _ => {}
        }
    }

    /// 10 ms pass, in which all words arrive.
    fn step(&mut self) {
        self.now_us += 10_000;
        for said in self.thing.step() {
            self.to_core.push_back((THING, said));
        }
        self.to_core.push_back((THING, W::Alive(Alive::default())));
        self.to_core.push_back((USER, W::Alive(Alive::default())));
        self.core.tick(self.now());
        self.carry_out();
        while let Some((link, word)) = self.to_core.pop_front() {
            self.core.heard(link, Word { word: Some(word) }, self.now());
            self.carry_out();
        }
    }

    fn steps(&mut self, count: usize) {
        for _ in 0..count {
            self.step();
        }
    }

    fn act(&mut self, kind: u32, arguments: &[u8]) -> Option<ActionId> {
        let device = self.device.clone()?;
        self.last += 1;
        let id = ActionId {
            origin: self.origin,
            number: self.last,
        };
        self.to_core.push_back((
            USER,
            W::Act(Act {
                device: device.number,
                r#type: kind,
                key: Some(id.into()),
                arguments: arguments.to_vec(),
                epoch: device.epoch,
                ..Act::default()
            }),
        ));
        self.step();
        Some(id)
    }
}

/// Opens, ends, stops, halts and resumes, and then lets all come to rest.
fn a_life(body: &mut Body<'_>) {
    body.steps(3);
    body.act(BEND, &[0x08, 10]);
    body.steps(4);
    body.act(GROW, &[0x0a, 1, b'y']);
    if let Some(id) = body.act(BEND, &[0x08, 20]) {
        let one = stop::What::One(StopOne {
            key: Some(id.into()),
            retry: 0,
        });
        let stop = Stop {
            what: Some(one),
            epoch: 0,
        };
        body.to_core.push_back((USER, W::Stop(stop)));
    }
    body.steps(4);
    body.act(GROW, &[0x0a, 1, b'z']);
    body.core.halt("host", "");
    body.carry_out();
    body.steps(4);
    if let Some(number) = body.core.halted() {
        body.core.resume(number);
        body.carry_out();
    }
    body.steps(4);
    body.act(BEND, &[0x08, 30]);
    body.steps(10);
}

fn check(mut body: Body<'_>, kill: Option<Kill>) {
    assert!(
        body.thing.began.values().all(|times| *times == 1),
        "{kill:?}: done twice: {:?}",
        body.thing.began
    );
    // Every end came to the core, which let the thing forget it.
    assert!(
        body.thing.table.is_empty(),
        "{kill:?}: the thing still keeps {:?}",
        body.thing.table.keys()
    );
    assert_eq!(body.core.open().count(), 0, "{kill:?}");
    assert!(body.open_on_disk.is_empty(), "{kill:?}");
    // And the disk itself has no action left.
    body.store = None;
    let (_, records) = Store::open(body.folder, Room::default()).unwrap();
    let left = records
        .iter()
        .filter(|record| matches!(record, Record::Opened(_)));
    assert_eq!(left.count(), 0, "{kill:?}: {records:?}");
}

#[test]
fn a_kill_before_or_after_any_write_does_nothing_twice_and_loses_no_end() {
    let folder = tempfile::tempdir().unwrap();
    let mut whole = Body::new(folder.path(), None);
    a_life(&mut whole);
    let writes = whole.writes;
    assert_eq!(whole.thing.began.len(), 5);
    check(whole, None);
    for at in 0..writes {
        for after in [false, true] {
            let kill = Kill { at, after };
            let folder = tempfile::tempdir().unwrap();
            let mut body = Body::new(folder.path(), Some(kill));
            a_life(&mut body);
            assert!(body.killed, "{kill:?} was not reached");
            check(body, Some(kill));
        }
    }
}
