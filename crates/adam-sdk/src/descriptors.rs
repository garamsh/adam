//! Frames that carry open files beside them, as the core and the launcher send with `StartPlugin`.

use std::collections::VecDeque;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use bytes::BytesMut;
use prost::Message;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::channel::ChannelError;
use crate::frame::{self, Decoder, FrameError};

/// Most open files with one frame.
pub const MAX_DESCRIPTORS: usize = 4;

/// Sends a message, and the open files with its first byte.
pub async fn send<M: Message>(
    socket: &UnixStream,
    message: &M,
    files: &[BorrowedFd<'_>],
) -> Result<(), ChannelError> {
    let mut buffer = BytesMut::new();
    frame::encode(message, &mut buffer)?;
    let mut sent = 0;
    while sent < buffer.len() {
        socket.writable().await?;
        let result = socket.try_io(Interest::WRITABLE, || {
            let mut space =
                [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_DESCRIPTORS))];
            let mut ancillary = SendAncillaryBuffer::new(&mut space);
            if sent == 0
                && !files.is_empty()
                && !ancillary.push(SendAncillaryMessage::ScmRights(files))
            {
                return Err(io::Error::other("too many open files for one frame"));
            }
            let flags = SendFlags::DONTWAIT | SendFlags::NOSIGNAL;
            sendmsg(
                socket,
                &[IoSlice::new(&buffer[sent..])],
                &mut ancillary,
                flags,
            )
            .map_err(io::Error::from)
        });
        match result {
            Ok(count) => sent += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Reads frames and the open files that came with them.
#[derive(Debug, Default)]
pub struct Reader {
    decoder: Decoder,
    files: VecDeque<OwnedFd>,
}

impl Reader {
    /// The next message, or `None` when the other side has ended. A call that is dropped before it
    /// ends loses nothing.
    pub async fn receive<M: Message + Default>(
        &mut self,
        socket: &UnixStream,
    ) -> Result<Option<M>, ChannelError> {
        loop {
            if let Some(message) = self.decoder.next_message()? {
                return Ok(Some(message));
            }
            socket.readable().await?;
            match socket.try_io(Interest::READABLE, || self.read(socket.as_fd())) {
                Ok(0) if self.decoder.buffer.is_empty() => return Ok(None),
                Ok(0) => return Err(FrameError::Cut.into()),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// The oldest open file that came and was not taken. The files come in the order of the
    /// messages they belong to.
    pub fn take_file(&mut self) -> Option<OwnedFd> {
        self.files.pop_front()
    }

    fn read(&mut self, socket: BorrowedFd<'_>) -> io::Result<usize> {
        let mut bytes = [0; 16 * 1024];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_DESCRIPTORS))];
        let mut ancillary = RecvAncillaryBuffer::new(&mut space);
        let got = recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut bytes)],
            &mut ancillary,
            RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
        )?;
        for message in ancillary.drain() {
            if let RecvAncillaryMessage::ScmRights(files) = message {
                self.files.extend(files);
            }
        }
        self.decoder.buffer.extend_from_slice(&bytes[..got.bytes]);
        Ok(got.bytes)
    }
}
