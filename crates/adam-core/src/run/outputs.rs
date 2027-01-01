//! The outputs that flow: the pieces from a brain to the connection, how far they got, and the cut.
//! An output is an action, so its start, its end and its cancel go the way of every action
//! (`actions.rs`). What is here is in memory only: no output outlives the core.

use std::collections::{BTreeSet, VecDeque};

use adam_contract::core::v1alpha1::{End, EndReason, Outcome, Piece};
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, CutOff, HaltDone, HaltToPlugin, OutputReached, PieceRefused, SendPiece,
    TakePiece, core_to_plugin, halt_to_plugin,
};

use adam_sdk::unapplied::{MOST_UNAPPLIED, Unapplied, size_of};
use bytes::Bytes;

use super::checks::Ruled;
use super::{Core, to_plugin};
use crate::key::RepeatKey;
use crate::queue::Class;

/// The most bytes of one piece.
const MOST_PIECE: usize = 1 << 20;

/// Which pieces an output takes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Flow {
    /// The next one.
    Open,
    /// None: the last one was passed on.
    Whole,
    /// None: its brain cancelled it.
    Cut,
}

/// A piece that waits for its verdicts, or for those of one before it.
struct Held {
    /// The number of its check.
    check: u64,
    passes: bool,
    piece: Piece,
}

/// An output that flows, from its opening to its end.
pub(super) struct Output {
    brain: String,
    unit: String,
    connection: String,
    device: String,
    device_number: u64,
    epoch: u64,
    sending: u32,
    max_ahead: u64,
    /// Where the next piece begins.
    next: u64,
    /// How much the connection said is applied.
    reached: u64,
    /// What was passed on and is not applied.
    unapplied: Unapplied,
    /// What a piece counts that was refused because the connection had no room for it. Its brain is
    /// told when there is room.
    wants: Option<usize>,
    flow: Flow,
    /// The content of the action that opened it.
    content: Bytes,
    /// The pieces that the core has taken and that wait for checkers.
    held: VecDeque<Held>,
    /// Why a checker did not let a piece go on.
    denied: Option<String>,
}

impl Output {
    pub(super) fn new(
        brain: &str,
        (unit, connection): (&str, &str),
        (device, device_number, epoch): (&str, u64, u64),
        content: Bytes,
        sending: u32,
        max_ahead: u64,
    ) -> Self {
        Self {
            brain: brain.to_owned(),
            unit: unit.to_owned(),
            connection: connection.to_owned(),
            device: device.to_owned(),
            device_number,
            epoch,
            sending,
            max_ahead,
            next: 0,
            reached: 0,
            unapplied: Unapplied::default(),
            wants: None,
            flow: Flow::Open,
            content,
            held: VecDeque::new(),
            denied: None,
        }
    }

    /// Why the piece does not go on, if it does not.
    fn refuses(&self, piece: &Piece) -> Option<&'static str> {
        let empty = piece.next_position == piece.position;
        if self.flow == Flow::Whole {
            Some("the last piece has been sent")
        } else if piece.position != self.next {
            Some("the piece does not begin where the one before it ended")
        } else if piece.next_position < piece.position
            || (empty && !(piece.last && piece.data.is_empty()))
        {
            Some("the piece ends where it begins")
        } else if piece.next_position > self.reached.saturating_add(self.max_ahead) {
            Some("the piece ends further ahead than the device takes")
        } else if piece.data.len() > MOST_PIECE {
            Some("the piece has more than 1 MiB")
        } else {
            None
        }
    }

    /// Whether a connection that was sent it as far as `written` may say that so much is applied.
    fn may_be_at(&self, position: u64, written: u64) -> bool {
        (self.reached..=written).contains(&position)
    }
}

/// The piece in a message, if it is one of this output.
fn piece_of<'a>(message: &'a CoreToPlugin, key: &RepeatKey) -> Option<&'a Piece> {
    match &message.message {
        Some(core_to_plugin::Message::TakePiece(take)) if take.repeat_key == key.as_str() => {
            take.piece.as_ref()
        }
        _ => None,
    }
}

