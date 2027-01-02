//! The life of an action, from the word of who wants it to the word that it can be forgotten.

use alloc::collections::BTreeSet;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use adam_link::kind::{ActionRule, Lasting};
use adam_link::word::Word as W;
use adam_link::{
    Act, Ask, DeviceState, NotStarted, Outcome, Report, Running, Sent, Settle, Why, report,
};
use sha2::{Digest, Sha256};

use crate::devices::Device;
use crate::flows::{Flow, Towards};
use crate::links::Breach;
use crate::waits::{ANSWER_US, READ_US, SAID_US, WRITTEN_US};
use crate::{
    Action, ActionId, Core, Event, Lane, LinkId, Lost, Opened, Out, Record, Then, ended, ends,
    links, report_of,
};

/// Most actions that are open in a body, over all its parts.
const MOST_OPEN: usize = 256;
/// Most actions of a body that the core still asks about after it has said that nobody can tell.
const MOST_UNKNOWN: usize = 64;
/// Most actions of a session that the core remembers as never started.
const MOST_UNSTARTED: usize = 256;
/// Longest text of a report, in bytes.
const MOST_TEXT: usize = 200;
/// The highest number of an action. A disk may keep numbers with a sign.
const HIGHEST_NUMBER: u64 = i64::MAX as u64;
/// Longest detail of an action that runs, in bytes.
const MOST_RUNNING: usize = 1 << 10;
/// Most bytes of a report beside its text and its detail.
const AROUND_A_DETAIL: usize = 96;
/// What the text of an end says when its detail does not fit its reader. An empty detail alone would say that
/// everything in it is zero.
const LEFT_OUT: &str = " (the detail does not fit)";

/// An action that is not forgotten.
pub struct Open {
    /// Who sent it. None: that session is over.
    pub owner: Option<LinkId>,
    pub unit: String,
    pub device: u32,
    /// The epoch of the device when it was sent. Under a later one the device is not its sender's any more.
    pub epoch: u32,
    /// How often it was sent before.
    pub retry: u32,
    /// Of what it asks for.
    pub digest: [u8; 32],
    /// The action that it serves.
    under: Option<ActionId>,
    /// The pieces that go to the device.
    pub takes: Option<Flow>,
    /// The pieces that come from it.
    pub gives: Option<Flow>,
    /// It has to stop because of a piece. The sentence says what was wrong.
    pub bad_piece: Option<String>,
    /// Its end is there. It is told when everything that came before it was.
    pub end: Option<report::What>,
    /// It was read from the disk, so nothing is known of its pieces.
    pub is_restored: bool,
    /// It may not be done twice, so its record is on the disk while it is open.
    pub intent: bool,
    /// The part that sent it.
    by: String,
    /// The thing keeps something of it for its sender.
    pub keeps: bool,
    /// The state of its sender holds all that it was told of it, so its end is not kept.
    pub is_settled: bool,
    /// Its sender has heard late that it runs.
    runs_late: bool,
    ends_with_device: bool,
    stage: Stage,
    /// The device side has said that it runs.
    running: bool,
    /// It has to stop. This is said again until its end is there.
    pub stop: bool,
    /// Until when the answer to a question about it has to come, and whether it was asked twice.
    asked: Option<(u64, bool)>,
    /// Its place among all that were sent.
    pub place: u64,
    /// When something last came of what it waits for.
    pub quiet_since_us: u64,
}

/// An action that never started, so it may be sent again.
#[derive(Clone, Copy)]
pub struct Unstarted {
    /// How often it was sent.
    pub retry: u32,
    /// Of what it asked for. None: its device was not known.
    pub digest: Option<[u8; 32]>,
}

enum Stage {
    /// Its record is not on the disk yet.
    Writing(Act),
    /// Something before it has to go first.
    Waiting(Act),
    /// The device side has it.
    Sent,
    /// Its sender was told that nobody can tell, for want of an answer. It may still run.
    Unknown,
    /// Its end is known, and that it may be forgotten is being written.
    Over,
}

impl Open {
    /// Its sender was told that nobody can tell.
    pub fn is_unknown(&self) -> bool {
        matches!(self.stage, Stage::Unknown)
    }

    /// It was sent, and neither its end nor that it did not start was heard.
    pub fn is_unended(&self) -> bool {
        matches!(self.stage, Stage::Sent) && self.end.is_none()
    }

    /// Its end is known.
    pub fn is_over(&self) -> bool {
        matches!(self.stage, Stage::Over) || self.end.is_some()
    }

    /// It does not need its sender.
    pub fn goes_on_alone(&self) -> bool {
        self.keeps && !self.waits() && self.takes.is_none()
    }

    pub fn is_kept(&self) -> bool {
        self.intent && !matches!(self.stage, Stage::Over)
    }

    pub(crate) fn may_run(&self) -> bool {
        matches!(self.stage, Stage::Sent | Stage::Unknown) && self.end.is_none()
    }

    /// The device has the action and goes on with it.
    pub fn takes_pieces(&self) -> bool {
        self.may_run() && self.asked.is_none() && !self.stop
    }

