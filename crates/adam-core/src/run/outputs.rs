//! The outputs that flow: the pieces from a brain to the connection, how far they got, and the cut.
//! An output is an action, so its start, its end and its cancel go the way of every action
//! (`actions.rs`). What is here is in memory only: no output outlives the core.

use adam_contract::core::v1alpha1::{End, Piece};
use adam_contract::plugin::v1alpha1::{
    CutOff, HaltToPlugin, OutputReached, PieceRefused, SendPiece, TakePiece, core_to_plugin,
    halt_to_plugin,
};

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

/// An output that flows, from its opening to its end.
pub(super) struct Output {
    brain: String,
    unit: String,
    connection: String,
    device_number: u64,
    epoch: u64,
    sending: u32,
    max_ahead: u64,
    /// Where the next piece begins.
    next: u64,
    /// How much the connection said is applied.
    reached: u64,
    flow: Flow,
}

impl Output {
    pub(super) fn new(
        brain: &str,
        unit: &str,
        connection: &str,
        (device_number, epoch): (u64, u64),
        sending: u32,
        max_ahead: u64,
    ) -> Self {
        Self {
            brain: brain.to_owned(),
            unit: unit.to_owned(),
            connection: connection.to_owned(),
            device_number,
            epoch,
            sending,
            max_ahead,
            next: 0,
            reached: 0,
            flow: Flow::Open,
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

    /// Whether a connection may say that so much is applied.
    fn may_be_at(&self, position: u64) -> bool {
        (self.reached..=self.next).contains(&position)
    }
}

impl Core {
    pub(super) fn send_piece(&mut self, brain: &str, send: SendPiece) {
        let Ok(key) = RepeatKey::parse(&send.repeat_key) else {
            return;
        };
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
        if let Some(reason) = output.refuses(&piece) {
            let refused = PieceRefused {
                repeat_key: send.repeat_key,
                position: output.next,
                reason: reason.to_owned(),
            };
            return self.tell_brain(brain, core_to_plugin::Message::PieceRefused(refused));
        }
        output.next = piece.next_position;
        if piece.last {
            output.flow = Flow::Whole;
        }
        let class = Class::Ordered(output.device_number);
        let connection = output.connection.clone();
        let take = TakePiece {
            repeat_key: send.repeat_key,
            sending: output.sending,
            piece: Some(piece),
        };
        if let Some(session) = self.session_of(&connection) {
            session.send(class, to_plugin(core_to_plugin::Message::TakePiece(take)));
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
        let cut = CutOff {
            unit: output.unit.clone(),
            repeat_key: key.as_str().to_owned(),
            sending: output.sending,
        };
        let connection = output.connection.clone();
        if let Some(session) = self.session_of(&connection) {
            session.take_back(|message| {
                matches!(
                    &message.message,
                    Some(core_to_plugin::Message::TakePiece(take)) if take.repeat_key == key.as_str()
                )
            });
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
        let Some(output) = self.actions.outputs.get_mut(key) else {
            return;
        };
        if !output.may_be_at(position) {
            return self.give_up_on(connection, "it applied what it was not sent");
        }
        output.reached = position;
        self.journal.reached(key, position);
        let reached = OutputReached {
            repeat_key: key.as_str().to_owned(),
            position,
        };
        if let Some(session) = self.caught_up_session(brain) {
            let message = to_plugin(core_to_plugin::Message::OutputReached(reached));
            session.send(Class::State(key.as_str().to_owned()), message);
        }
    }

    /// Looks at the position in the end of an output that is open here, and sets the last one that
    /// was told where the connection could not know it. Says whether the end may be so.
    pub(super) fn place_end(&self, key: &RepeatKey, sending: u32, end: &mut End) -> bool {
        let output = self.actions.outputs.get(key);
        let Some(output) = output.filter(|output| output.sending == sending) else {
            return true;
        };
        output.may_be_at(*end.position.get_or_insert(output.reached))
    }
}
