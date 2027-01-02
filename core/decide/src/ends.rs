//! The ends of actions of a part that remembers. Each is kept until the state of the part holds it, so neither the
//! death of the part nor that of the core loses one.

use alloc::string::String;

use adam_link::{Outcome, Report, report};

use crate::actions::{Open, Unstarted, shrink};
use crate::memory::{InputWhat, SMALLEST_WORD};
use crate::{ActionId, Core, LinkId, Record, Then};

/// Most ends of a part that are kept. What can be done again counts only as long as there is room.
const MOST_ENDS: usize = 256;
/// Most bytes of the details in them. Beyond it an end is kept without its detail.
const MOST_DETAILS: usize = 4 << 20;
/// Most inputs of a part that wait when what became of an action late becomes one more.
const MOST_BEFORE_LATE: usize = 768;

/// How an action of a part that remembers ended.
#[derive(Clone, PartialEq, Debug)]
pub struct End {
    /// Names the action.
    pub id: ActionId,
    /// How often it was sent before.
    pub retry: u32,
    /// As in [`Opened`](crate::Opened).
    pub digest: [u8; 32],
    /// Name of its unit.
    pub unit: String,
    /// The thing keeps something of it for the part, and may forget it only when the part has settled it.
    pub keeps: bool,
    /// [`report::What::Ended`] or [`report::What::NotStarted`].
    pub what: report::What,
}

/// An end that the state of its part does not hold yet.
pub struct Kept {
    pub end: End,
    /// It is on the disk, or the action can be done again.
    is_safe: bool,
    /// It never goes to the disk.
    can_go: bool,
}

/// Something is known of it now that was not when its sender was told that nobody can tell.
pub fn is_news(what: &report::What) -> bool {
    match what {
        report::What::Ended(ended) => ended.outcome() != Outcome::Unspecified,
        _ => true,
    }
}

impl Core {
    /// Keeps the end of an action that is not open any more.
    pub(crate) fn keep_end(&mut self, id: ActionId, open: &Open, mut what: report::What) {
        let Some(known) = self.memory_of(id.origin) else {
            return;
        };
        let details = known.ends.values().map(|kept| match &kept.end.what {
            report::What::Ended(ended) => ended.detail.len(),
            _ => 0,
        });
        let room = MOST_DETAILS.saturating_sub(details.sum());
        if let report::What::Ended(ended) = &what
            && ended.detail.len() > room
        {
            shrink(&mut what, 256);
        }
        let end = End {
            id,
            retry: open.retry,
            digest: open.digest,
            unit: open.unit.clone(),
            keeps: open.keeps,
            what,
        };
        let can_go = !open.intent;
        let kept = Kept {
            end: end.clone(),
            is_safe: can_go,
            can_go,
        };
        known.ends.insert(id.number, kept);
        if can_go {
            self.settle_at(&end.unit, id);
        } else {
            self.write(Record::Ended(end), Then::Ended(id));
        }
    }

    /// An action of this memory has gone to the unit before.
    pub(crate) fn has_been_at(&self, origin: u64, unit: &str) -> bool {
        let mut all = self.memories.values();
        all.any(|known| known.is_of(origin) && known.units.contains(unit))
    }

    /// Whether one more action of this memory finds room for its end.
    pub(crate) fn has_room_for_an_end(&mut self, origin: u64) -> bool {
        let Some(known) = self.memories.values_mut().find(|known| known.is_of(origin)) else {
            return true;
        };
        let open = self.open.keys().filter(|id| id.origin == origin).count();
        while known.ends.len() + open >= MOST_ENDS {
            let mut ends = known.ends.iter();
            let Some(number) = ends
                .find(|(_, kept)| kept.can_go)
                .map(|(number, _)| *number)
            else {
                return false;
            };
            known.ends.remove(&number);
        }
        true
    }

    pub(crate) fn kept(&self, id: ActionId) -> Option<&Kept> {
        let known = self
            .memories
            .values()
            .find(|known| known.is_of(id.origin))?;
        known.ends.get(&id.number)
    }

    /// The end is on the disk, so the thing may forget it, unless the part still comes for something of it.
    pub(crate) fn end_written(&mut self, id: ActionId) {
        let known = self.memory_of(id.origin);
        let Some(kept) = known.and_then(|known| known.ends.get_mut(&id.number)) else {
            return;
        };
        kept.is_safe = true;
        if !kept.end.keeps {
            let unit = kept.end.unit.clone();
            self.settle_at(&unit, id);
        }
    }

    /// The thing says how an action ended that is not open. True: it has to keep that for now.
    pub(crate) fn is_kept_for_its_part(&self, id: ActionId) -> bool {
        self.kept(id)
            .is_some_and(|kept| kept.end.keeps || !kept.is_safe)
    }

    /// The state of the part holds the ends of these actions, and that is on the disk.
    pub(crate) fn settled_by_part(&mut self, ids: &[ActionId]) {
        for id in ids {
            let known = self.memory_of(id.origin);
            if let Some(kept) = known.and_then(|known| known.ends.remove(&id.number)) {
                self.settle_at(&kept.end.unit, *id);
            } else if let Some(open) = self.open.get_mut(id) {
                open.is_settled = true;
            }
        }
    }

    /// As [`Core::settled_by_part`], from the disk.
    pub(crate) fn restore_settled(&mut self, ids: &[ActionId]) {
        for id in ids {
            if let Some(known) = self.memory_of(id.origin) {
                known.ends.remove(&id.number);
                known.unstarted.remove(&id.number);
            }
            if let Some(open) = self.open.get_mut(id) {
                open.is_settled = true;
                if !open.is_unknown() {
                    // The disk did not take its end, which the state of the part holds.
                    self.open.remove(id);
                }
            }
        }
    }

    pub(crate) fn restore_end(&mut self, mut end: End) {
        self.open.remove(&end.id);
        if let report::What::Ended(ended) = &mut end.what {
            // It was of the clock of another run.
            ended.at_us = 0;
        }
        let Some(known) = self.memory_of(end.id.origin) else {
            return;
        };
        let number = end.id.number;
        if let report::What::NotStarted(_) = end.what {
            let (retry, digest) = (end.retry + 1, Some(end.digest));
            known.unstarted.insert(number, Unstarted { retry, digest });
        }
        let kept = Kept {
            end,
            is_safe: true,
            can_go: false,
        };
        known.ends.insert(number, kept);
    }

    /// A part has heard that nobody can tell what became of an action. Now there is an answer.
    pub(crate) fn tell_late(&mut self, id: ActionId, retry: u32, mut what: report::What) {
        let part = self
            .memories
            .iter()
            .find(|(_, known)| known.is_of(id.origin));
        let Some((part, known)) = part else { return };
        if !is_news(&what) || known.inputs.len() >= MOST_BEFORE_LATE {
            return;
        }
        let part = part.clone();
        shrink(&mut what, SMALLEST_WORD as usize);
        let report = Report {
            key: Some(id.into()),
            retry,
            what: Some(what),
        };
        self.take_input(&part, "", "", true, InputWhat::Late(report));
    }

    /// The part is back, and hears from now on what becomes of its actions. What they gave meanwhile is gone, so
    /// nothing more of it is told.
    pub(crate) fn adopt(&mut self, link: LinkId, origin: u64) {
        let own = self.open.iter_mut().filter(|(id, _)| id.origin == origin);
        for (_, open) in own {
            open.owner = Some(link);
            open.gives = None;
            open.is_restored = true;
        }
    }
}
