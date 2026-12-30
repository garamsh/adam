//! The outputs that flow, as the fake core has them: the piece's way to the connection, how far the
//! output got, and the cut. It holds no piece back, so there is none to drop at a cut.

use adam_contract::core::v1alpha1::{Device, End, Outcome, Piece};
use adam_contract::plugin::v1alpha1::{
    CutOff, HaltDone, OutputReached, PieceRefused, SendPiece, TakePiece,
    core_to_plugin::Message as ToPlugin, halt_to_plugin,
};

use super::Core;
use crate::fake::FakeError;

const MAX_PIECE: usize = 1024 * 1024;
/// What a connection may have to apply, and what each piece counts beside its data.
const MAX_WAITING: usize = 8 * 1024 * 1024;
const PER_PIECE: usize = 256;

/// An output that flows and has not ended.
#[derive(Default)]
pub(super) struct Output {
    plugin: String,
    device: String,
    device_number: u64,
    epoch: u64,
    sending: u32,
    max_ahead: u64,
    /// What was passed on.
    sent: u64,
    /// What the connection said is applied, once it said anything.
    reached: Option<u64>,
    /// Where each piece that is not applied ends, with its bytes.
    waiting: Vec<(u64, usize)>,
    /// The bytes of a piece for which there was no room.
    refused: Option<usize>,
    /// The word of that, held back by a fault until the word of room is out.
    late: Option<PieceRefused>,
    whole: bool,
    cut: bool,
}

impl Output {
    pub(super) fn of(device: &Device, sending: u32) -> Self {
        Self {
            device: device.name.clone(),
            device_number: device.number,
            epoch: device.epoch,
            sending,
            max_ahead: device.limits.as_ref().map_or(0, |limits| limits.max_ahead),
            ..Self::default()
        }
    }

    pub(super) fn plugin(&self) -> &str {
        &self.plugin
    }

    fn applied(&self) -> u64 {
        self.reached.unwrap_or(0)
    }

    fn can_be_at(&self, position: u64) -> bool {
        self.applied() <= position && position <= self.sent
    }

    fn waits(&self) -> usize {
        self.waiting.iter().map(|(_, bytes)| bytes).sum()
    }
}

impl Core {
    pub(super) fn on_piece(&mut self, brain: &str, send: SendPiece) {
        let key = send.repeat_key;
        let device = self.outputs.get(&key).map(|o| (o.device_number, o.epoch));
        let unit = self.units.values().find(|unit| {
            let mut devices = unit.devices.iter();
            devices.any(|d| Some((d.number, d.epoch)) == device)
        });
        let own = self.sent_by(brain, &key) || self.faults.has("takes-any-holder");
        let (Some(plugin), true) = (unit.map(|u| u.plugin.clone()), own) else {
            return;
        };
        let piece = send.piece.unwrap_or_default();
        let bytes = piece.data.len() + PER_PIECE;
        let full = self.waits_for(&plugin) + bytes > MAX_WAITING;
        let no_room = full && !self.faults.has("takes-any-bytes");
        let refusal = self.wrong_piece(&key, &piece);
        let Some(output) = self.outputs.get_mut(&key) else {
            return;
        };
        if output.cut && !self.faults.has("passes-after-a-cut") {
            return;
        }
        output.plugin = plugin.clone();
        if no_room && refusal.is_none() {
            output.refused = Some(bytes);
        }
        if let Some(reason) = refusal.or(no_room.then_some("too much waits to be applied")) {
            let refused = PieceRefused {
                repeat_key: key,
                position: output.sent,
                reason: reason.to_owned(),
            };
            if output.refused.is_some() && self.faults.has("tells-of-room-first") {
                output.late = Some(refused);
                return;
            }
            return self.tell(brain, ToPlugin::PieceRefused(refused));
        }
        output.sent = piece.next_position;
        output.whole = piece.last;
        output.waiting.push((piece.next_position, bytes));
        let take = ToPlugin::TakePiece(TakePiece {
            repeat_key: key,
            sending: output.sending,
            piece: Some(piece),
        });
        self.tell(&plugin, take);
    }

