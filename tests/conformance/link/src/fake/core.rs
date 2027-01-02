//! A core that keeps the contract: what `adam-core-decide` decides, carried out over the two ways, with a disk
//! that is only memory. It stands for a core until there is a program of one to check.

use std::collections::BTreeSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use adam_core_decide::{Core, Joined, Lane as Queue, LinkId, Now, Out, Part, Settings};
use adam_link::word::Word as W;
use adam_link::{Bye, ByeWhy, Key, Reach, Word};

use crate::way::{Lane, Way};

const ROOM: LinkId = 1;
const MIND: LinkId = 2;

/// The one rule that it breaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Broken {
    /// It does not answer a Hello.
    NoHello,
    /// It does not tell a user of devices.
    TellsNoDevices,
    /// It says no `Alive`.
    Silent,
    /// It does not pass a Settle on.
    NeverSettles,
    /// It passes each action on twice.
    ActsTwice,
    /// It says done of what nobody can tell.
    SaysDone,
    /// It sends a stop in line with the other words.
    SlowStop,
    /// It waits for a part to read before it goes on.
    WaitsForReader,
    /// It cuts off every part when one breaks the contract.
    CutsAll,
    /// It counts what a part said in the sessions before.
    CountsOn,
    /// It marks no end as one to follow.
    TrustsNoEnd,
    /// It believes what a device side says of its own end.
    BelievesTheDeviceSide,
    /// It takes the trust in one stream of a device for trust in the device.
    TrustsByAStream,
    /// It does not say which parts have not registered.
    NamesNoParts,
}

