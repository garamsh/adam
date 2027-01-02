//! Pieces on their way from who sends an action to its device, or back. The core holds those that the other side
//! has no room for yet, so that a slow reader slows its sender and nobody else.

use alloc::collections::VecDeque;
use alloc::string::ToString;
use alloc::sync::Arc;

use adam_link::kind::PieceDelivery;
use adam_link::word::Word as W;
use adam_link::{Message as _, Piece, Reached, Why, report};

use crate::kind::Pieces;
use crate::links::{Breach, shorten};
use crate::{ActionId, Core, Kind, Lane, LinkId, word};

/// What a piece takes of a room beside its data.
const BESIDE: usize = 16;

/// Which way pieces of an action go.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Towards {
    Device,
    Owner,
}

/// The pieces of one action in one direction.
pub struct Flow {
    kind: Arc<Kind>,
    pieces: Pieces,
    /// How far beyond `reached` a piece may end. None: as the sender likes.
    ahead: Option<u64>,
    /// What is not applied, in order. The first `sent` of them are on their way.
    held: VecDeque<Held>,
    sent: usize,
    /// Where the next piece begins. Of pieces of which only the newest counts, where the last one began.
    next: u64,
    /// What all that is held takes of the core's room, as its sender counts.
    taken: usize,
    /// What the `sent` ones take of the room of who reads them.
    ahead_of_reader: usize,
    /// Everything before this is applied.
    reached: u64,
    /// The last piece was there.
    whole: bool,
    /// Since when something waits for its reader of which that took nothing.
    pub waits_since_us: u64,
}

struct Held {
    piece: Piece,
    /// It is the rest of a piece that was cut, so its sender does not count it as one.
    rest: bool,
}

impl Held {
    fn for_sender(&self) -> usize {
        self.piece.data.len() + if self.rest { 0 } else { BESIDE }
    }

    fn for_reader(&self) -> usize {
        self.piece.data.len() + BESIDE
    }
}

/// What is wrong with a piece.
enum Wrong {
    /// It is beyond what the sender may send ahead.
    TooFar,
    /// It is not what the kind says, or leaves a gap.
    Bad(&'static str),
}

fn end_of(piece: &Piece) -> u64 {
    let units = match piece.count {
        0 => piece.data.len() as u64,
        count => u64::from(count),
    };
    piece.position.saturating_add(units)
}

impl Flow {
    pub fn new(kind: Arc<Kind>, pieces: Pieces, ahead: Option<u64>) -> Self {
        Self {
            kind,
            pieces,
            ahead,
            held: VecDeque::new(),
            sent: 0,
            next: 0,
            taken: 0,
            ahead_of_reader: 0,
            reached: 0,
            whole: false,
            waits_since_us: 0,
        }
    }

    fn is_newest(&self) -> bool {
        self.pieces.rule.delivery() == PieceDelivery::Newest
    }

    /// Where a side that was away goes on.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// Everything that came went on to who reads it.
    pub fn is_sent(&self) -> bool {
        self.sent == self.held.len()
    }

    /// Drops what is not on its way.
    fn drop_waiting(&mut self) {
        for held in self.held.drain(self.sent..) {
            self.taken -= held.for_sender();
        }
    }

    fn take(&mut self, piece: Piece) -> Result<(), Wrong> {
        let end = end_of(&piece);
        let late = piece.position < self.next;
        if self.whole || late {
            return Ok(());
        }
        if end == piece.position && !piece.last || end == u64::MAX {
            return Err(Wrong::Bad("a piece holds nothing"));
        }
        if self.pieces.rule.delivery() == PieceDelivery::Every && piece.position != self.next {
            return Err(Wrong::Bad("a piece is missing"));
        }
        if self.pieces.check(&self.kind, &piece.data).is_err() {
            return Err(Wrong::Bad("a piece is not what the kind says"));
        }
        if self
            .ahead
            .is_some_and(|ahead| end > self.reached.saturating_add(ahead))
        {
            return Err(Wrong::TooFar);
        }
        self.whole = piece.last;
        if self.is_newest() {
            self.drop_waiting();
            self.next = piece.position;
        } else {
            self.next = end;
        }
        let held = Held { piece, rest: false };
        self.taken += held.for_sender();
        self.held.push_back(held);
        Ok(())
    }