    fn wrong_piece(&self, key: &str, piece: &Piece) -> Option<&'static str> {
        let output = self.outputs.get(key)?;
        let holds_nothing = piece.data.is_empty() && piece.position == piece.next_position;
        let ahead = output.applied().saturating_add(output.max_ahead);
        if piece.next_position > ahead && !self.faults.has("takes-any-ahead") {
            Some("it is too far ahead")
        } else if self.faults.has("takes-any-piece") {
            None
        } else if output.whole {
            Some("the last piece was there")
        } else if piece.position != output.sent {
            Some("it leaves a gap or goes back")
        } else if piece.next_position <= piece.position && !(piece.last && holds_nothing) {
            Some("it is empty")
        } else if piece.data.len() > MAX_PIECE {
            Some("it has more than 1 MiB")
        } else {
            None
        }
    }

    fn waits_for(&self, plugin: &str) -> usize {
        let outputs = self.outputs.values();
        outputs
            .filter(|output| output.plugin == plugin)
            .map(Output::waits)
            .sum()
    }

    /// Something was applied or is over: tells the brains of the pieces that fit now.
    pub(super) fn room_for(&mut self, plugin: &str) {
        if self.faults.has("tells-of-no-room") {
            return;
        }
        let waiting = self.waits_for(plugin);
        let mut fit = Vec::new();
        for (key, output) in &mut self.outputs {
            if output.plugin == plugin
                && output
                    .refused
                    .take_if(|bytes| waiting + *bytes <= MAX_WAITING)
                    .is_some()
            {
                fit.push((key.clone(), output.applied(), output.late.take()));
            }
        }
        for (repeat_key, position, late) in fit {
            let action = self.disk.actions.get(&repeat_key);
            let brain = action.map(|action| action.brain.clone());
            let reached = OutputReached {
                repeat_key,
                position,
            };
            let brain = brain.unwrap_or_default();
            self.tell(&brain, ToPlugin::OutputReached(reached));
            if let Some(late) = late {
                self.tell(&brain, ToPlugin::PieceRefused(late));
            }
        }
    }

    /// A connection that was handed over could not stop these. Their devices wait for their ends.
    pub(super) fn keep_unstopped(&mut self, plugin: &str, done: &HaltDone) {
        if self.faults.has("opens-while-it-flows") {
            return;
        }
        let units = self.units.values().filter(|unit| unit.plugin == plugin);
        let devices: Vec<_> = units
            .flat_map(|unit| unit.devices.iter().map(|device| &device.name))
            .collect();
        for (key, output) in &self.outputs {
            let named = done.unconfirmed.iter().any(|stop| stop.repeat_key == *key);
            if (named || done.more_unconfirmed) && devices.contains(&&output.device) {
                self.unstopped.insert(key.clone(), output.device.clone());
            }
        }
    }

    /// A connection that was asked again says that this output runs. When its device went to another brain
    /// meanwhile, that one waits for its end.
    pub(super) fn keep_running(&mut self, plugin: &str, key: &str) {
        let brain = self.disk.actions.get(key).map(|action| &action.brain);
        if let Some(output) = self.outputs.get(key)
            && brain != self.brain_of(plugin).as_ref()
            && !self.faults.has("opens-while-it-flows")
        {
            self.unstopped.insert(key.to_owned(), output.device.clone());
        }
    }

    /// The brain cancels. The connection hears of it before anything is written.
    pub(super) fn cut_output(&mut self, key: &str) {
        let Some(output) = self.outputs.get_mut(key) else {
            return;
        };
        if std::mem::replace(&mut output.cut, true) || self.faults.has("cuts-late") {
            return;
        }
        let sending = output.sending;
        let unit = self.disk.actions.get(key).map(|action| action.unit.clone());
        let unit = unit.unwrap_or_default();
        let plugin = self.units.get(&unit).map(|unit| unit.plugin.clone());
        if let Some(start) = plugin.and_then(|plugin| self.start_of(&plugin)) {
            start
                .link
                .send_halt(halt_to_plugin::Message::CutOff(CutOff {
                    unit,
                    repeat_key: key.to_owned(),
                    sending,
                }));
        }
    }

    pub(super) fn on_reached(
        &mut self,
        plugin: &str,
        key: &str,
        sending: u32,
        position: u64,
    ) -> Result<(), FakeError> {
        let any = self.faults.has("takes-any-position");
        let output = self.outputs.get_mut(key);
        let Some(output) = output.filter(|output| output.sending == sending) else {
            return Ok(());
        };
        if !output.can_be_at(position) && !any {
            self.breaks(plugin, "more or less is applied than can be");
            return Ok(());
        }
        output.reached = Some(position);
        output.waiting.retain(|(end, _)| *end > position);
        output.refused = None;
        let Some(action) = self.disk.actions.get_mut(key) else {
            return Ok(());
        };
        let brain = action.brain.clone();
        if !std::mem::replace(&mut action.heard, true) {
            self.save()?;
        }
        let reached = OutputReached {
            repeat_key: key.to_owned(),
            position,
        };
        self.tell(&brain, ToPlugin::OutputReached(reached));
        self.room_for(plugin);
        Ok(())
    }

    /// Sets the position in an end that a connection gave without one. Says whether it can be.
    pub(super) fn place(&self, key: &str, sending: u32, end: &mut End) -> bool {
        let output = self.outputs.get(key);
        let Some(output) = output.filter(|output| output.sending == sending) else {
            return true;
        };
        let position = *end.position.get_or_insert(output.applied());
        output.can_be_at(position) || self.faults.has("takes-any-position")
    }

    /// The output is over with its action's end. One of which nobody can tell got as far as was said.
    pub(super) fn output_ends(&mut self, key: &str, end: &mut End) {
        let Some(output) = self.outputs.remove(key) else {
            return;
        };
        self.room_for(&output.plugin);
        if self.unstopped.remove(key).is_some() {
            self.tell_devices();
        }
        if end.outcome() == Outcome::Uncertain
            && end.position.is_none()
            && !self.faults.has("forgets-the-position")
        {
            end.position = output.reached;
        }
    }
}
