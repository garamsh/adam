//! A body around the deciding part of the core, with a made-up clock: a disk that is cut off at any moment, links
//! that lose words, a thing that does what it is told, and a part that wants things.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use adam_core_decide::{
    ActionId, Core, Joined, Kind, Lane, LinkId, Now, Out, Part, Record, Settings, Ticket,
};
use adam_link::word::Word as W;
use adam_link::*;

pub const THING: LinkId = 1;
pub const USER: LinkId = 2;
/// A part that reads the device, and says nothing of what it hears.
pub const DEAF: LinkId = 3;
pub const LIMB: &str = "never.seen/limb/v1";

pub const BEND: u32 = 1;
pub const FEEL: u32 = 2;
pub const GROW: u32 = 3;

/// Random numbers that are the same each time for a seed.
pub struct Dice(pub u64);

impl Dice {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// True once in so many times.
    pub fn one_in(&mut self, many: u64) -> bool {
        self.next().is_multiple_of(many)
    }
}

/// What the thing keeps of an action, which lives as long as its mark.
#[derive(Clone, Debug)]
enum Kept {
    Running { kind: u32, until_us: u64 },
    Over(report::What),
}

/// A thing with one device, as the contract asks it to be.
pub struct Thing {
    /// 0: none.
    pub session: u32,
    hello_us: u64,
    heard_us: u64,
    mark: u64,
    table: BTreeMap<ActionId, (u32, Kept)>,
    epoch: u32,
    /// Its device's number. One that was taken out comes back with another.
    number: u32,
    state: DeviceState,
    dead_within_ms: u32,
    pub is_registered: bool,
    /// The next stop leaves it unsure.
    pub is_unsure: bool,
    never: BTreeSet<ActionId>,
    /// What really began, and how often: the truth that the rest is held against.
    pub began: BTreeMap<ActionId, Vec<u32>>,
    pub done: BTreeSet<ActionId>,
    out: Vec<(bool, W)>,
}

fn over(outcome: Outcome, why: Why) -> report::What {
    report::What::Ended(Ended {
        outcome: outcome.into(),
        why: why.into(),
        ..Ended::default()
    })
}

impl Thing {
    fn new() -> Self {
        Self {
            session: 0,
            hello_us: 0,
            heard_us: 0,
            mark: 0,
            table: BTreeMap::new(),
            epoch: 0,
            number: 7,
            state: DeviceState::Ready,
            dead_within_ms: 50,
            is_registered: false,
            is_unsure: false,
            never: BTreeSet::new(),
            began: BTreeMap::new(),
            done: BTreeSet::new(),
            out: Vec::new(),
        }
    }

    fn limits(&self) -> Limits {
        Limits {
            safe_within_ms: 10,
            max_open: 4,
            max_arguments: 64,
            dead_within_ms: self.dead_within_ms,
            guard: Guard::DeviceTimeout.into(),
            ..Limits::default()
        }
    }

    fn device(&self) -> Device {
        Device {
            number: self.number,
            name: "left".into(),
            kind: Some(Kind::parse(&crate::package::limb()).unwrap().version()),
            limits: Some(self.limits()),
            state: self.state.into(),
            ..Device::default()
        }
    }

    pub fn running(&self) -> usize {
        self.table
            .values()
            .filter(|(_, kept)| matches!(kept, Kept::Running { .. }))
            .count()
    }

    pub fn holds(&self) -> usize {
        self.table.len()
    }

    /// Ends what runs. `all`: also what goes on without who began it.
    fn stop(&mut self, all: bool, why: Why) {
        for (id, (retry, kept)) in &mut self.table {
            if matches!(kept, Kept::Running { kind, .. } if all || *kind == BEND) {
                let end = over(Outcome::Stopped, why);
                *kept = Kept::Over(end.clone());
                self.out.push((false, report(*id, *retry, end)));
            }
        }
    }

    fn lose_session(&mut self) {
        self.session = 0;
        self.is_registered = false;
        self.stop(false, Why::SenderGone);
        self.out.clear();
        self.never.clear();
    }

    /// The program is killed. Without its memory nothing goes on.
    fn kill(&mut self, forgets: bool) {
        self.lose_session();
        if forgets {
            self.table.clear();
            self.mark = 0;
        }
    }