    /// The reader says that everything before this is applied. False: that is nothing new.
    fn apply(&mut self, position: u64) -> bool {
        let sent = self.held.iter().take(self.sent);
        let most = sent.map(|held| end_of(&held.piece)).max();
        let position = position.min(most.unwrap_or(self.reached));
        let is_new = position > self.reached;
        self.reached = self.reached.max(position);
        while self.sent > 0
            && let Some(first) = self.held.front()
        {
            // A newer piece takes the place of an older one from its own position on.
            let second = self.held.get(1).filter(|_| self.sent > 1);
            let over = second.map_or(u64::MAX, |second| second.piece.position);
            if self.reached < end_of(&first.piece).min(over) {
                break;
            }
            self.taken -= first.for_sender();
            self.ahead_of_reader -= first.for_reader();
            self.held.pop_front();
            self.sent -= 1;
        }
        is_new
    }

    /// The session of who reads is a new one: what was not applied goes again.
    fn again(&mut self) {
        (self.sent, self.ahead_of_reader) = (0, 0);
        if self.is_newest() && self.held.len() > 1 {
            self.held.drain(..self.held.len() - 1);
            self.taken = self.held.iter().map(Held::for_sender).sum();
        }
    }

    /// The session of who sends is over. It goes on behind what its reader was sent.
    fn cut_off(&mut self) {
        self.drop_waiting();
        self.whole = false;
        if !self.is_newest() {
            let last = self.held.back().map(|held| end_of(&held.piece));
            self.next = last.unwrap_or(self.reached);
        }
    }

    /// Nothing more goes to who reads it.
    pub fn stop(&mut self) {
        self.drop_waiting();
    }

    /// Cuts the next piece so that it takes at most this much room and fits a word of this size. False: it
    /// cannot be cut so small.
    fn fit(&mut self, room: usize, max_word: usize) -> bool {
        let can_be_cut = self.pieces.rule.message.is_empty();
        let Some(held) = self.held.get_mut(self.sent) else {
            return true;
        };
        let data = core::mem::take(&mut held.piece.data);
        let head = word(W::Piece(held.piece.clone())).encoded_len() + 8;
        let most = max_word
            .saturating_sub(head)
            .min(room.saturating_sub(BESIDE));
        held.piece.data = data;
        if held.piece.data.len() <= most && room >= BESIDE {
            return true;
        }
        if !can_be_cut || held.piece.count != 0 || most == 0 {
            return false;
        }
        let data = held.piece.data.split_off(most);
        let rest = Piece {
            position: held.piece.position + most as u64,
            data,
            ..held.piece.clone()
        };
        held.piece.last = false;
        let rest = Held {
            piece: rest,
            rest: true,
        };
        self.held.insert(self.sent + 1, rest);
        true
    }
}

impl Core {
    /// A piece came. Who sent it says which way it goes.
    pub(crate) fn piece(&mut self, link: LinkId, piece: Piece) -> Result<(), Breach> {
        let Some((id, towards)) = self.flow_of(link, piece.key, piece.retry) else {
            return Ok(());
        };
        let room = self.settings.room as usize;
        let now_us = self.now.us;
        let Some(open) = self.open.get_mut(&id) else {
            return Ok(());
        };
        if towards == Towards::Device {
            let epoch = self.devices.get(&open.device).map(|device| device.epoch);
            // It was stopped, or the device is somebody else's now.
            if open.stop || epoch != Some(open.epoch) {
                return Ok(());
            }
        }
        let (owner, is_restored) = (open.owner, open.is_restored);
        let Some(flow) = open.flow(towards) else {
            if is_restored {
                // Nobody reads it, and its sender does not wait for that.
                let reached = Reached {
                    key: piece.key,
                    retry: piece.retry,
                    position: end_of(&piece),
                };
                self.send(link, Lane::Newest, W::Reached(reached));
                return Ok(());
            }
            return Err("a piece is of an action that has none".into());
        };
        if flow.is_sent() {
            flow.waits_since_us = now_us;
        }
        match flow.take(piece) {
            Ok(()) => {}
            Err(Wrong::TooFar) => {
                return Err("a piece is further ahead than the device takes".into());
            }
            Err(Wrong::Bad(how)) if towards == Towards::Owner => return Err(how.into()),
            Err(Wrong::Bad(how)) => {
                self.end_for_piece(id, how);
                return Ok(());
            }
        }
        if self.taken_by(link) > room {
            return Err("more pieces are on their way than the core has room for".into());
        }
        match (towards, owner) {
            (Towards::Owner, None) => self.read_by_nobody(id),
            (Towards::Owner, Some(owner)) => self.send_pieces(owner),
            (Towards::Device, _) => {
                let unit = self.open.get(&id).map(|open| open.unit.clone());
                if let Some(link) = unit.and_then(|unit| self.link_of(&unit)) {
                    self.send_pieces(link);
                }
            }
        }
        Ok(())
    }