    pub fn flow(&mut self, towards: Towards) -> Option<&mut Flow> {
        match towards {
            Towards::Device => self.takes.as_mut(),
            Towards::Owner => self.gives.as_mut(),
        }
    }

    pub fn waits(&self) -> bool {
        matches!(self.stage, Stage::Writing(_) | Stage::Waiting(_))
    }
}

/// What the core goes by. A kind that the part brought says nothing that makes the core less careful.
struct Rule<'a> {
    of: &'a ActionRule,
    trusted: bool,
    /// It cannot be taken back here, or something behind the part of the device cannot.
    lasting_here: bool,
}

impl Rule<'_> {
    /// The thing keeps something of it for its sender. Of a kind that cannot be trusted it only keeps more.
    fn keeps(&self) -> bool {
        self.of.keeps
    }

    fn has_intent(&self) -> bool {
        let harmless = self.of.safe_to_repeat && self.of.lasting() == Lasting::Never;
        !self.trusted || self.lasting_here || !harmless
    }

    fn needs_guard(&self) -> bool {
        !(self.trusted && self.of.needs_no_guard)
    }

    fn needs_hold(&self) -> bool {
        !(self.trusted && self.of.needs_no_hold)
    }

    fn ends_with_device(&self) -> bool {
        self.trusted && self.of.ends_with_device
    }
}

type Refusal = (Why, String);

fn refuse<T>(why: Why, text: &str) -> Result<T, Refusal> {
    Err((why, text.to_string()))
}

impl Core {
    pub(crate) fn restore_action(&mut self, opened: Opened) {
        let device = self.number_of(&opened.unit, &opened.device).unwrap_or(0);
        self.last_place += 1;
        let open = Open {
            owner: None,
            unit: opened.unit,
            device,
            epoch: 0,
            retry: opened.retry,
            digest: opened.digest,
            under: opened.under,
            takes: None,
            gives: None,
            bad_piece: None,
            end: None,
            is_restored: true,
            by: opened.by,
            keeps: opened.keeps,
            is_settled: false,
            runs_late: false,
            intent: true,
            ends_with_device: opened.ends_with_device,
            stage: Stage::Sent,
            running: false,
            stop: opened.takes_pieces,
            asked: None,
            place: self.last_place,
            quiet_since_us: self.now.us,
        };
        self.open.insert(opened.id, open);
    }

    pub(crate) fn restore_unknown(&mut self, id: ActionId, is_settled: bool) {
        if let Some(open) = self.open.get_mut(&id) {
            open.stage = Stage::Unknown;
            open.is_settled |= is_settled;
        }
    }

    pub(crate) fn opened_record(&self, id: ActionId, open: &Open) -> Option<Record> {
        let device = self
            .devices
            .get(&open.device)
            .map(|device| device.name.clone());
        Some(Record::Opened(Opened {
            id,
            by: open.by.clone(),
            unit: open.unit.clone(),
            device: device.unwrap_or_default(),
            retry: open.retry,
            digest: open.digest,
            ends_with_device: open.ends_with_device,
            under: open.under,
            takes_pieces: open.takes.is_some(),
            keeps: open.keeps,
        }))
    }

    /// A part wants something to be done.
    pub(crate) fn act(&mut self, link: LinkId, act: Act) -> Result<(), Breach> {
        let Some(key) = act.key else {
            return Err("an action has no key".into());
        };
        let id = ActionId::from(key);
        let digest = self.digest_of(&act);
        let open = self.open.get(&id).map(|open| open.digest);
        let kept = self.kept(id).map(|kept| kept.end.digest);
        let (is_open, is_kept) = (open.is_some(), kept.is_some());
        let Some(session) = self.up(link) else {
            return Ok(());
        };
        if session.origin == 0 || id.origin != session.origin {
            return Err("a key is not of who sends it".into());
        }
        if id.number > HIGHEST_NUMBER {
            return Err("the number of an action is 2^63 or more".into());
        }
        let unstarted = session.unstarted.get(&id.number).copied();
        let before = open.or(kept).or(unstarted.and_then(|one| one.digest));
        if let (Some(before), Some(digest)) = (before, digest)
            && before != digest
        {
            let text = "the key was used for something else";
            self.tell_not_started(link, id, act.retry, Why::KeyUsed, text);
            return Ok(());
        }
        let retry = unstarted.map(|one| one.retry);
        match retry {
            Some(retry) if is_open => {
                let text = "that it never started is not on the disk yet";
                self.tell_not_started(link, id, retry, Why::Busy, text);
                return Ok(());
            }
            // To say that it never started would be untrue.
            None if is_open || is_kept || id.number <= session.highest => {
                self.tell_state(link, id, act.retry);
                return Ok(());
            }
            _ => {}
        }
        let is_new = id.number > session.highest;
        let is_stopped =
            session.early_stops.contains(&id.number) || is_new && id.number <= session.stopped_to;
        session.highest = session.highest.max(id.number);
        session.unstarted.remove(&id.number);
        let retry = retry.unwrap_or(0);
        let taken = match is_stopped {
            true => refuse(Why::StoppedBefore, "it was stopped before it came"),
            false => self.accept(link, id, retry, digest.unwrap_or_default(), act),
        };
        if let Err((why, text)) = taken {
            // A key refused for want of its device is free for one that is there, also where the device is there
            // and the part does not use it.
            let digest = digest.filter(|_| why != Why::NoDevice);
            self.remember_unstarted(id, retry, digest.or(before));
            self.tell_not_started(link, id, retry, why, &text);
        }
        Ok(())
    }