    fn tick(&mut self, now_us: u64) {
        if self.session != 0 && now_us > self.heard_us + 1_000_000 {
            self.lose_session();
        }
        if self.session == 0 && now_us > self.hello_us + 200_000 {
            self.hello_us = now_us;
            let hello = Hello {
                versions: vec![1],
                max_word: 256,
                lost_after_ms: 1_000,
                ..Hello::default()
            };
            self.out.push((false, W::Hello(hello)));
        }
        for (id, (retry, kept)) in &mut self.table {
            if matches!(kept, Kept::Running { until_us, .. } if now_us > *until_us) {
                let end = over(Outcome::Done, Why::Unspecified);
                *kept = Kept::Over(end.clone());
                self.done.insert(*id);
                self.out.push((false, report(*id, *retry, end)));
            }
        }
        if self.session != 0 {
            self.out.push((true, W::Alive(Alive::default())));
        }
    }

    fn hear(&mut self, session: u32, word: W, now_us: u64) {
        // A word of another session is passed over, but for a Bye that says that there is none.
        let any = matches!(word, W::Hello(_)) || session == 0 && matches!(word, W::Bye(_));
        if session != self.session && !any {
            return;
        }
        match word {
            W::Hello(hello) => {
                self.lose_session();
                self.session = hello.session;
                self.epoch = 0;
                self.out.clear();
                self.is_registered = false;
                (self.state, self.dead_within_ms) = (DeviceState::Ready, 50);
                let device = self.device();
                let unit = Unit {
                    mark: self.mark,
                    ..Unit::default()
                };
                let register = Register {
                    unit: Some(unit),
                    devices: vec![device],
                    more: false,
                };
                self.out.push((false, W::Register(register)));
            }
            _ if self.session == 0 => return,
            W::Bye(_) => return self.lose_session(),
            W::Registered(registered) => {
                assert!(registered.taken, "{}", registered.text);
                self.epoch = self.epoch.max(registered.epoch);
                self.is_registered = true;
                if registered.mark != self.mark {
                    self.stop(true, Why::SenderGone);
                    self.out.clear();
                    self.table.clear();
                    self.mark = registered.mark;
                }
                for (id, (retry, kept)) in &self.table {
                    if let Kept::Over(what) = kept {
                        self.out.push((false, report(*id, *retry, what.clone())));
                    }
                }
            }
            W::Act(act) => self.act(act, now_us),
            W::Ask(ask) => {
                let id = ActionId::from(ask.key.unwrap());
                let (retry, what) = match self.table.get(&id) {
                    Some((retry, Kept::Running { .. })) => {
                        (*retry, report::What::Running(Running::default()))
                    }
                    Some((retry, Kept::Over(what))) => (*retry, what.clone()),
                    None => (ask.retry, report::What::NotStarted(NotStarted::default())),
                };
                self.out.push((false, report(id, retry, what)));
            }
            W::Settle(settle) => {
                for key in settle.keys {
                    self.table.remove(&key.into());
                }
            }
            W::Stop(stop) => self.hear_stop(stop),
            _ => {}
        }
        self.heard_us = now_us;
    }

    fn act(&mut self, act: Act, now_us: u64) {
        let id = ActionId::from(act.key.unwrap());
        // One that never started can come again with a higher number.
        let again = |(retry, kept): &(u32, Kept)| {
            *retry < act.retry && matches!(kept, Kept::Over(report::What::NotStarted(_)))
        };
        assert!(self.table.get(&id).is_none_or(again), "{id:?} came twice");
        let guarded = self.dead_within_ms > 0 || act.r#type != BEND;
        let knows = guarded && self.state == DeviceState::Ready && act.device == self.number;
        let why = if !knows {
            // The core had not heard of it yet when it sent this.
            Some(Why::Away)
        } else if act.epoch < self.epoch {
            Some(Why::OldEpoch)
        } else if self.never.contains(&id) {
            Some(Why::StoppedBefore)
        } else if act.retry == 0 && act.arguments == [10, 1, b'x'] {
            // It is armed from then on.
            Some(Why::NotArmed)
        } else {
            None
        };
        if let Some(why) = why {
            let what = report::What::NotStarted(NotStarted {
                why: why.into(),
                ..NotStarted::default()
            });
            self.table.insert(id, (act.retry, Kept::Over(what.clone())));
            self.out.push((false, report(id, act.retry, what)));
            return;
        }
        self.began.entry(id).or_default().push(act.retry);
        let kept = Kept::Running {
            kind: act.r#type,
            until_us: now_us + 1_000 * (id.number % 7) * (id.number % 7) * 20,
        };
        self.table.insert(id, (act.retry, kept));
        self.out.push((
            false,
            report(id, act.retry, report::What::Running(Running::default())),
        ));
    }

