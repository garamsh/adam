//! Sessions: who is there, what it can take, and when it is lost.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use adam_link::word::Word as W;
use adam_link::{
    Addition, Alive, Bye, ByeWhy, Event, Hello, Input, Message as _, Package, Recall, Register,
    Use, input, stop,
};

use crate::actions::Unstarted;
use crate::memory::{self, Told};
use crate::{Core, Kind, Lane, LinkId, Lost, Now, Out, Part, word};

/// The version of the contract that the core speaks.
const VERSION: u32 = 1;
/// The additions that the core understands on every way and of every part.
const CAN: [Addition; 3] = [Addition::Flow, Addition::Kinds, Addition::Erase];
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
    /// It deletes what it keeps of actions when it is told to.
    pub can_erase: bool,
    /// It has events in shared memory, or reads some.
    pub has_pools: bool,
    /// How many bytes of pieces it holds that are not applied.
    pub room: usize,
    /// The core keeps its state.
    pub memory: Option<Told>,
    pub uses: Vec<Use>,
    /// `Key.origin` of its actions. 0: it uses nothing.
    pub origin: u64,
    /// The highest number of its actions.
    pub highest: u64,
    /// Numbers of actions that never started and may be sent again, with what is known of each.
    pub unstarted: BTreeMap<u64, Unstarted>,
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
    /// It was refused for a kind that the core does not know.
    pub lacks_kind: bool,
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
        if link_to.part.remembers {
            self.remember(&link_to.part.name);
        }
        self.links.insert(link, link_to);
    }

    /// The part that this way leads to.
    #[must_use]
    pub fn part(&self, link: LinkId) -> Option<&str> {
        self.links.get(&link).map(|to| to.part.name.as_str())
    }

    /// The way is gone.
    pub fn closed(&mut self, link: LinkId) {
        self.part_gone(link);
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
                let text = match &said {
                    Some(W::Stop(adam_link::Stop {
                        what: Some(stop::What::Halt(all)),
                        ..
                    })) => all.text.clone(),
                    _ => String::new(),
                };
                self.halt_of_part(link, &text);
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
            Some(W::Erased(erased)) => {
                self.erased(link, &erased);
                Ok(())
            }
            Some(W::Keep(keep)) => self.keep(link, keep),
            Some(W::Doing(doing)) => self.doing(link, doing),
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

    pub(crate) fn hello(&mut self, link: LinkId, hello: Hello) {
        self.lost(link, Lost::Left);
        let Some(to) = self.links.get(&link) else {
            return;
        };
        let mut can = Vec::from(CAN);
        if to.part.shares_memory {
            can.push(Addition::Pool);
        }
        if to.part.remembers {
            can.push(Addition::Memory);
        }
        let says =
            |addition: Addition| can.contains(&addition) && hello.can.contains(&(addition as i32));
        let (has_flow, has_pools) = (says(Addition::Flow), says(Addition::Pool));
        let can_erase = says(Addition::Erase);
        let remembers = says(Addition::Memory);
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
        } else if to.part.remembers && !remembers {
            Some((
                ByeWhy::DoesNotFit,
                "the spec says that the part remembers, and it does not know the addition"
                    .to_string(),
            ))
        } else if !to.part.remembers && hello.can.contains(&(Addition::Memory as i32)) {
            Some((
                ByeWhy::DoesNotFit,
                "the part remembers, and the spec does not say so: write `remembers` on it"
                    .to_string(),
            ))
        } else if remembers && hello.max_word < memory::SMALLEST_WORD {
            Some((
                ByeWhy::DoesNotFit,
                format!(
                    "a part that remembers takes words of {} bytes",
                    memory::SMALLEST_WORD
                ),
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
        let (origin, highest) = match (remembers, hello.uses.is_empty()) {
            (true, _) => match self.origin_of(link, &hello) {
                Some(known) => known,
                None => return,
            },
            (false, true) => (0, 0),
            (false, false) => (self.random(), 0),
        };
        let unstarted = self
            .memory_of(origin)
            .map(|known| core::mem::take(&mut known.unstarted));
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
            has_flow,
            has_pools,
            can_erase,
            memory: remembers.then(Told::default),
            room: hello.room as usize,
            uses: hello.uses,
            origin,
            highest,
            unstarted: unstarted.unwrap_or_default(),
            early_stops: BTreeSet::new(),
            stopped_to: 0,
            epoch: 0,
            batch: None,
            event: None,
            package: None,
            lacks_kind: false,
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
        if remembers {
            self.adopt(link, origin);
            self.recall(link);
        }
        self.tell_all_units(link);
        if remembers {
            self.give_inputs(link);
        }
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
        let to = self.links.get_mut(&link);
        let Some(session) = to.and_then(|to| to.up.take()) else {
            return;
        };
        if session.memory.is_some()
            && let Some(known) = self.memory_of(session.origin)
        {
            known.unstarted = session.unstarted;
            known.used = session.highest;
        }
        self.out.push(Out::Lost { link, why });
        self.part_gone(link);
        self.asks_no_more(link);
        self.close_pools_of(Some(link), None);
        self.units_away(link);
        self.reader_gone(link);
        self.user_gone(link);
    }

    /// Counts `us` in which the core did not run as no link's silence: what a link said meanwhile may not have
    /// been read yet, and it had nobody to say it to.
    pub fn did_not_run(&mut self, us: u64, now: Now) {
        for link in self.links.values_mut() {
            if let Some(session) = &mut link.up {
                session.heard_us = session.heard_us.saturating_add(us).min(now.us);
            }
        }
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
        W::Event(mut event) => {
            let data = core::mem::take(&mut event.data);
            let of = |data, more| {
                W::Event(Event {
                    data,
                    more,
                    ..event.clone()
                })
            };
            cut(&data, max_word, of)
        }
        W::Recall(mut recall) => {
            let data = core::mem::take(&mut recall.data);
            let of = |data, more| {
                W::Recall(Recall {
                    data,
                    more,
                    ..recall.clone()
                })
            };
            cut(&data, max_word, of)
        }
        W::Input(mut input) => {
            let Some(input::What::Said(data)) = input.what.take() else {
                return None;
            };
            let of = |data, more| {
                let what = Some(input::What::Said(data));
                W::Input(Input {
                    what,
                    more,
                    ..input.clone()
                })
            };
            cut(&data, max_word, of)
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

/// Words of which each carries a part of `data`, as `of` makes them from it and whether more follows.
fn cut(
    data: &[u8],
    max_word: usize,
    of: impl Fn(Vec<u8>, bool) -> W,
) -> Option<Vec<adam_link::Word>> {
    // The tag and the length of `data`, and the length of what is around it.
    let room = max_word.checked_sub(word(of(Vec::new(), true)).encoded_len() + 8)?;
    let count = data.len().div_ceil(room.max(1));
    let cut = data.chunks(room.max(1)).enumerate();
    Some(
        cut.map(|(at, some)| word(of(some.to_vec(), at + 1 < count)))
            .collect(),
    )
}

/// The text, cut between two characters where it is longer.
pub fn shorten(text: &str, most: usize) -> String {
    text[..text.floor_char_boundary(most)].to_string()
}