    fn accept(
        &mut self,
        link: LinkId,
        id: ActionId,
        retry: u32,
        digest: [u8; 32],
        mut act: Act,
    ) -> Result<(), Refusal> {
        if self.halted().is_some() {
            return refuse(Why::Halted, "the body is halted");
        }
        let under = act.under.take().map(ActionId::from);
        let used = |device: &&crate::devices::Device| self.uses(link, device).is_some();
        let Some(device) = self.devices.get(&act.device).filter(used) else {
            return refuse(Why::NoDevice, "there is no such device");
        };
        let rules = device.rules.as_ref();
        let Some((rules, action)) = rules.and_then(|r| Some((r, r.actions.get(&act.r#type)?)))
        else {
            return refuse(Why::NoType, "the kind has no such action");
        };
        let rule = self.rule(device, action);
        if rule.needs_hold() && device.holder != Some(link) {
            return refuse(Why::NotHeld, "another part holds the device");
        }
        self.may_start(device, &rule, &act)?;
        let session = self.links.get(&link).and_then(|to| to.up.as_ref());
        if session.is_some_and(|session| act.epoch < session.epoch) {
            return refuse(Why::OldEpoch, "it was stopped since");
        }
        if let Err(problem) = rules.check_arguments(action, &act.arguments) {
            return refuse(Why::Invalid, &problem);
        }
        if rule.of.needs_observation && act.seen_us == 0 || act.seen_us > self.now.us {
            return refuse(Why::Invalid, "it does not say what it was decided from");
        }
        if let Some(under) = under {
            // Who serves an action has it on a device of its own.
            let served = self.open.get(&under).filter(|open| open.may_run());
            let Some(served) = served.filter(|open| self.link_of(&open.unit) == Some(link)) else {
                return refuse(Why::Invalid, "the action that it serves is not open here");
            };
            if served.stop {
                return refuse(Why::StoppedBefore, "the action that it serves has to stop");
            }
        }
        let to = self.link_of(&device.unit);
        if (action.takes.is_some() || action.gives.is_some())
            && !(self.has_flow(link) && to.is_some_and(|to| self.has_flow(to)))
        {
            return refuse(Why::NoType, "one of the two sides knows no pieces");
        }
        let of_device = self
            .open
            .values()
            .filter(|open| open.device == act.device)
            .count();
        if of_device >= device.limits.max_open as usize || self.open.len() >= MOST_OPEN {
            return refuse(Why::Busy, "as many actions are open as can be");
        }
        let (unit, device_name) = (device.unit.clone(), device.name.clone());
        let type_name = action.rule.name.clone();
        // What a unit keeps of a part has to be found when it is forgotten.
        let is_first = self.remembers(id) && !self.has_been_at(id.origin, &unit);
        let ahead = u64::from(device.limits.max_ahead);
        let flow = |pieces: &Option<crate::Pieces>, ahead| {
            let pieces = pieces.clone()?;
            Some(Flow::new(rules.clone(), pieces, ahead))
        };
        act.retry = retry;
        self.last_place += 1;
        let intent = rule.has_intent() || rule.keeps() || is_first || self.is_far(id);
        let by = self.links.get(&link).map(|to| to.part.name.clone());
        let open = Open {
            owner: Some(link),
            unit: device.unit.clone(),
            device: act.device,
            epoch: device.epoch,
            retry,
            digest,
            under,
            takes: flow(&action.takes, Some(ahead)),
            gives: flow(&action.gives, None),
            bad_piece: None,
            end: None,
            is_restored: false,
            by: by.unwrap_or_default(),
            keeps: rule.keeps(),
            is_settled: false,
            runs_late: false,
            intent,
            ends_with_device: rule.ends_with_device(),
            stage: match intent {
                true => Stage::Writing(act.clone()),
                false => Stage::Waiting(act.clone()),
            },
            running: false,
            stop: false,
            asked: None,
            place: self.last_place,
            quiet_since_us: self.now.us,
        };
        if !self.has_room_for_an_end(id.origin) {
            return refuse(Why::Busy, "as many ends wait to be settled as can be");
        }
        self.out.push(Out::Event(Event::Sent {
            by: open.by.clone(),
            unit: unit.clone(),
            device: device_name,
            r#type: type_name,
            act,
        }));
        match self.opened_record(id, &open).filter(|_| intent) {
            Some(record) => {
                self.action_opened(id, &unit);
                self.write(record, Then::Send(id));
                self.open.insert(id, open);
            }
            None => {
                self.open.insert(id, open);
                self.send_waiting(&unit);
            }
        }
        Ok(())
    }

    /// Whether the device, as it is now, can be given this. It is looked at when the action comes, and again when it
    /// goes, since it may have waited for the disk or for an answer.
    fn rule<'a>(&self, device: &Device, action: &'a Action) -> Rule<'a> {
        let of = self.units.get(&device.unit);
        Rule {
            of: &action.rule,
            trusted: device.trusted,
            lasting_here: device.limits.lasting.contains(&action.rule.number)
                || of.is_some_and(|unit| self.holds_what_lasts(unit.part())),
        }
    }

    fn may_start(&self, device: &Device, rule: &Rule, act: &Act) -> Result<(), Refusal> {
        match device.state {
            DeviceState::Ready if device.freeing.is_none() => {}
            DeviceState::Taken => return refuse(Why::Taken, "somebody else has the device"),
            DeviceState::Gone => return refuse(Why::NoDevice, "the device is taken out"),
            _ => return refuse(Why::Away, "the device is not reached"),
        }
        if act.epoch < device.epoch {
            return refuse(Why::OldEpoch, "the device was stopped since");
        }
        let to = self
            .link_of(&device.unit)
            .and_then(|link| self.links.get(&link));
        let opened = to.is_some_and(|to| to.part.unguarded.contains(&device.full_name()));
        if rule.needs_guard() && !device.is_guarded() && !opened {
            return refuse(
                Why::NotGuarded,
                "nothing would stop the device if its program died",
            );
        }
        if act.arguments.len() > device.limits.max_arguments as usize {
            return refuse(
                Why::TooLarge,
                "the arguments are larger than the device takes",
            );
        }
        Ok(())
    }

    /// SHA-256 of what an action asks for: the device by its names, which outlive the core, the type and the
    /// arguments. None: there is no such device.
    fn digest_of(&self, act: &Act) -> Option<[u8; 32]> {
        let device = self.devices.get(&act.device)?;
        let mut digest = Sha256::new();
        for name in [&device.unit, &device.name] {
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name);
        }
        digest.update(act.r#type.to_le_bytes());
        digest.update(&act.arguments);
        Some(digest.finalize().into())
    }

    fn remember_unstarted(&mut self, id: ActionId, retry: u32, digest: Option<[u8; 32]>) {
        let mut sessions = self.links.values_mut().filter_map(|to| to.up.as_mut());
        let unstarted = match sessions.find(|session| session.origin == id.origin) {
            Some(session) => &mut session.unstarted,
            None => match self.memory_of(id.origin) {
                Some(known) => &mut known.unstarted,
                None => return,
            },
        };
        unstarted.insert(id.number, Unstarted { retry, digest });
        if unstarted.len() > MOST_UNSTARTED {
            unstarted.pop_first();
        }
    }

    fn tell_not_started(&mut self, link: LinkId, id: ActionId, retry: u32, why: Why, text: &str) {
        let what = report::What::NotStarted(NotStarted {
            why: why.into(),
            text: links::shorten(text, 200),
        });
        self.send(link, Lane::Sure, report_of(id, retry, what));
    }

    fn tell_owner(&mut self, id: ActionId, mut what: report::What) {
        let Some((owner, retry)) = self.open.get(&id).map(|open| (open.owner, open.retry)) else {
            return;
        };
        let Some(owner) = owner else { return };
        let max_word = self.up(owner).map_or(0, |session| session.max_word);
        shrink(&mut what, max_word);
        self.send(owner, Lane::Sure, report_of(id, retry, what));
    }

    /// The action is on the disk.
    pub(crate) fn action_written(&mut self, id: ActionId) {
        self.number_written(id);
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        open.stage = match core::mem::replace(&mut open.stage, Stage::Over) {
            Stage::Writing(act) => Stage::Waiting(act),
            other => other,
        };
        let unit = open.unit.clone();
        self.send_waiting(&unit);
    }

    /// Sends what waits for this unit, in the order in which it came for each device. Nothing goes while the
    /// unit has to say what became of actions before.
    pub(crate) fn send_waiting(&mut self, unit: &str) {
        let of_unit = || self.open.iter().filter(|(_, open)| open.unit == unit);
        if self.link_of(unit).is_none() || of_unit().any(|(_, open)| open.asked.is_some()) {
            return;
        }
        let mut waiting: Vec<_> = of_unit()
            .filter(|(_, open)| open.waits())
            .map(|(id, open)| (open.place, open.device, *id))
            .collect();
        waiting.sort_unstable();
        let mut stuck = BTreeSet::new();
        for (_, device, id) in waiting {
            let Some(open) = self.open.get(&id) else {
                continue;
            };
            if matches!(open.stage, Stage::Writing(_)) {
                stuck.insert(device);
            } else if !stuck.contains(&device) {
                self.send_action(id);
            }
        }
    }

    fn send_action(&mut self, id: ActionId) {
        let now_us = self.now.us;
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        let Stage::Waiting(act) = &open.stage else {
            return;
        };
        if act.start_before_us != 0 && now_us > act.start_before_us {
            return self.not_started(id, Why::Late, "its time was over");
        }
        let mut act = act.clone();
        let (unit, device) = (open.unit.clone(), open.device);
        let (Some(link), Some(device)) = (self.link_of(&unit), self.devices.get(&device)) else {
            return self.not_started(id, Why::Away, "the device is not reached");
        };
        let action = device
            .rules
            .as_ref()
            .and_then(|r| r.actions.get(&act.r#type));
        let may_start = match action {
            Some(action) => self.may_start(device, &self.rule(device, action), &act),
            None => refuse(Why::NoType, "the kind has no such action"),
        };
        if let Err((why, text)) = may_start {
            return self.not_started(id, why, &text);
        }
        (act.device, act.epoch) = (device.number, device.epoch);
        let said = W::Act(act);
        if self.up(link).is_none_or(|to| !to.takes(&said)) {
            return self.not_started(id, Why::TooLarge, "the way takes no word of this size");
        }
        if let Some(open) = self.open.get_mut(&id) {
            open.stage = Stage::Sent;
            open.quiet_since_us = now_us;
        }
        self.send(link, Lane::Sure, said);
        self.tell_owner(id, report::What::Sent(Sent {}));
        self.send_pieces(link);
    }

    /// The core does not send the action.
    pub(crate) fn not_started(&mut self, id: ActionId, why: Why, text: &str) {
        let what = NotStarted {
            why: why.into(),
            text: text.to_string(),
        };
        self.over(id, report::What::NotStarted(what));
    }

    /// Ends all that waits in the core and for which this holds.
    pub(crate) fn end_waiting(&mut self, which: impl Fn(&Open, u32) -> bool, why: Why) {
        let waiting = self
            .open
            .iter()
            .filter(|(_, open)| open.waits() && which(open, open.device));
        for id in waiting.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.not_started(id, why, "it waited in the core when this came");
        }
    }

    /// The action is over for everybody.
    pub(crate) fn over(&mut self, id: ActionId, what: report::What) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        if matches!(open.stage, Stage::Over) || open.end.is_some() {
            return;
        }
        open.end = Some(match (what, open.bad_piece.take()) {
            (report::What::Ended(end), Some(how)) if end.outcome() == Outcome::Stopped => {
                ended(Outcome::Stopped, Why::BadPiece, &how)
            }
            (what, _) => what,
        });
        let (by, end) = (open.by.clone(), open.end.clone());
        let is_unknown = open.is_unknown();
        self.happened(by, id, end.filter(|end| !is_unknown || ends::is_news(end)));
        self.stop_under(id);
        self.end_when_read(id);
    }

    /// Tells who runs the core what became of an action.
    fn happened(&mut self, by: String, id: ActionId, what: Option<report::What>) {
        let event = match what {
            Some(report::What::Ended(ended)) => Event::Ended { by, id, ended },
            Some(report::What::NotStarted(why)) => Event::NotStarted { by, id, why },
            _ => return,
        };
        self.out.push(Out::Event(event));
    }

    /// Tells the end of an action when there is one and everything that the action gave has gone to who reads it.
    pub(crate) fn end_when_read(&mut self, id: ActionId) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        if open.owner.is_some() && open.gives.as_ref().is_some_and(|flow| !flow.is_sent()) {
            return;
        }
        let Some(what) = open.end.take() else { return };
        let was_sent = matches!(open.stage, Stage::Sent | Stage::Unknown);
        let (retry, digest, intent) = (open.retry, open.digest, open.intent);
        let told = matches!(open.stage, Stage::Unknown);
        if let report::What::NotStarted(_) = &what {
            let sent = u32::from(was_sent);
            self.remember_unstarted(id, retry + sent, Some(digest));
        }
        if !told {
            self.tell_owner(id, what.clone());
        } else if self.remembers(id) {
            self.tell_late(id, retry, what.clone());
        }
        if self.remembers(id)
            && let Some(open) = self.open.remove(&id)
        {
            if !open.is_settled {
                self.keep_end(id, &open, what);
                return;
            }
            self.open.insert(id, open);
        }
        match self.open.get_mut(&id).filter(|_| intent) {
            Some(open) => {
                open.stage = Stage::Over;
                open.asked = None;
                self.write(Record::Settled(id), Then::Settle(id));
            }
            None => self.settle(id),
        }
    }

    /// Nobody asks for the action again, and that is on the disk where it had a record. The device side may
    /// forget it.
    pub(crate) fn settle(&mut self, id: ActionId) {
        let Some(open) = self.open.remove(&id) else {
            return;
        };
        self.settle_at(&open.unit, id);
    }

    /// The unit may forget the action. One that is away says its end again when it is back, and hears it then.
    pub(crate) fn settle_at(&mut self, unit: &str, id: ActionId) {
        if let Some(erasing) = self.forgets(id.origin) {
            erasing.settle_later(unit, id);
        } else if let Some(link) = self.link_of(unit) {
            self.say_settled(link, id);
        }
    }

    fn say_settled(&mut self, link: LinkId, id: ActionId) {
        let keys = vec![id.into()];
        self.send(link, Lane::Sure, W::Settle(Settle { keys }));
    }

    /// A device side says what became of an action.
    pub(crate) fn report(&mut self, link: LinkId, report: Report) -> Result<(), Breach> {
        let Some(key) = report.key else {
            return Err("a report has no key".into());
        };
        let text = match &report.what {
            Some(report::What::Ended(ended)) => &ended.text,
            Some(report::What::NotStarted(not)) => &not.text,
            _ => "",
        };
        let running = match &report.what {
            Some(report::What::Running(running)) => running.detail.len(),
            _ => 0,
        };
        if text.len() > MOST_TEXT || running > MOST_RUNNING {
            return Err("a report says more than a report may".into());
        }
        let now_us = self.now.us;
        let id = ActionId::from(key);
        let Some(open) = self.open.get_mut(&id) else {
            if matches!(report.what, Some(report::What::Running(_))) {
                // Nobody leads it, and its end is settled when it comes.
                self.say_stop(link, id, report.retry);
            } else if !self.is_kept_for_its_part(id) && self.forgets(id.origin).is_none() {
                // It was forgotten here before the device side heard that it may forget it too.
                self.say_settled(link, id);
            }
            return Ok(());
        };
        let unit = open.unit.clone();
        let is_over = matches!(open.stage, Stage::Over) || open.end.is_some();
        if is_over {
            return Ok(());
        }
        let mut report = report;
        if report.retry < open.retry {
            // A late word of a sending before. But who was asked in this session and still speaks of an earlier one
            // has never got the last one, and the words of the session before do not come any more.
            if open.asked.is_none() {
                return Ok(());
            }
            report.retry = open.retry;
            report.what = Some(report::What::NotStarted(NotStarted::default()));
        }
        if report.retry > open.retry || open.waits() {
            return Err("a report is of an action that was not sent".into());
        }
        if self.link_of(&unit) != Some(link) {
            return Err("a report is of an action on another part's device".into());
        }
        let Some(open) = self.open.get_mut(&id) else {
            return Ok(());
        };
        let asked = open.asked.take();
        open.quiet_since_us = now_us;
        match report.what {
            Some(report::What::Running(running)) => {
                open.running = true;
                let (stop, is_sent) = (open.stop, matches!(open.stage, Stage::Sent));
                let is_news = !is_sent && !core::mem::replace(&mut open.runs_late, true);
                if asked.is_some() {
                    self.pieces_again(id);
                    self.send_pieces(link);
                }
                if is_sent {
                    self.tell_owner(id, report::What::Running(running));
                } else if is_news && self.remembers(id) {
                    self.tell_late(id, report.retry, report::What::Running(running));
                }
                if stop {
                    self.send_stop(id);
                }
            }
            Some(report::What::Ended(end)) => self.over(id, report::What::Ended(end)),
            Some(report::What::NotStarted(not)) => {
                // What ran and is said to have never started was forgotten by the thing.
                let what = match open.running {
                    true => ended(
                        Outcome::Unspecified,
                        Why::NoMemory,
                        "the thing has forgotten it",
                    ),
                    false => report::What::NotStarted(not),
                };
                self.over(id, what);
            }
            Some(report::What::Sent(_)) => {
                return Err("only the core says that an action was sent".into());
            }
            None => match asked {
                Some((_, true)) => {
                    self.nobody_can_tell(id, "the device side says something unknown of it")
                }
                _ => self.ask_device(id, true),
            },
        }
        self.send_waiting(&unit);
        Ok(())
    }

    fn ask_device(&mut self, id: ActionId, again: bool) {
        let until_us = self.now.us + ANSWER_US;
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        open.asked = Some((until_us, again));
        let (retry, device, unit) = (open.retry, open.device, open.unit.clone());
        let from = open.gives.as_ref().map_or(0, |flow| flow.next());
        let device = self.devices.get(&device).map_or(0, |device| device.number);
        if let Some(link) = self.link_of(&unit) {
            let ask = Ask {
                key: Some(id.into()),
                retry,
                device,
                from,
            };
            self.send(link, Lane::Sure, W::Ask(ask));
        }
    }

    /// The end of the action is not known, and its sender does not wait for it any longer. It may still run, so
    /// it is not forgotten here.
    fn nobody_can_tell(&mut self, id: ActionId, text: &str) {
        let what = ended(Outcome::Unspecified, Why::NoAnswer, text);
        self.tell_owner(id, what.clone());
        let is_remembered = self.remembers(id);
        if let Some(open) = self.open.get_mut(&id) {
            let is_first = !open.is_unknown();
            open.stage = Stage::Unknown;
            open.asked = None;
            let (by, intent) = (open.by.clone(), open.intent);
            if is_first {
                self.happened(by, id, Some(what));
            }
            if is_first && intent && is_remembered {
                let is_settled = false;
                self.write(Record::Unknown { id, is_settled }, Then::Nothing);
            }
        }
        let unknown = self
            .open
            .iter()
            .filter(|(_, open)| matches!(open.stage, Stage::Unknown));
        // One that has to stop is forgotten last, and then the oldest first.
        let mut unknown: Vec<_> = unknown
            .map(|(id, open)| (open.stop, open.place, *id))
            .collect();
        unknown.sort_unstable();
        for (_, _, id) in unknown.iter().rev().skip(MOST_UNKNOWN) {
            self.over(*id, ended(Outcome::Unspecified, Why::NoAnswer, text));
        }
    }

    /// A unit has registered in a new session.
    pub(crate) fn unit_is_back(&mut self, unit: &str, remembers: bool) {
        let may_run = self
            .open
            .iter()
            .filter(|(_, open)| open.unit == unit && open.may_run());
        for id in may_run.map(|(id, _)| *id).collect::<Vec<_>>() {
            if remembers {
                self.ask_device(id, false);
                if self.open.get(&id).is_some_and(|open| open.stop) {
                    self.send_stop(id);
                }
                continue;
            }
            let Some(open) = self.open.get(&id) else {
                continue;
            };
            let device = self.devices.get(&open.device);
            // Only a device that is READY has promised that nothing of before goes on.
            let ready = device.is_some_and(|d| d.number != 0 && d.state == DeviceState::Ready);
            let what = match ready && open.ends_with_device {
                true => ended(
                    Outcome::Stopped,
                    Why::Restarted,
                    "the device was started anew",
                ),
                false => ended(
                    Outcome::Unspecified,
                    Why::NoMemory,
                    "the thing does not remember it",
                ),
            };
            self.over(id, what);
        }
        self.halt_unit(unit);
        if !remembers {
            self.nothing_is_kept_at(unit);
        }
        self.erase_now(unit);
    }

    /// A device was taken out.
    pub(crate) fn device_gone(&mut self, unit: &str, device: u32) {
        self.end_waiting(|_, of| of == device, Why::NoDevice);
        let sent = self
            .open
            .iter()
            .filter(|(_, open)| open.unit == unit && open.device == device);
        for id in sent.map(|(id, _)| *id).collect::<Vec<_>>() {
            self.over(
                id,
                ended(
                    Outcome::Unspecified,
                    Why::NoAnswer,
                    "the device was taken out",
                ),
            );
        }
    }

    /// A part asks what became of an action of its own.
    pub(crate) fn ask(&mut self, link: LinkId, ask: Ask) -> Result<(), Breach> {
        let Some(key) = ask.key else {
            return Err("a question has no key".into());
        };
        self.tell_state(link, key.into(), ask.retry);
        Ok(())
    }

    fn tell_state(&mut self, link: LinkId, id: ActionId, retry: u32) {
        let session = self.links.get(&link).and_then(|to| to.up.as_ref());
        let unstarted = session.filter(|session| session.origin == id.origin);
        if unstarted.is_some()
            && let Some(kept) = self.kept(id)
        {
            let mut what = kept.end.what.clone();
            shrink(&mut what, session.map_or(0, |session| session.max_word));
            return self.send(link, Lane::Sure, report_of(id, retry, what));
        }
        // What was sent and is on no disk never went to a device, unless it can be done again.
        let is_new = unstarted
            .is_some_and(|session| session.memory.is_some() && id.number > session.highest)
            && !self.open.contains_key(&id);
        if is_new || unstarted.is_some_and(|session| session.unstarted.contains_key(&id.number)) {
            return self.tell_not_started(link, id, retry, Why::Unspecified, "");
        }
        let of_sender = self.open.get(&id).filter(|open| open.owner == Some(link));
        let what = match of_sender.map(|open| &open.stage) {
            Some(Stage::Sent) if of_sender.is_some_and(|open| open.running) => {
                report::What::Running(Running::default())
            }
            Some(Stage::Sent | Stage::Writing(_) | Stage::Waiting(_)) => {
                report::What::Sent(Sent {})
            }
            Some(Stage::Unknown) => {
                ended(Outcome::Unspecified, Why::NoAnswer, "nobody can tell yet")
            }
            Some(Stage::Over) | None => ended(
                Outcome::Unspecified,
                Why::NoMemory,
                "the core does not remember it",
            ),
        };
        self.send(link, Lane::Sure, report_of(id, retry, what));
    }

    pub(crate) fn tick_actions(&mut self) {
        let now_us = self.now.us;
        let mut silent = BTreeSet::new();
        for (id, open) in &self.open {
            if open.asked.is_some_and(|(until_us, _)| now_us > until_us) {
                silent.extend(self.link_of(&open.unit).map(|link| (link, *id)));
            }
        }
        for (link, id) in silent {
            self.nobody_can_tell(id, "the device side did not answer");
            self.lost(link, Lost::NoAnswer);
        }
        let away = |open: &Open| {
            let Some(unit) = self.units.get(&open.unit) else {
                return true;
            };
            // One that is there can say itself that a device is away.
            let since = match unit.at {
                None => Some(unit.away_since_us),
                Some(_) => self
                    .devices
                    .get(&open.device)
                    .and_then(|it| it.said_away_us),
            };
            since.is_some_and(|since| now_us > since + u64::from(unit.away_after_ms) * 1000)
        };
        let which = |which: &dyn Fn(&Open) -> bool| -> Vec<ActionId> {
            let some = self.open.iter().filter(|(_, open)| which(open));
            some.map(|(id, _)| *id).collect()
        };
        let late = |open: &Open, within_us| now_us > open.quiet_since_us + within_us;
        let lost =
            which(&|open| matches!(open.stage, Stage::Sent) && open.end.is_none() && away(open));
        let unwritten =
            which(&|open| matches!(open.stage, Stage::Writing(_)) && late(open, WRITTEN_US));
        let silent = which(&|open| {
            open.may_run()
                && open.asked.is_none()
                && (!open.running || open.stop)
                && late(open, SAID_US)
                && self.link_of(&open.unit).is_some()
        });
        let unread = which(&|open| {
            let waits = |flow: &Flow| !flow.is_sent() && now_us > flow.waits_since_us + READ_US;
            open.owner.is_some() && open.gives.as_ref().is_some_and(waits)
        });
        for id in lost {
            self.nobody_can_tell(id, "the device did not come back in time");
        }
        for id in unwritten {
            self.not_started(id, Why::NoRoom, "the disk did not take it in time");
        }
        for id in silent {
            self.ask_device(id, false);
        }
        for id in unread {
            self.leave_out(id);
        }
    }

    /// The session of who sent these is over.
    pub(crate) fn orphan(&mut self, owner: LinkId) -> Vec<ActionId> {
        let own = self
            .open
            .iter_mut()
            .filter(|(_, open)| open.owner == Some(owner));
        let own: Vec<ActionId> = own
            .map(|(id, open)| {
                open.owner = None;
                *id
            })
            .collect();
        for id in &own {
            self.read_by_nobody(*id);
        }
        own
    }

    /// How often the action was sent before, and where its device is. None: it does not run.
    pub(crate) fn running_at(&self, id: ActionId) -> Option<(u32, Option<LinkId>)> {
        let open = self.open.get(&id).filter(|open| open.may_run())?;
        Some((open.retry, self.link_of(&open.unit)))
    }

    /// The action has to stop, which stays so until its end is known. False: the device side needs not be told,
    /// since it had not gone out yet, and does not, or since it was told in this session.
    pub(crate) fn mark_to_stop(&mut self, id: ActionId) -> bool {
        let now_us = self.now.us;
        let Some(open) = self.open.get_mut(&id) else {
            return false;
        };
        if open.waits() {
            self.not_started(id, Why::StoppedBefore, "it was stopped before it began");
            return false;
        }
        let first = !core::mem::replace(&mut open.stop, true);
        if first {
            open.quiet_since_us = now_us;
        }
        if let Some(flow) = &mut open.takes {
            flow.stop();
        }
        if first && open.is_kept() {
            self.write(Record::Stopped(id), Then::Nothing);
        }
        if first {
            self.stop_under(id);
        }
        first
    }

    /// What was done for this action ends with it, whatever the part between them does.
    pub(crate) fn stop_under(&mut self, id: ActionId) {
        let under = self
            .open
            .iter()
            .filter(|(_, open)| open.under == Some(id) && !open.stop);
        for id in under.map(|(id, _)| *id).collect::<Vec<_>>() {
            if self.mark_to_stop(id) {
                self.send_stop(id);
            }
        }
    }

    /// After a start: who serves an action that is gone or has to stop has to stop too, and so has who serves that.
    pub(crate) fn stop_what_nobody_leads(&mut self) {
        loop {
            let may_go_on = self.open.iter().filter(|(_, open)| !open.stop);
            let leads: BTreeSet<ActionId> = may_go_on.map(|(id, _)| *id).collect();
            let mut is_done = true;
            for open in self.open.values_mut().filter(|open| !open.stop) {
                open.stop = open.under.is_some_and(|under| !leads.contains(&under));
                is_done &= !open.stop;
            }
            if is_done {
                return;
            }
        }
    }
}

/// Cuts what does not fit in a word of this many bytes from what became of an action.
pub fn shrink(what: &mut report::What, max_word: usize) {
    // The detail has no place in a small word. That it ended, and how, matters more.
    match what {
        report::What::Running(running) => {
            if running.detail.len() > max_word.saturating_sub(AROUND_A_DETAIL) {
                running.detail.clear();
            }
        }
        report::What::Ended(ended) => {
            let around = AROUND_A_DETAIL + ended.text.len();
            let most = max_word.saturating_sub(AROUND_A_DETAIL).min(MOST_TEXT);
            if ended.detail.len() > max_word.saturating_sub(around) {
                ended.detail.clear();
                ended.text = links::shorten(&ended.text, most - LEFT_OUT.len()) + LEFT_OUT;
            } else if ended.detail.is_empty() {
                ended.text = links::shorten(&ended.text, most);
            }
        }
        report::What::NotStarted(not) => {
            not.text = links::shorten(
                &not.text,
                max_word.saturating_sub(AROUND_A_DETAIL).min(MOST_TEXT),
            );
        }
        report::What::Sent(_) => {}
    }
}
