//! A Unix socket that carries one type of message each way.

use std::io;
use std::marker::PhantomData;

use bytes::BytesMut;
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::frame::{self, Decoder, FrameError};

/// Why a channel is of no more use.
#[derive(Debug, thiserror::Error)]
pub enum ChannelError {
    /// The socket failed.
    #[error("the socket failed: {0}")]
    Socket(#[from] io::Error),
    /// A frame was wrong.
    #[error(transparent)]
    Frame(#[from] FrameError),
}

/// The sending side.
#[derive(Debug)]
pub struct Sender<M> {
    socket: OwnedWriteHalf,
    buffer: BytesMut,
    message: PhantomData<fn(M)>,
}

/// The receiving side.
#[derive(Debug)]
pub struct Receiver<M> {
    socket: OwnedReadHalf,
    decoder: Decoder,
    message: PhantomData<fn() -> M>,
}

/// Splits a socket into its two sides.
pub fn channel<S, R>(socket: UnixStream) -> (Sender<S>, Receiver<R>) {
    let (read, write) = socket.into_split();
    (
        Sender {
            socket: write,
            buffer: BytesMut::new(),
            message: PhantomData,
        },
        Receiver {
            socket: read,
            decoder: Decoder::default(),
            message: PhantomData,
        },
    )
}

impl<M: Message> Sender<M> {
    /// Sends a message. Waits while the other side does not read. A call that is dropped before it
    /// ends may leave half a frame behind, so the channel cannot be used after that.
    pub async fn send(&mut self, message: &M) -> Result<(), ChannelError> {
        self.buffer.clear();
        frame::encode(message, &mut self.buffer)?;
        self.socket.write_all(&self.buffer).await?;
        Ok(())
    }
}

impl<M: Message + Default> Receiver<M> {
    /// The next message, or `None` when the other side has ended. A call that is dropped before it
    /// ends loses nothing.
    pub async fn receive(&mut self) -> Result<Option<M>, ChannelError> {
        loop {
            if let Some(message) = self.decoder.next_message()? {
                return Ok(Some(message));
            }
            self.decoder.buffer.reserve(8 * 1024);
            if self.socket.read_buf(&mut self.decoder.buffer).await? == 0 {
                if self.decoder.buffer.is_empty() {
                    return Ok(None);
                }
                return Err(FrameError::Cut.into());
            }
        }
    }
}