impl Core {
    pub(super) fn send_piece(&mut self, brain: &str, send: SendPiece) {
        if self.holds_piece(brain, &send) {
            return;
        }
        let Ok(key) = RepeatKey::parse(&send.repeat_key) else {
            return;
        };
        let Some(output) = self.actions.outputs.get(&key) else {
            return;
        };
        let waits = self.unapplied(&output.connection);
        let Some(output) = self.actions.outputs.get_mut(&key) else {
            return;
        };
        let present = output.brain == brain
            && output.flow != Flow::Cut
            && self.registry.holds(output.device_number, output.epoch);
        if !present {
            return;
        }
        let piece = send.piece.unwrap_or_default();
        let no_room = || {
            let more = waits + size_of(&piece) > MOST_UNAPPLIED;
            more.then_some("the connection has as much to apply as it may have")
        };
        let reason = output.refuses(&piece).or_else(|| {
            let reason = no_room()?;
            output.wants = Some(size_of(&piece));
            Some(reason)
        });
        if let Some(reason) = reason {
            let refused = PieceRefused {
                repeat_key: send.repeat_key,
                position: output.next,
                reason: reason.to_owned(),
            };
            // Room that there is from now on is told after it, or the brain would wait for that word.
            let class = Class::AmongStates(refused.repeat_key.clone());
            let message = core_to_plugin::Message::PieceRefused(refused);
            return self.tell_as(class, brain, message);
        }
        output.next = piece.next_position;
        output.unapplied.sent(&piece);
        output.wants = None;
        if piece.last {
            output.flow = Flow::Whole;
        }
        let checkers = self
            .registry
            .checkers_of(&output.connection, &output.device);
        if checkers.is_empty() && output.held.is_empty() {
            return self.pass_piece_on(&key, piece);
        }
        if !self.registry.is_checked(&output.connection, &output.device) {
            return self.deny(&key, "a checker of the device is not there".to_owned());
        }
        let checkers: BTreeSet<String> = checkers.into_iter().map(str::to_owned).collect();
        let passes = checkers.is_empty();
        let (device, content) = (output.device_number, output.content.clone());
        let check = if passes {
            0
        } else {
            let shown = Some(piece.clone());
            self.ask_checkers(checkers, (brain, &key), device, content, shown, i64::MAX)
        };
        if let Some(output) = self.actions.outputs.get_mut(&key) {
            output.held.push_back(Held {
                check,
                passes,
                piece,
            });
        }
    }

    fn pass_piece_on(&self, key: &RepeatKey, piece: Piece) {
        let Some(output) = self.actions.outputs.get(key) else {
            return;
        };
        let take = TakePiece {
            repeat_key: key.as_str().to_owned(),
            sending: output.sending,
            piece: Some(piece),
        };
        if let Some(session) = self.session_of(&output.connection) {
            let class = Class::Ordered(output.device_number);
            session.send(class, to_plugin(core_to_plugin::Message::TakePiece(take)));
        }
    }

    /// Does with a piece what the checkers together said of it. One that does not pass ends the output,
    /// since nothing may come in its place.
    pub(super) fn piece_ruled(&mut self, key: &RepeatKey, check: u64, ruled: Ruled) {
        let Some(output) = self.actions.outputs.get_mut(key) else {
            return;
        };
        let (Ruled::Denied(reason) | Ruled::Unheard(reason)) = ruled else {
            if let Some(held) = output.held.iter_mut().find(|held| held.check == check) {
                held.passes = true;
            }
            return self.release_pieces(key);
        };
        self.deny(key, reason);
    }

    fn deny(&mut self, key: &RepeatKey, reason: String) {
        if let Some(output) = self.actions.outputs.get_mut(key) {
            output.denied = Some(reason);
            let brain = output.brain.clone();
            self.stop_action(&brain, key);
        }
    }

