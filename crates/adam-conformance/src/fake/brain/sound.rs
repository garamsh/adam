//! The sound of the fake brain's line `play`: silence, sent as far ahead as the speaker takes it.

use adam_contract::core::v1alpha1::{Device, Piece};
use adam_contract::plugin::v1alpha1::SendPiece;
use adam_contract::speaker::v1alpha1::{Format, Play, Sound, Values};
use prost::Message;

/// A sound that is on its way to a speaker.
pub(super) struct Playing {
    key: String,
    samples: u64,
    format: Format,
    max_ahead: u64,
    sent: u64,
    reached: u64,
    whole: bool,
}

impl Playing {
    /// So many samples in the format that this speaker prefers.
    pub(super) fn on(speaker: &Device, key: String, samples: u64) -> Option<Self> {
        let values = Values::decode(speaker.values.clone()).ok()?;
        Some(Self {
            key,
            samples,
            format: *values.formats.first()?,
            max_ahead: speaker.limits.as_ref()?.max_ahead,
            sent: 0,
            reached: 0,
            whole: false,
        })
    }

    pub(super) fn arguments(&self) -> Vec<u8> {
        let play = Play {
            format: Some(self.format),
        };
        play.encode_to_vec()
    }

    /// The speaker played up to there.
    pub(super) fn reaches(&mut self, key: &str, position: u64) {
        if self.key == key {
            self.reached = self.reached.max(position);
        }
    }

    /// The next tenth of a second, or what is left of the sound, once there is room for it.
    pub(super) fn next(&mut self) -> Option<SendPiece> {
        let tenth = u64::from(self.format.rate / 10).max(1);
        let to = self.samples.min(self.sent + tenth);
        if self.whole || to > self.reached + self.max_ahead {
            return None;
        }
        let bytes = (to - self.sent) * u64::from(self.format.channels) * 2;
        let sound = Sound {
            samples: vec![0; usize::try_from(bytes).ok()?].into(),
        };
        let piece = Piece {
            position: self.sent,
            next_position: to,
            data: sound.encode_to_vec().into(),
            last: to == self.samples,
        };
        self.sent = to;
        self.whole = piece.last;
        Some(SendPiece {
            repeat_key: self.key.clone(),
            piece: Some(piece),
        })
    }
}
