//! Frames: a length of 4 bytes, big-endian, and that many bytes of protobuf.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use prost::Message;

/// Most bytes of one message.
pub const MAX_FRAME: usize = 16 * 1024 * 1024;

/// Why a frame cannot be sent or read. The connection it came on is of no more use.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The message is longer than [`MAX_FRAME`].
    #[error("a frame of {0} bytes is over the limit of {MAX_FRAME}")]
    TooLong(usize),
    /// The bytes are not the message that is expected.
    #[error("a frame does not hold the message expected: {0}")]
    NotTheMessage(String),
    /// The other side ended inside a frame.
    #[error("the connection ended inside a frame")]
    Cut,
}

/// Appends a message as one frame.
pub fn encode<M: Message>(message: &M, to: &mut BytesMut) -> Result<(), FrameError> {
    let length = message.encoded_len();
    let prefix = u32::try_from(length)
        .ok()
        .filter(|_| length <= MAX_FRAME)
        .ok_or(FrameError::TooLong(length))?;
    to.reserve(4 + length);
    to.put_u32(prefix);
    message
        .encode(to)
        .map_err(|error| FrameError::NotTheMessage(error.to_string()))
}

/// Puts frames together from bytes that come in pieces.
#[derive(Debug, Default)]
pub struct Decoder {
    /// What was read and is not yet a whole frame.
    pub buffer: BytesMut,
}

impl Decoder {
    /// How many bytes are missing until the length of the next frame, or the frame itself, is there.
    pub fn missing(&self) -> Result<usize, FrameError> {
        let Some(prefix) = self.buffer.first_chunk::<4>() else {
            return Ok(4 - self.buffer.len());
        };
        Ok((4 + length(*prefix)?).saturating_sub(self.buffer.len()))
    }

    /// The next whole frame, if it is there.
    pub fn next_frame(&mut self) -> Result<Option<Bytes>, FrameError> {
        let Some(prefix) = self.buffer.first_chunk::<4>() else {
            return Ok(None);
        };
        let length = length(*prefix)?;
        if self.buffer.len() < 4 + length {
            self.buffer.reserve(4 + length - self.buffer.len());
            return Ok(None);
        }
        self.buffer.advance(4);
        Ok(Some(self.buffer.split_to(length).freeze()))
    }

    /// The next whole message, if it is there.
    pub fn next_message<M: Message + Default>(&mut self) -> Result<Option<M>, FrameError> {
        self.next_frame()?
            .map(|frame| {
                M::decode(frame).map_err(|error| FrameError::NotTheMessage(error.to_string()))
            })
            .transpose()
    }
}

fn length(prefix: [u8; 4]) -> Result<usize, FrameError> {
    let length = usize::try_from(u32::from_be_bytes(prefix)).unwrap_or(usize::MAX);
    if length > MAX_FRAME {
        return Err(FrameError::TooLong(length));
    }
    Ok(length)
}

/// Whether a message fits in a frame.
pub fn check_length<M: Message>(message: &M) -> Result<(), FrameError> {
    match message.encoded_len() {
        length if length > MAX_FRAME => Err(FrameError::TooLong(length)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use adam_contract::plugin::v1alpha1::Ping;

    #[test]
    fn a_message_comes_whole_however_its_bytes_are_cut() {
        let ping = Ping {
            number: 7,
            now_ns: 1 << 60,
        };
        let mut bytes = BytesMut::new();
        encode(&ping, &mut bytes).unwrap();
        encode(&Ping::default(), &mut bytes).unwrap();

        let mut decoder = Decoder::default();
        let mut got = Vec::new();
        for byte in bytes {
            decoder.buffer.put_u8(byte);
            while let Some(message) = decoder.next_message::<Ping>().unwrap() {
                got.push(message);
            }
        }
        assert_eq!(got, vec![ping, Ping::default()]);
    }

    #[test]
    fn a_frame_over_the_limit_is_refused_by_its_length_alone() {
        let mut decoder = Decoder::default();
        decoder
            .buffer
            .put_u32(u32::try_from(MAX_FRAME).unwrap() + 1);
        assert!(matches!(decoder.next_frame(), Err(FrameError::TooLong(_))));
        let mut decoder = Decoder::default();
        decoder.buffer.put_u32(u32::try_from(MAX_FRAME).unwrap());
        assert!(matches!(decoder.next_frame(), Ok(None)));
    }
}