    /// Who reads pieces has applied them up to here, so their sender may go on.
    pub(crate) fn reached(&mut self, link: LinkId, said: Reached) -> Result<(), Breach> {
        // Who says it reads, so the pieces come from the other side.
        let Some((id, from)) = self.flow_of(link, said.key, said.retry) else {
            return Ok(());
        };
        let towards = match from {
            Towards::Device => Towards::Owner,
            Towards::Owner => Towards::Device,
        };
        let now_us = self.now.us;
        let Some(open) = self.open.get_mut(&id) else {
            return Ok(());
        };
        let is_restored = open.is_restored;
        let Some(flow) = open.flow(towards) else {
            if is_restored {
                return Ok(());
            }
            return Err("what was reached is of an action without pieces".into());
        };
        if flow.apply(said.position) {
            flow.waits_since_us = now_us;
            self.tell_reached(id, towards);
        }
        self.send_pieces(link);
        Ok(())
    }

    fn tell_reached(&mut self, id: ActionId, towards: Towards) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        let (owner, unit, retry) = (open.owner, open.unit.clone(), open.retry);
        let Some(position) = open.flow(towards).map(|flow| flow.reached) else {
            return;
        };
        let sender = match towards {
            Towards::Device => owner,
            Towards::Owner => self.link_of(&unit),
        };
        if let Some(sender) = sender {
            let reached = Reached {
                key: Some(id.into()),
                retry,
                position,
            };
            self.send(sender, Lane::Newest, W::Reached(reached));
        }
    }

    /// The action of these pieces, when it can have some, and which way pieces from this part go.
    fn flow_of(
        &mut self,
        link: LinkId,
        key: Option<adam_link::Key>,
        retry: u32,
    ) -> Option<(ActionId, Towards)> {
        let id = ActionId::from(key?);
        let open = self.open.get(&id).filter(|open| open.retry == retry)?;
        if open.owner == Some(link) {
            return Some((id, Towards::Device));
        }
        (self.link_of(&open.unit) == Some(link)).then_some((id, Towards::Owner))
    }

    /// What all that this part sent and that is not applied takes of the core's room.
    fn taken_by(&self, link: LinkId) -> usize {
        let all = self.open.values().map(|open| {
            let of = |flow: &Option<Flow>, is_sender: bool| {
                flow.as_ref()
                    .filter(|_| is_sender)
                    .map_or(0, |flow| flow.taken)
            };
            let gives = open.gives.is_some() && self.link_of(&open.unit) == Some(link);
            of(&open.takes, open.owner == Some(link)) + of(&open.gives, gives)
        });
        all.sum()
    }

