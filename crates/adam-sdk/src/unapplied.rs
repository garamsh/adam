//! What a connection was sent of outputs that flow and has not applied, counted in bytes. The core and
//! the receiver count the same way, so that the one never sends what the other does not take.

use std::collections::VecDeque;

use adam_contract::core::v1alpha1::Piece;

/// The most that one connection may have to apply, over all its outputs.
pub const MOST_UNAPPLIED: usize = 8 << 20;

/// What a piece counts beside its data, so that many small ones are bounded too.
const BESIDE_DATA: usize = 256;

/// What a piece counts.
pub fn size_of(piece: &Piece) -> usize {
    piece.data.len() + BESIDE_DATA
}

/// What was sent of one output and is not applied.
#[derive(Debug, Default)]
pub struct Unapplied {
    /// Where each piece ends, and what it counts.
    pieces: VecDeque<(u64, usize)>,
    bytes: usize,
}

impl Unapplied {
    /// How much it is.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// A piece was sent, the one after those before it.
    pub fn sent(&mut self, piece: &Piece) {
        let size = size_of(piece);
        self.pieces.push_back((piece.next_position, size));
        self.bytes += size;
    }

    /// The output is applied as far as here.
    pub fn applied(&mut self, position: u64) {
        while let Some((_, size)) = self.pieces.pop_front_if(|(end, _)| *end <= position) {
            self.bytes -= size;
        }
    }
}
