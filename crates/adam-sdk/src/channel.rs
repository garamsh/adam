//! A Unix socket that carries one type of message each way.

use std::io;
use std::marker::PhantomData;

use bytes::BytesMut;
use prost::Message;
use rustix::io::Errno;
use rustix::net::{RecvFlags, recv};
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

/// What is there without waiting.
#[derive(Debug)]
pub enum Ready<M> {
    /// A message.
    Message(M),
    /// Nothing yet.
    Nothing,
    /// The other side has ended.
    Ended,
}

impl<M: Message + Default> Receiver<M> {
    /// The next message if it is there now. It asks the socket itself and not the runtime, which only
    /// hears of what came when it gets a turn.
    pub fn receive_ready(&mut self) -> Result<Ready<M>, ChannelError> {
        loop {
            if let Some(message) = self.decoder.next_message()? {
                return Ok(Ready::Message(message));
            }
            let mut bytes = [0; 4 * 1024];
            let socket: &UnixStream = self.socket.as_ref();
            match recv(socket, &mut bytes, RecvFlags::DONTWAIT) {
                Ok((_, 0)) if self.decoder.buffer.is_empty() => return Ok(Ready::Ended),
                Ok((_, 0)) => return Err(FrameError::Cut.into()),
                Ok((_, count)) => self.decoder.buffer.extend_from_slice(&bytes[..count]),
                Err(Errno::AGAIN) => return Ok(Ready::Nothing),
                Err(Errno::INTR) => {}
                Err(error) => return Err(io::Error::from(error).into()),
            }
        }
    }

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