    /// Sends the pieces that have passed and wait for none before them.
    fn release_pieces(&mut self, key: &RepeatKey) {
        while let Some(output) = self.actions.outputs.get_mut(key)
            && let Some(held) = output.held.pop_front_if(|held| held.passes)
        {
            self.pass_piece_on(key, held.piece);
        }
    }

    /// A piece of an output was refused before it opened, and its brain waits for room.
    pub(super) fn wants_room(&mut self, key: &RepeatKey, size: usize) {
        let Some(output) = self.actions.outputs.get_mut(key) else {
            return;
        };
        output.wants = Some(size);
        let connection = output.connection.clone();
        self.tell_of_room(&connection);
    }

    /// How many bytes a connection has to apply, over all its outputs.
    fn unapplied(&self, connection: &str) -> usize {
        let outputs = self.actions.outputs.values();
        outputs
            .filter(|output| output.connection == connection)
            .map(|output| output.unapplied.bytes())
            .sum()
    }

    /// Tells the brains whose piece was refused for want of room that it fits now.
    fn tell_of_room(&mut self, connection: &str) {
        let waits = self.unapplied(connection);
        let mut told = Vec::new();
        for (key, output) in &mut self.actions.outputs {
            if output.connection == connection
                && output.flow == Flow::Open
                && output
                    .wants
                    .is_some_and(|size| waits + size <= MOST_UNAPPLIED)
            {
                output.wants = None;
                told.push((output.brain.clone(), key.clone(), output.reached));
            }
        }
        for (brain, key, position) in told {
            self.tell_reached_of(&brain, &key, position);
        }
    }

    fn tell_reached_of(&self, brain: &str, key: &RepeatKey, position: u64) {
        let reached = OutputReached {
            repeat_key: key.as_str().to_owned(),
            position,
        };
        if let Some(session) = self.caught_up_session(brain) {
            let message = to_plugin(core_to_plugin::Message::OutputReached(reached));
            session.send(Class::State(key.as_str().to_owned()), message);
        }
    }

    /// The action of an output, if it is one, has ended or did not start. What waits of it goes too, so
    /// that all that waits for a connection counts for an output that is open.
    pub(super) fn output_over(&mut self, key: &RepeatKey) {
        self.take_pieces_back(key);
        let Some(output) = self.actions.outputs.remove(key) else {
            return;
        };
        self.tell_of_room(&output.connection);
        if self.registry.let_go(&output.device, key.as_str()) {
            self.send_devices();
        }
    }

    /// Takes the pieces back that wait for a connection and whose device has another epoch by now. The
    /// connection drops them, and they would hold up what comes after.
    pub(super) fn take_old_pieces_back(&mut self) {
        let outputs = self.actions.outputs.iter();
        let old =
            outputs.filter(|(_, output)| !self.registry.holds(output.device_number, output.epoch));
        let old: Vec<RepeatKey> = old.map(|(key, _)| key.clone()).collect();
        for key in old {
            self.take_pieces_back(&key);
        }
    }

    /// Takes the pieces of an output back that its connection was not sent yet.
    fn take_pieces_back(&mut self, key: &RepeatKey) {
        let output = self.actions.outputs.get(key);
        let Some(session) = output.and_then(|output| self.session_of(&output.connection)) else {
            return;
        };
        let taken = session.take_back(|message| piece_of(message, key).is_some());
        // What was taken says where it stands: the writer may have sent one more at any moment before.
        let first = taken.first().and_then(|message| piece_of(message, key));
        let first = first.map(|piece| piece.position);
        self.forget_checks(key);
        if let Some(output) = self.actions.outputs.get_mut(key) {
            let held = std::mem::take(&mut output.held);
            let first = first.or(held.front().map(|held| held.piece.position));
            output.next = first.unwrap_or(output.next);
        }
    }

