//! A Unix socket that carries one type of message each way, and open files with some of them.

use std::collections::VecDeque;
use std::io;
use std::marker::PhantomData;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use bytes::BytesMut;
use prost::Message;
use tokio::io::{AsyncWriteExt, Interest};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::descriptors::{self, MAX_DESCRIPTORS};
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
    /// The open files that came and that nobody claimed yet.
    files: VecDeque<OwnedFd>,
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
            files: VecDeque::new(),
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

    /// The same with an open file, which goes with the first byte.
    pub async fn send_with(
        &mut self,
        message: &M,
        file: BorrowedFd<'_>,
    ) -> Result<(), ChannelError> {
        descriptors::send(self.socket.as_ref(), message, &[file]).await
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
            match self.read() {
                Ok(0) if self.decoder.buffer.is_empty() => return Ok(Ready::Ended),
                Ok(0) => return Err(FrameError::Cut.into()),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    return Ok(Ready::Nothing);
                }
                Err(error) if is_passing(&error) => {}
                Err(error) => return Err(error.into()),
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
            self.socket.readable().await?;
            // By the runtime, so that it learns when nothing is left.
            let count = {
                let (decoder, files) = (&mut self.decoder, &mut self.files);
                let socket: &UnixStream = self.socket.as_ref();
                socket.try_io(Interest::READABLE, || read(socket.as_fd(), decoder, files))
            };
            match count {
                Ok(0) if self.decoder.buffer.is_empty() => return Ok(None),
                Ok(0) => return Err(FrameError::Cut.into()),
                Ok(_) => {}
                Err(error) if is_passing(&error) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// The open file of the message that was received last, when the contract says that it has one. What
    /// a message without one brings is never claimed, and too much of it ends the channel.
    pub fn claim(&mut self) -> Option<OwnedFd> {
        self.files.pop_front()
    }

    fn read(&mut self) -> io::Result<usize> {
        let socket: &UnixStream = self.socket.as_ref();
        read(socket.as_fd(), &mut self.decoder, &mut self.files)
    }
}

fn is_passing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

/// Reads what is there. The kernel ends a reading behind the bytes that open files came with, so files
/// are in the order of their messages and never come after them.
fn read(
    socket: BorrowedFd<'_>,
    decoder: &mut Decoder,
    files: &mut VecDeque<OwnedFd>,
) -> io::Result<usize> {
    let mut bytes = [0; 8 * 1024];
    let (count, came) = descriptors::receive(socket, &mut bytes)?;
    if files.len() + came.len() > MAX_DESCRIPTORS {
        return Err(io::Error::other(
            "open files came that belong to no message",
        ));
    }
    files.extend(came);
    decoder.buffer.extend_from_slice(&bytes[..count]);
    Ok(count)
}
