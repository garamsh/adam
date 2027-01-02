//! Sessions: who is there, what it can take, and when it is lost.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{
    Addition, Alive, Bye, ByeWhy, Event, Hello, Message as _, Package, Register, Use, stop,
};

use crate::{Core, Kind, Lane, LinkId, Lost, Now, Out, Part, word};

/// The version of the contract that the core speaks.
const VERSION: u32 = 1;
/// The additions that the core understands.
const CAN: [Addition; 2] = [Addition::Flow, Addition::Kinds];
/// Also on a way that hands over open files.
const CAN_WITH_FILES: [Addition; 3] = [Addition::Flow, Addition::Kinds, Addition::Pool];
/// A part has to take words of this many bytes at least, and may say that it takes ones of as many at most.
const SMALLEST_WORD: u32 = 256;
const LARGEST_WORD: u32 = 1 << 20;
/// Most entries of `Hello.uses` of a part.
const MOST_USES: usize = 32;
/// When a part that could not be taken may come back.
const AGAIN_AFTER_MS: u32 = 5_000;

/// The sender broke the contract. The sentence says how.
pub struct Breach(pub String);

impl From<&str> for Breach {
    fn from(how: &str) -> Self {
        Self(how.to_string())
    }
}

/// A way to a part.
pub struct Link {
    pub part: Part,
    /// Of the last session, 0 before the first.
    session: u32,
    pub up: Option<Session>,
}

/// What holds as long as both sides hear each other.
pub struct Session {
    heard_us: u64,
    said_us: u64,
    /// The part is lost to the core's side when it hears nothing for this long.
    lost_after_us: u64,
    pub max_word: usize,
    /// It sends pieces and takes them.
    pub has_flow: bool,
    /// It has events in shared memory, or reads some.
    pub has_pools: bool,
    /// How many bytes of pieces it holds that are not applied.
    pub room: usize,
    pub uses: Vec<Use>,
    /// `Key.origin` of its actions. 0: it uses nothing.
    pub origin: u64,
    /// The highest number of its actions.
    pub highest: u64,
    /// Numbers of actions that never started and may be sent again, with how often each was sent.
    pub unstarted: BTreeMap<u64, u32>,
    /// Numbers of actions that were stopped once. The second stop comes behind the action.
    pub early_stops: BTreeSet<u64>,
    /// No action up to this number is started that had not come before.
    pub stopped_to: u64,
    /// What was sent under a lower epoch is not started.
    pub epoch: u32,
    /// What has come of words that go on in the next.
    pub batch: Option<Register>,
    pub event: Option<Event>,
    pub package: Option<Package>,
    /// Kinds that the part brought. They give no right.
    pub kinds: Vec<Arc<Kind>>,
    /// The epoch of each stop that is not answered, until when it has to be, and whether it was a halt.
    pub stops: BTreeMap<u32, (u64, bool)>,
}

impl Session {
    /// The word is not larger than the other side takes.
    pub fn takes(&self, said: &W) -> bool {
        word(said.clone()).encoded_len() <= self.max_word
    }

    /// How many bytes of a word are left beside so many.
    pub fn room_for(&self, others: usize) -> usize {
        self.max_word.saturating_sub(others)
    }
}