    fn hear_stop(&mut self, stop: Stop) {
        match stop.what {
            Some(stop::What::One(one)) => {
                let id = ActionId::from(one.key.unwrap());
                match self.table.get_mut(&id) {
                    Some((retry, kept @ Kept::Running { .. })) => {
                        let end = over(Outcome::Stopped, Why::Stopped);
                        *kept = Kept::Over(end.clone());
                        self.out.push((false, report(id, *retry, end)));
                    }
                    Some(_) => {}
                    // The second one comes behind every word that could still begin it.
                    None => {
                        if !self.never.remove(&id) {
                            self.never.insert(id);
                        }
                    }
                }
            }
            Some(stop::What::Release(_)) => {
                self.epoch = self.epoch.max(stop.epoch);
                self.stop(false, Why::SenderGone);
                self.say_stopped(stop.epoch);
            }
            _ => {
                self.epoch = self.epoch.max(stop.epoch);
                self.stop(true, Why::Halt);
                self.say_stopped(stop.epoch);
            }
        }
    }

    fn say_stopped(&mut self, epoch: u32) {
        let unsure = core::mem::take(&mut self.is_unsure);
        let stopped = Stopped {
            epoch,
            unsure_devices: Vec::from_iter(unsure.then_some(self.number)),
            ..Stopped::default()
        };
        self.out.push((false, W::Stopped(stopped)));
    }
}

pub fn report(id: ActionId, retry: u32, what: report::What) -> W {
    W::Report(Report {
        key: Some(id.into()),
        retry,
        what: Some(what),
    })
}

/// A part that wants things and keeps no memory.
#[derive(Default)]
pub struct User {
    pub origin: u64,
    pub last: u64,
    pub device: Option<Device>,
    /// What it was told of each action and sending, in order.
    pub told: BTreeMap<(ActionId, u32), Vec<report::What>>,
}

/// One direction of a link: what is on its way, and when it is there.
#[derive(Default)]
struct Way {
    urgent: VecDeque<(u64, u32, W)>,
    other: VecDeque<(u64, u32, W)>,
}

impl Way {
    fn clear(&mut self) {
        self.urgent.clear();
        self.other.clear();
    }

    fn push(&mut self, urgent: bool, at: u64, session: u32, word: W) {
        let lane = if urgent {
            &mut self.urgent
        } else {
            &mut self.other
        };
        let at = lane.back().map_or(at, |(before, _, _)| at.max(*before));
        lane.push_back((at, session, word));
    }

    fn due(&mut self, now_us: u64) -> Option<(u32, W)> {
        for lane in [&mut self.urgent, &mut self.other] {
            if lane.front().is_some_and(|(at, _, _)| *at <= now_us) {
                return lane.pop_front().map(|(_, session, word)| (session, word));
            }
        }
        None
    }
}

pub struct World {
    pub core: Core,
    pub now_us: u64,
    pub dice: Dice,
    pub thing: Thing,
    pub user: User,
    deaf: User,
    pub silence: Silence,
    /// The disk says nothing of what it was given.
    pub is_disk_silent: bool,
    down: Way,
    up: Way,
    /// Nothing gets through, and nobody is told.
    pub cut: bool,
    /// What the disk holds for good.
    pub disk: Vec<Record>,
    /// What it was given and does not hold yet.
    writing: VecDeque<(Ticket, Record)>,
    /// The disk takes nothing.
    pub full: bool,
    runs: u64,
    pub loses: bool,
}