    /// Sends a part the pieces for which it has room. Of several actions the one goes first of which the least is
    /// on its way, so that none waits for another.
    pub(crate) fn send_pieces(&mut self, link: LinkId) {
        loop {
            let Some((room, max_word)) = self.up(link).map(|to| (to.room, to.max_word)) else {
                return;
            };
            let mut ahead = 0;
            let mut next: Option<(usize, u64, ActionId, Towards)> = None;
            for (id, open) in &self.open {
                let of_device = open.takes.is_some() && self.link_of(&open.unit) == Some(link);
                let flows = [
                    (&open.takes, Towards::Device, of_device),
                    (&open.gives, Towards::Owner, open.owner == Some(link)),
                ];
                for (flow, towards, reads) in flows {
                    let Some(flow) = flow.as_ref().filter(|_| reads) else {
                        continue;
                    };
                    let on_its_way = flow.ahead_of_reader;
                    ahead += on_its_way;
                    let may_go = towards == Towards::Owner || open.takes_pieces();
                    let place = (on_its_way, open.place, *id, towards);
                    let is_first = next.is_none_or(|next| (place.0, place.1) < (next.0, next.1));
                    if may_go && !flow.is_sent() && is_first {
                        next = Some(place);
                    }
                }
            }
            let Some((_, _, id, towards)) = next else {
                return;
            };
            let Some(flow) = self.open.get_mut(&id).and_then(|open| open.flow(towards)) else {
                return;
            };
            if !flow.fit(room, max_word) {
                self.end_for_piece(id, "a piece is larger than its reader takes");
                continue;
            }
            let Some(held) = flow.held.get(flow.sent) else {
                return;
            };
            if ahead + held.for_reader() > room {
                return;
            }
            flow.ahead_of_reader += held.for_reader();
            flow.sent += 1;
            let piece = held.piece.clone();
            // The room holds back what has no place yet, so the way drops nothing of what has to come.
            let lane = match flow.is_newest() && !piece.last {
                true => Lane::Newest,
                false => Lane::Sure,
            };
            self.send(link, lane, W::Piece(piece));
            self.end_when_read(id);
        }
    }

    /// Who reads what the action gives has taken nothing of it for too long.
    pub(crate) fn leave_out(&mut self, id: ActionId) {
        let end = self.open.get_mut(&id).and_then(|open| open.end.as_mut());
        if let Some(report::What::Ended(end)) = end {
            const NOT_ALL: &str = " (its reader did not take all that it gave)";
            end.text = shorten(&end.text, 200 - NOT_ALL.len()) + NOT_ALL;
        }
        self.end_for_piece(id, "its reader took nothing of what it gives");
    }

    /// An action cannot go on without a piece that is not right.
    fn end_for_piece(&mut self, id: ActionId, how: &str) {
        let Some(open) = self.open.get_mut(&id) else {
            return;
        };
        if open.waits() {
            return self.not_started(id, Why::Invalid, how);
        }
        open.bad_piece = Some(how.to_string());
        if let Some(flow) = &mut open.gives {
            flow.drop_waiting();
            flow.whole = true;
        }
        if self.mark_to_stop(id) {
            self.send_stop(id);
        }
        self.end_when_read(id);
    }

    /// Nobody reads what the action gives. Its device goes on as if somebody did, or it would wait for ever.
    pub(crate) fn read_by_nobody(&mut self, id: ActionId) {
        let Some(flow) = self.open.get_mut(&id).and_then(|open| open.gives.as_mut()) else {
            return;
        };
        let last = flow.held.back().map(|held| end_of(&held.piece));
        flow.held.clear();
        (flow.sent, flow.taken, flow.ahead_of_reader) = (0, 0, 0);
        flow.reached = flow.reached.max(last.unwrap_or(0));
        self.tell_reached(id, Towards::Owner);
        self.end_when_read(id);
    }

    /// The device side of these actions is gone.
    pub(crate) fn cut_off_pieces(&mut self, unit: &str) {
        // What has its end was given whole, and goes on to who reads it.
        let of_unit = self.open.values_mut();
        let of_unit = of_unit.filter(|open| open.unit == unit && open.end.is_none());
        for flow in of_unit.filter_map(|open| open.gives.as_mut()) {
            flow.cut_off();
        }
    }

    /// The device side goes on with the action in a new session.
    pub(crate) fn pieces_again(&mut self, id: ActionId) {
        if let Some(flow) = self.open.get_mut(&id).and_then(|open| open.takes.as_mut()) {
            flow.again();
        }
    }

    /// Whether a part may send pieces and get them.
    pub(crate) fn has_flow(&self, link: LinkId) -> bool {
        let session = self.links.get(&link).and_then(|to| to.up.as_ref());
        session.is_some_and(|session| session.has_flow)
    }
}