impl Core {
    /// There is a way to a part, which the spec names.
    pub fn opened(&mut self, link: LinkId, part: Part) {
        let before = self
            .links
            .iter()
            .filter(|(_, other)| other.part.name == part.name);
        for before in before.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.bye(
                before,
                ByeWhy::Replaced,
                "another one has taken its place",
                0,
            );
            self.closed(before);
        }
        let link_to = Link {
            part,
            session: 0,
            up: None,
        };
        self.links.insert(link, link_to);
    }

    /// The way is gone.
    pub fn closed(&mut self, link: LinkId) {
        self.lost(link, Lost::Closed);
        self.links.remove(&link);
    }

    /// The session of this way, which a word has to be of to be given to [`Core::heard`]. A Hello is of none.
    /// 0: none.
    pub fn session(&self, link: LinkId) -> u32 {
        let of = |link: &Link| link.up.as_ref().map_or(0, |_| link.session);
        self.links.get(&link).map_or(0, of)
    }

    /// A word came from a part.
    pub fn heard(&mut self, link: LinkId, said: adam_link::Word, now: Now) {
        self.now = now;
        // A word that is not known is passed over, and counts as a sign of life.
        let said = said.word;
        if let Some(W::Hello(hello)) = said {
            return self.hello(link, hello);
        }
        let Some(session) = self.up(link) else {
            // A halt needs no session, and one of a form that is not known is one too.
            let may_halt = self.links.get(&link).is_some_and(|to| to.part.may_halt);
            if let Some(W::Stop(stop)) = &said
                && may_halt
                && !matches!(stop.what, Some(stop::What::One(_) | stop::What::Release(_)))
            {
                self.halt();
            }
            // A part that has lost its session asks for one with a Hello. To answer a Bye would go on for ever.
            if !matches!(said, Some(W::Bye(_))) && self.links.contains_key(&link) {
                self.bye(link, ByeWhy::NoSession, "", 0);
            }
            return;
        };
        session.heard_us = now.us;
        let done = match said {
            Some(W::Register(register)) => self.register(link, register),
            Some(W::Event(event)) => self.event(link, event),
            Some(W::Report(report)) => self.report(link, report),
            Some(W::Stopped(stopped)) => self.stopped(link, stopped),
            Some(W::Package(package)) => self.package(link, package),
            Some(W::Act(act)) => self.act(link, act),
            Some(W::Ask(ask)) => self.ask(link, ask),
            Some(W::Stop(stop)) => self.stop(link, stop),
            Some(W::Piece(piece)) => self.piece(link, piece),
            Some(W::Reached(reached)) => self.reached(link, reached),
            Some(W::Pool(pool)) => self.pool(link, pool),
            Some(W::SlotFree(free)) => self.slot_free(link, free),
            Some(W::Registered(registered)) if !registered.taken => {
                self.does_not_fit(link, &registered.text);
                Ok(())
            }
            Some(W::Bye(_)) => {
                self.lost(link, Lost::Left);
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(Breach(how)) = done {
            self.broken(link, &how);
        }
    }

    pub(crate) fn up(&mut self, link: LinkId) -> Option<&mut Session> {
        self.links.get_mut(&link)?.up.as_mut()
    }

    fn hello(&mut self, link: LinkId, hello: Hello) {
        self.lost(link, Lost::Left);
        let can: &[Addition] = match self.links.get(&link) {
            Some(to) if to.part.shares_memory => &CAN_WITH_FILES,
            Some(_) => &CAN,
            None => return,
        };
        let problem = if !hello.versions.contains(&VERSION) {
            Some((ByeWhy::Version, "the core speaks version 1".to_string()))
        } else if let Some(lacks) = hello
            .needs
            .iter()
            .find(|n| !can.iter().any(|c| **n == *c as i32))
        {
            Some((
                ByeWhy::Needs,
                format!("the core lacks the addition {lacks}"),
            ))
        } else if !(SMALLEST_WORD..=LARGEST_WORD).contains(&hello.max_word)
            || !(50..=60_000).contains(&hello.lost_after_ms)
            || hello.uses.len() > MOST_USES
        {
            Some((
                ByeWhy::Broken,
                "a limit in Hello is out of range".to_string(),
            ))
        } else {
            None
        };
        if let Some((why, text)) = problem {
            self.bye(link, why, &text, AGAIN_AFTER_MS);
            let why = match why {
                ByeWhy::Broken => Lost::Broken(text),
                _ => Lost::DoesNotFit(text),
            };
            self.out.push(Out::Lost { link, why });
            return;
        }
        let origin = match hello.uses.is_empty() {
            true => 0,
            false => self.random(),
        };
        let now = self.now;
        let Some(to) = self.links.get_mut(&link) else {
            return;
        };
        to.session = to.session % 255 + 1;
        let (session, lost_after_ms) = (to.session, to.part.lost_after_ms);
        to.up = Some(Session {
            heard_us: now.us,
            said_us: now.us,
            lost_after_us: u64::from(hello.lost_after_ms) * 1000,
            max_word: hello.max_word as usize,
            has_flow: hello.can.contains(&(Addition::Flow as i32)),
            has_pools: to.part.shares_memory && hello.can.contains(&(Addition::Pool as i32)),
            room: hello.room as usize,
            uses: hello.uses,
            origin,
            highest: 0,
            unstarted: BTreeMap::new(),
            early_stops: BTreeSet::new(),
            stopped_to: 0,
            epoch: 0,
            batch: None,
            event: None,
            package: None,
            kinds: Vec::new(),
            stops: BTreeMap::new(),
        });
        let hello = Hello {
            versions: vec![VERSION],
            session,
            max_word: self.settings.max_word,
            lost_after_ms,
            room: self.settings.room,
            can: can.iter().map(|can| *can as i32).collect(),
            now_us: now.us,
            unix_ns: now.unix_ns,
            run: self.settings.run,
            origin,
            ..Hello::default()
        };
        self.send(link, Lane::Sure, W::Hello(hello));
        if let Some(text) = self.misfit(link) {
            return self.does_not_fit(link, &text);
        }
        self.assign_holders();
        self.mark_misled();
        self.tell_all_units(link);
    }

    /// Sends one word, or several where it does not fit in one.
    pub(crate) fn send(&mut self, link: LinkId, lane: Lane, said: W) {
        let (now_us, number) = (self.now.us, self.session(link));
        let Some(session) = self.up(link) else { return };
        session.said_us = now_us;
        match split(said, session.max_word) {
            Some(words) => self.out.push(Out::Send {
                link,
                session: number,
                lane,
                words,
            }),
            None => self.does_not_fit(
                link,
                "the core has to say what is larger than its largest word",
            ),
        }
    }

    pub(crate) fn bye(&mut self, link: LinkId, why: ByeWhy, text: &str, again_after_ms: u32) {
        let bye = Bye {
            why: why.into(),
            text: shorten(text, 120),
            again_after_ms,
        };
        self.out.push(Out::Send {
            link,
            session: self.session(link),
            lane: Lane::Sure,
            words: vec![word(W::Bye(bye))],
        });
    }

    fn broken(&mut self, link: LinkId, how: &str) {
        self.bye(link, ByeWhy::Broken, how, AGAIN_AFTER_MS);
        self.lost(link, Lost::Broken(how.to_string()));
    }

    pub(crate) fn does_not_fit(&mut self, link: LinkId, text: &str) {
        self.bye(link, ByeWhy::DoesNotFit, text, AGAIN_AFTER_MS);
        self.lost(link, Lost::DoesNotFit(text.to_string()));
    }

    /// The session is over: what the part gave is away, and what it held is let go.
    pub(crate) fn lost(&mut self, link: LinkId, why: Lost) {
        if self
            .links
            .get_mut(&link)
            .and_then(|to| to.up.take())
            .is_none()
        {
            return;
        }
        self.out.push(Out::Lost { link, why });
        self.close_pools_of(Some(link), None);
        self.units_away(link);
        self.reader_gone(link);
        self.user_gone(link);
    }

    pub(crate) fn tick_links(&mut self) {
        let now = self.now;
        let mut lost = Vec::new();
        let mut quiet = Vec::new();
        for (id, link) in &self.links {
            let Some(session) = &link.up else { continue };
            let lost_after_us = u64::from(link.part.lost_after_ms) * 1000;
            if now.us.saturating_sub(session.heard_us) > lost_after_us {
                lost.push((*id, Lost::Silent));
            } else if session
                .stops
                .values()
                .any(|(until_us, _)| now.us > *until_us)
            {
                lost.push((*id, Lost::NoAnswer));
            } else if now.us.saturating_sub(session.said_us) >= session.lost_after_us / 4 {
                quiet.push(*id);
            }
        }
        for (link, why) in lost {
            self.bye(link, ByeWhy::NoSession, "", 0);
            self.lost(link, why);
        }
        for link in quiet {
            self.send(link, Lane::Newest, W::Alive(Alive { now_us: now.us }));
        }
    }

    /// A part brings a kind that the core does not know.
    fn package(&mut self, link: LinkId, next: Package) -> Result<(), Breach> {
        // Of one package, and packages of a session.
        const MOST_BYTES: usize = 64 << 10;
        const MOST_KINDS: usize = 16;
        let Some(session) = self.up(link) else {
            return Ok(());
        };
        let mut package = session.package.take().unwrap_or_default();
        package.kind = package.kind.or(next.kind);
        package.data.extend_from_slice(&next.data);
        if package.data.len() > MOST_BYTES || session.kinds.len() == MOST_KINDS {
            return Err("more packages of kinds than the core takes".into());
        }
        if next.more {
            session.package = Some(package);
            return Ok(());
        }
        let kind = Kind::parse(&package.data).map_err(|error| Breach(error.to_string()))?;
        if package.kind != Some(kind.version()) {
            return Err("a package is not of the kind that it was sent for".into());
        }
        session.kinds.push(Arc::new(kind));
        Ok(())
    }
}

/// The words in which something goes to a side that takes words of this size. None: it cannot be cut so small.
fn split(said: W, max_word: usize) -> Option<Vec<adam_link::Word>> {
    let whole = word(said);
    if whole.encoded_len() <= max_word {
        return Some(vec![whole]);
    }
    match whole.word? {
        W::Event(event) => {
            let head = Event {
                data: Vec::new(),
                more: true,
                ..event.clone()
            };
            // The tag and the length of `data`, and the length of the event.
            let room = max_word.checked_sub(word(W::Event(head.clone())).encoded_len() + 8)?;
            let count = event.data.len().div_ceil(room.max(1));
            let cut = event
                .data
                .chunks(room.max(1))
                .enumerate()
                .map(|(at, data)| {
                    word(W::Event(Event {
                        data: data.to_vec(),
                        more: at + 1 < count,
                        ..head.clone()
                    }))
                });
            Some(cut.collect())
        }
        W::Register(register) => {
            let mut words: Vec<Register> = vec![Register {
                unit: register.unit,
                ..Register::default()
            }];
            for device in register.devices {
                let last = words.last_mut()?;
                last.devices.push(device);
                last.more = true;
                if word(W::Register(last.clone())).encoded_len() > max_word {
                    let devices = last.devices.split_off(last.devices.len() - 1);
                    words.push(Register {
                        devices,
                        more: true,
                        ..Register::default()
                    });
                }
            }
            words.last_mut()?.more = false;
            let words: Vec<_> = words
                .into_iter()
                .map(|one| word(W::Register(one)))
                .collect();
            words
                .iter()
                .all(|one| one.encoded_len() <= max_word)
                .then_some(words)
        }
        _ => None,
    }
}

/// The text, cut between two characters where it is longer.
pub fn shorten(text: &str, most: usize) -> String {
    text[..text.floor_char_boundary(most)].to_string()
}