impl Broken {
    /// All of them with their names.
    pub const ALL: [(&'static str, Self); 14] = [
        ("no-hello", Self::NoHello),
        ("tells-no-devices", Self::TellsNoDevices),
        ("silent", Self::Silent),
        ("never-settles", Self::NeverSettles),
        ("acts-twice", Self::ActsTwice),
        ("says-done", Self::SaysDone),
        ("slow-stop", Self::SlowStop),
        ("waits-for-reader", Self::WaitsForReader),
        ("cuts-all", Self::CutsAll),
        ("counts-on", Self::CountsOn),
        ("trusts-no-end", Self::TrustsNoEnd),
        ("believes-the-device-side", Self::BelievesTheDeviceSide),
        ("trusts-by-a-stream", Self::TrustsByAStream),
        ("names-no-parts", Self::NamesNoParts),
    ];
}

fn part(name: &str, may_halt: bool) -> Part {
    Part {
        name: name.into(),
        joined: Joined::All,
        lost_after_ms: 2_000,
        away_after_ms: 2_000,
        shares_memory: false,
        remembers: name == "mind",
        may_halt,
        asks_to_register: false,
        reach: Reach::Unspecified,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

struct Fake {
    core: Core,
    ways: [(LinkId, Way); 2],
    broken: Option<Broken>,
    began: Instant,
    /// Bytes of packages that the room has said, in all its sessions.
    said_of_packages: usize,
    /// The keys of the ends that the room itself called trusted.
    called_trusted: Vec<Option<Key>>,
}

/// Runs until a way is closed.
pub fn run(mut room: Way, mut mind: Way, broken: Option<Broken>) -> std::io::Result<()> {
    if broken != Some(Broken::WaitsForReader) {
        room.never_wait()?;
        mind.never_wait()?;
    }
    let unix_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_nanos();
    let mut last = u64::try_from(unix_ns).map_err(std::io::Error::other)?;
    let random = Box::new(move || {
        last = last.wrapping_add(0x9e37_79b9_7f4a_7c15);
        last
    });
    let settings = Settings {
        run: 1,
        max_word: 65_536,
        max_event: 4_096,
        room: 4_096,
        readers: 2,
    };
    let now = Now { us: 1, unix_ns: 0 };
    let mut core = Core::new(settings, Vec::new(), random, now, []);
    let mut room_part = part("room", false);
    let sconce = match broken {
        Some(Broken::TrustsByAStream) => "room.sconce",
        _ => "room.sconce.asked",
    };
    room_part.trusted = vec!["room.lamp".into(), sconce.into()];
    core.keep_parts(&BTreeSet::from(["room", "mind"]));
    core.opened(ROOM, room_part);
    core.opened(MIND, part("mind", true));
    let mut fake = Fake {
        core,
        ways: [(ROOM, room), (MIND, mind)],
        broken,
        began: Instant::now(),
        said_of_packages: 0,
        called_trusted: Vec::new(),
    };
    let mut ticked = Instant::now();
    loop {
        // What waits on an urgent stream goes first.
        let mut waiting = Vec::new();
        for (link, way) in &mut fake.ways {
            loop {
                match way.receive(Duration::from_millis(1)) {
                    Ok(Some(heard)) => waiting.push((*link, heard)),
                    Ok(None) => break,
                    Err(_) => return Ok(()),
                }
                if waiting.len() >= 64 {
                    break;
                }
            }
        }
        waiting.sort_by_key(|(_, heard)| heard.lane != Lane::Urgent);
        for (link, heard) in waiting {
            fake.hear(link, Word { word: heard.word })?;
        }
        if ticked.elapsed() >= Duration::from_millis(10) {
            ticked = Instant::now();
            let now = fake.now();
            fake.core.tick(now);
            fake.carry_out()?;
        }
    }
}

impl Fake {
    fn is(&self, broken: Broken) -> bool {
        self.broken == Some(broken)
    }

    fn now(&self) -> Now {
        let us = u64::try_from(self.began.elapsed().as_micros()).unwrap_or(u64::MAX);
        Now {
            us: us.max(1),
            unix_ns: 0,
        }
    }

    fn hear(&mut self, link: LinkId, word: Word) -> std::io::Result<()> {
        if let Some(W::Package(package)) = &word.word
            && link == ROOM
            && self.is(Broken::CountsOn)
        {
            self.said_of_packages += package.data.len();
            if self.said_of_packages > 64 << 10 {
                self.bye(link)?;
            }
        }
        if let Some(W::Report(report)) = &word.word
            && let Some(adam_link::report::What::Ended(end)) = &report.what
            && end.trusted
        {
            self.called_trusted.push(report.key);
        }
        let now = self.now();
        self.core.heard(link, word, now);
        self.carry_out()
    }

    fn bye(&mut self, link: LinkId) -> std::io::Result<()> {
        let bye = Bye {
            why: ByeWhy::Broken.into(),
            ..Bye::default()
        };
        self.send(link, Lane::Sure, W::Bye(bye))
    }

    fn send(&mut self, link: LinkId, lane: Lane, word: W) -> std::io::Result<()> {
        match self.ways.iter_mut().find(|(to, _)| *to == link) {
            Some((_, way)) => way.send(lane, word),
            None => Ok(()),
        }
    }

    fn carry_out(&mut self) -> std::io::Result<()> {
        loop {
            let out = self.core.take();
            if out.is_empty() {
                return Ok(());
            }
            for one in out {
                match one {
                    Out::Send {
                        link, lane, words, ..
                    } => {
                        let lane = match lane {
                            Queue::Urgent if !self.is(Broken::SlowStop) => Lane::Urgent,
                            _ => Lane::Sure,
                        };
                        for word in words.into_iter().filter_map(|word| word.word) {
                            self.pass(link, lane, word)?;
                        }
                    }
                    Out::Write { ticket, .. } => self.core.written(ticket),
                    _ => {}
                }
            }
        }
    }

    /// One word of the core, as this core says it.
    fn pass(&mut self, link: LinkId, lane: Lane, mut word: W) -> std::io::Result<()> {
        let dropped = match &word {
            W::Hello(_) => self.is(Broken::NoHello),
            W::Register(_) => link == MIND && self.is(Broken::TellsNoDevices),
            W::Alive(_) => self.is(Broken::Silent),
            W::Settle(_) => self.is(Broken::NeverSettles),
            _ => false,
        };
        if dropped {
            return Ok(());
        }
        if self.is(Broken::SaysDone)
            && let W::Report(report) = &mut word
            && let Some(adam_link::report::What::Ended(end)) = &mut report.what
        {
            end.outcome = adam_link::Outcome::Done.into();
        }
        if let W::Report(report) = &mut word
            && let Some(adam_link::report::What::Ended(end)) = &mut report.what
        {
            if self.is(Broken::TrustsNoEnd) {
                end.trusted = false;
            }
            if self.is(Broken::BelievesTheDeviceSide) {
                end.trusted |= self.called_trusted.contains(&report.key);
            }
        }
        if self.is(Broken::NamesNoParts)
            && let W::Ready(ready) = &mut word
        {
            ready.unregistered.clear();
        }
        let twice = matches!(word, W::Act(_)) && self.is(Broken::ActsTwice);
        let cut = matches!(word, W::Bye(_)) && link == ROOM && self.is(Broken::CutsAll);
        if twice {
            self.send(link, lane, word.clone())?;
        }
        self.send(link, lane, word)?;
        if cut {
            self.bye(MIND)?;
        }
        Ok(())
    }
}