    /// How far the connection of an output that is open here was sent it. What waits was not.
    fn written(&self, key: &RepeatKey) -> Option<u64> {
        let output = self.actions.outputs.get(key)?;
        let session = self.session_of(&output.connection);
        let waits = session.and_then(|session| {
            session.first_waiting(|message| piece_of(message, key).map(|piece| piece.position))
        });
        let held = output.held.front().map(|held| held.piece.position);
        Some(waits.or(held).unwrap_or(output.next))
    }

    /// A connection that went to another brain could not confirm that these outputs of the brain before
    /// have stopped. Their devices are not reachable until they have ended.
    pub(super) fn keep_unstopped(&mut self, connection: &str, done: &HaltDone) {
        let now = self.now();
        for (key, output) in &self.actions.outputs {
            let mut named = done.unconfirmed.iter().map(|stop| &stop.repeat_key);
            if output.connection == connection
                && (done.more_unconfirmed || named.any(|named| named == key.as_str()))
            {
                self.registry.keep(&output.device, key.as_str(), now);
            }
        }
    }

    /// A connection that was asked again says that this output runs. When its device went to another brain
    /// meanwhile, that one waits for its end.
    pub(super) fn keep_running(&mut self, key: &RepeatKey) {
        let now = self.now();
        if let Some(output) = self.actions.outputs.get(key)
            && !self.registry.routed(&output.connection, &output.brain)
        {
            self.registry.keep(&output.device, key.as_str(), now);
        }
    }

    /// Says once in the log why a device stays out of reach.
    pub(super) fn tell_of_long_kept(&mut self) {
        for (device, key) in self.registry.long_kept(self.now()) {
            crate::log::line(format_args!(
                "`{device}` is not reachable: `{key}`, an output of the brain that had it before, has \
                 not ended"
            ));
        }
    }

    /// Stops an output before its cancel is on the disk: what waits of it is not sent any more, and
    /// the connection hears of it on the socket that nothing else waits on.
    pub(super) fn cut_off(&mut self, brain: &str, key: &RepeatKey) {
        let Some(output) = self.actions.outputs.get_mut(key) else {
            return;
        };
        if output.brain != brain || output.flow == Flow::Cut {
            return;
        }
        output.flow = Flow::Cut;
        self.take_pieces_back(key);
        let Some(output) = self.actions.outputs.get(key) else {
            return;
        };
        let cut = CutOff {
            unit: output.unit.clone(),
            repeat_key: key.as_str().to_owned(),
            sending: output.sending,
        };
        if let Some(session) = self.session_of(&output.connection) {
            session.halt(&HaltToPlugin {
                message: Some(halt_to_plugin::Message::CutOff(cut)),
            });
        }
    }

    /// The connection said how much of an output is applied. One that is not open here is over.
    pub(super) fn output_reached(
        &mut self,
        connection: &str,
        brain: &str,
        key: &RepeatKey,
        position: u64,
    ) {
        let Some(written) = self.written(key) else {
            return;
        };
        let Some(output) = self.actions.outputs.get_mut(key) else {
            return;
        };
        if !output.may_be_at(position, written) {
            return self.give_up_on(connection, "it applied what it was not sent");
        }
        output.reached = position;
        output.unapplied.applied(position);
        output.wants = None;
        self.journal.reached(key, position);
        self.tell_reached_of(brain, key, position);
        self.tell_of_room(connection);
    }

    /// Looks at the position in the end of an output that is open here, and sets the last one that
    /// was told where the connection could not know it. Says whether the end may be so.
    pub(super) fn place_end(&self, key: &RepeatKey, sending: u32, end: &mut End) -> bool {
        let output = self.actions.outputs.get(key);
        let Some(output) = output.filter(|output| output.sending == sending) else {
            return true;
        };
        let position = *end.position.get_or_insert(output.reached);
        if let Some(reason) = &output.denied
            && end.outcome() == Outcome::Cancelled
        {
            end.set_outcome(Outcome::Failed);
            end.set_reason(EndReason::Denied);
            end.message.clone_from(reason);
        }
        let written = self.written(key).unwrap_or(output.next);
        output.may_be_at(position, written)
    }
}