pub fn part(name: &str) -> Part {
    Part {
        name: name.into(),
        joined: Joined::All,
        lost_after_ms: 1_000,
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

pub fn core(run: u64, now_us: u64, seed: u64, records: Vec<Record>) -> Core {
    let settings = Settings {
        run,
        max_word: 65_536,
        max_event: 1 << 20,
        room: 4_096,
        readers: 2,
    };
    let mut dice = Dice(seed ^ run.wrapping_mul(0x1234_5678_9ABC_DEF1));
    let now = Now {
        us: now_us,
        unix_ns: 0,
    };
    let kinds = vec![Kind::parse(&crate::package::limb()).unwrap()];
    Core::new(settings, kinds, Box::new(move || dice.next()), now, records)
}

/// What the parts leave out.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Silence {
    None,
    /// All but that they are there.
    OnlyAlive,
    All,
}

fn hello(uses: Use) -> Hello {
    Hello {
        versions: vec![1],
        max_word: 65_536,
        lost_after_ms: 1_000,
        uses: vec![uses],
        ..Hello::default()
    }
}

impl User {
    fn hear(&mut self, word: W) {
        match word {
            W::Hello(hello) => self.origin = hello.origin,
            W::Register(register) => self.device = register.devices.last().cloned(),
            W::Report(report) => {
                let id = ActionId::from(report.key.unwrap());
                let told = self.told.entry((id, report.retry)).or_default();
                told.push(report.what.unwrap());
            }
            _ => {}
        }
    }
}

impl World {
    pub fn new(seed: u64) -> Self {
        let mut world = Self {
            core: core(1, 1, seed, Vec::new()),
            now_us: 1,
            dice: Dice(seed),
            thing: Thing::new(),
            user: User::default(),
            deaf: User::default(),
            silence: Silence::None,
            is_disk_silent: false,
            down: Way::default(),
            up: Way::default(),
            cut: false,
            disk: Vec::new(),
            writing: VecDeque::new(),
            full: false,
            runs: 1,
            loses: false,
        };
        world.open_links();
        world
    }

    fn open_links(&mut self) {
        self.core.opened(THING, part("arm"));
        self.core.opened(USER, part("mind"));
        self.user_begins();
        self.core.opened(DEAF, part("deaf"));
        let reads = Use {
            kind: LIMB.into(),
            ..Use::default()
        };
        self.deaf_says(W::Hello(hello(reads)));
    }

    fn deaf_says(&mut self, word: W) {
        self.core.heard(DEAF, Word { word: Some(word) }, self.now());
        self.carry_out();
    }

    pub fn deaf_goes(&mut self) {
        self.core.closed(DEAF);
        self.carry_out();
    }

    pub fn user_stops(&mut self, id: ActionId) {
        let one = StopOne {
            key: Some(id.into()),
            retry: 0,
        };
        let what = Some(stop::What::One(one));
        self.user_says(W::Stop(Stop { what, epoch: 0 }));
    }

    /// The part that does not listen wants something, and never asks for its end.
    pub fn deaf_acts(&mut self) {
        let Some(device) = self.deaf.device.clone() else {
            return;
        };
        self.deaf.last += 1;
        let id = ActionId {
            origin: self.deaf.origin,
            number: self.deaf.last,
        };
        self.deaf_says(W::Act(Act {
            device: device.number,
            r#type: FEEL,
            key: Some(id.into()),
            epoch: device.epoch,
            ..Act::default()
        }));
    }

    pub fn now(&self) -> Now {
        Now {
            us: self.now_us,
            unix_ns: 0,
        }
    }

    pub fn user_begins(&mut self) {
        self.user.last = 0;
        self.user.device = None;
        let holds = Use {
            kind: LIMB.into(),
            holds: true,
            ..Use::default()
        };
        self.user_says(W::Hello(hello(holds)));
    }

    pub fn user_says(&mut self, word: W) {
        self.core.heard(USER, Word { word: Some(word) }, self.now());
        self.carry_out();
    }

    /// The user wants this. Which action it is.
    pub fn act(&mut self, kind: u32, arguments: &[u8]) -> Option<ActionId> {
        self.user.last += 1;
        let id = ActionId {
            origin: self.user.origin,
            number: self.user.last,
        };
        self.act_again(id, kind, arguments).then_some(id)
    }

    /// The user wants something and stops it at once, and the stop gets there first. Which action it is.
    pub fn act_too_late(&mut self, kind: u32, arguments: &[u8]) -> Option<ActionId> {
        let id = ActionId {
            origin: self.user.origin,
            number: self.user.last + 1,
        };
        let one = StopOne {
            key: Some(id.into()),
            retry: 0,
        };
        let what = Some(stop::What::One(one));
        let twice = Stop { what, epoch: 0 };
        self.user_says(W::Stop(twice.clone()));
        let sent = self.act(kind, arguments);
        self.user_says(W::Stop(twice));
        sent
    }

    /// The thing says how its device is now.
    pub fn thing_says(&mut self, state: DeviceState, dead_within_ms: u32) {
        if self.thing.session != 0 && self.thing.is_registered {
            self.thing.dead_within_ms = dead_within_ms;
            self.thing.state = state;
            let device = Device {
                number: self.thing.number,
                limits: Some(self.thing.limits()),
                state: state.into(),
                ..Device::default()
            };
            let register = Register {
                unit: Some(Unit::default()),
                devices: vec![device],
                more: false,
            };
            self.thing.out.push((false, W::Register(register)));
        }
    }

    /// False: the user does not know of the device.
    pub fn act_again(&mut self, id: ActionId, kind: u32, arguments: &[u8]) -> bool {
        let Some(device) = self.user.device.clone() else {
            return false;
        };
        self.user_says(W::Act(Act {
            device: device.number,
            r#type: kind,
            key: Some(id.into()),
            arguments: arguments.to_vec(),
            epoch: device.epoch,
            ..Act::default()
        }));
        true
    }

    fn carry_out(&mut self) {
        for out in self.core.take() {
            match out {
                Out::Write { ticket, record } => self.writing.push_back((ticket, record)),
                Out::Send {
                    link,
                    session,
                    lane,
                    words,
                } => {
                    for word in words {
                        // Everything goes as the bytes that it is.
                        let bytes = word.encode_to_vec();
                        let most = if link == THING { 256 } else { 65_536 };
                        assert!(bytes.len() <= most, "{} bytes: {word:?}", bytes.len());
                        let word = Word::decode(bytes.as_slice()).unwrap().word.unwrap();
                        let is_act = matches!(word, W::Act(_));
                        assert!(!is_act || !self.is_halted(), "an action while halted");
                        match link {
                            THING => self.reach_thing(session, lane, word),
                            USER => self.user.hear(word),
                            _ => self.deaf.hear(word),
                        }
                    }
                }
                Out::Stopped { .. }
                | Out::Memory { .. }
                | Out::Doing { .. }
                | Out::Event(_)
                | Out::MayRegister { .. }
                | Out::Lost { .. } => {}
            }
        }
    }

    fn reach_thing(&mut self, session: u32, lane: Lane, word: W) {
        if lane > Lane::Sure && (self.cut || self.loses && self.dice.one_in(4)) {
            return;
        }
        let at = self.now_us + self.dice.next() % 20_000;
        self.down.push(lane == Lane::Urgent, at, session, word);
    }

    pub fn tick(&mut self, by_us: u64) {
        self.now_us += by_us;
        // The disk is done with some of what it was given.
        while !self.is_disk_silent && !self.writing.is_empty() && !self.dice.one_in(3) {
            let Some((ticket, record)) = self.writing.pop_front() else {
                break;
            };
            if self.full {
                self.core.not_written(ticket, record);
            } else {
                self.disk.push(record);
                self.core.written(ticket);
            }
            self.carry_out();
        }
        // What must not be lost waits while the link is cut.
        while !self.cut
            && let Some((session, word)) = self.down.due(self.now_us)
        {
            self.thing.hear(session, word, self.now_us);
        }
        self.thing.tick(self.now_us);
        for (loose, word) in std::mem::take(&mut self.thing.out) {
            let passes = match self.silence {
                Silence::None => true,
                Silence::OnlyAlive => matches!(word, W::Alive(_)),
                Silence::All => false,
            };
            if !passes {
                continue;
            }
            if loose && (self.cut || self.loses && self.dice.one_in(4)) {
                continue;
            }
            let at = self.now_us + self.dice.next() % 20_000;
            self.up
                .push(matches!(word, W::Stopped(_)), at, self.thing.session, word);
        }
        while !self.cut
            && let Some((session, word)) = self.up.due(self.now_us)
        {
            if session != self.core.session(THING) && !matches!(word, W::Hello(_)) {
                continue;
            }
            self.core
                .heard(THING, Word { word: Some(word) }, self.now());
            self.carry_out();
        }
        if self.silence != Silence::All {
            self.user_says(W::Alive(Alive::default()));
            self.deaf_says(W::Alive(Alive::default()));
        }
        self.core.tick(self.now());
        self.carry_out();
    }

    /// Both sides see at once that the link is gone, and a new one is there.
    pub fn reconnect(&mut self) {
        self.down.clear();
        self.up.clear();
        self.thing.lose_session();
        self.core.closed(THING);
        self.core.opened(THING, part("arm"));
        self.carry_out();
    }

    pub fn kill_thing(&mut self, forgets: bool) {
        self.thing.kill(forgets);
        self.reconnect();
    }

    pub fn kill_user(&mut self) {
        self.core.closed(USER);
        self.core.opened(USER, part("mind"));
        self.carry_out();
        self.user_begins();
    }

    /// The core is killed. Of what was being written some is on the disk.
    pub fn kill_core(&mut self) {
        while !self.writing.is_empty() && !self.dice.one_in(2) {
            self.disk
                .extend(self.writing.pop_front().map(|(_, record)| record));
        }
        self.writing.clear();
        self.restart_core();
    }

    pub fn restart_core(&mut self) {
        self.runs += 1;
        let records = self.disk.clone();
        self.core = core(self.runs, self.now_us, self.dice.next(), records);
        assert_eq!(
            self.core.halted().is_some(),
            self.is_halted(),
            "{:?}",
            self.disk
        );
        self.down.clear();
        self.up.clear();
        self.thing.lose_session();
        self.open_links();
    }

    /// The disk is written anew with the fewest records.
    pub fn shorten_disk(&mut self) {
        if self.writing.is_empty() {
            self.disk = self.core.records();
        }
    }

    pub fn is_written(&self) -> bool {
        self.writing.is_empty()
    }

    /// By what is on the disk for good.
    fn is_halted(&self) -> bool {
        let number = |halts: bool| {
            let numbers = self.disk.iter().filter_map(move |record| match record {
                Record::Halted { number, .. } if halts => Some(*number),
                Record::Resumed(number) if !halts => Some(*number),
                _ => None,
            });
            numbers.max().unwrap_or(0)
        };
        number(true) > number(false)
    }

    /// Runs until this holds, and fails when it does not within so long.
    pub fn until(&mut self, what: &str, within_ms: u64, done: impl Fn(&Self) -> bool) {
        let end_us = self.now_us + within_ms * 1_000;
        while !done(self) {
            assert!(
                self.now_us < end_us,
                "{what}: not within {within_ms} ms. Open {:?}, the thing {:?} {}, the user {:?}, halted {:?}",
                self.core.open().collect::<Vec<_>>(),
                self.thing.table,
                self.thing.session,
                self.user.device.as_ref().map(|device| device.state()),
                self.core.halted()
            );
            self.tick(5_000);
        }
    }

    pub fn wait(&mut self, ms: u64) {
        let end_us = self.now_us + ms * 1_000;
        while self.now_us < end_us {
            self.tick(5_000);
        }
    }

    pub fn is_ready(&self) -> bool {
        self.user
            .device
            .as_ref()
            .is_some_and(|d| d.state() == DeviceState::Ready)
    }

    /// How the last sending of the action ended, as the user was told.
    pub fn end(&self, id: ActionId) -> Option<&report::What> {
        let sendings = self.user.told.range((id, 0)..=(id, u32::MAX));
        let last = sendings.last()?.1.last()?;
        (!matches!(last, report::What::Sent(_) | report::What::Running(_))).then_some(last)
    }
}
