//! Frames that carry open files beside them, as the core and the launcher send with `StartPlugin`.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use bytes::BytesMut;
use prost::Message;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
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
    files: Vec<OwnedFd>,
    failed: bool,
}

impl Reader {
    /// The next message and the open files that came with it, or `None` when the other side has
    /// ended. A call that is dropped before it ends loses nothing. After an error the connection is of
    /// no more use, and every later call fails too.
    pub async fn receive<M: Message + Default>(
        &mut self,
        socket: &UnixStream,
    ) -> Result<Option<(M, Vec<OwnedFd>)>, ChannelError> {
        if self.failed {
            return Err(io::Error::other("the connection failed before").into());
        }
        let received = self.next(socket).await;
        if received.is_err() {
            self.failed = true;
            self.files.clear();
        }
        received
    }

    async fn next<M: Message + Default>(
        &mut self,
        socket: &UnixStream,
    ) -> Result<Option<(M, Vec<OwnedFd>)>, ChannelError> {
        loop {
            if let Some(message) = self.decoder.next_message()? {
                return Ok(Some((message, std::mem::take(&mut self.files))));
            }
            let missing = self.decoder.missing()?;
            socket.readable().await?;
            match socket.try_io(Interest::READABLE, || self.read(socket.as_fd(), missing)) {
                Ok(0) if self.decoder.buffer.is_empty() => return Ok(None),
                Ok(0) => return Err(FrameError::Cut.into()),
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Reads no further than the frame it is in, so that open files that come are this frame's.
    fn read(&mut self, socket: BorrowedFd<'_>, missing: usize) -> io::Result<usize> {
        let mut bytes = [0; 16 * 1024];
        let most = missing.min(bytes.len());
        let (count, files) = receive(socket, &mut bytes[..most])?;
        if !files.is_empty() && !self.decoder.buffer.is_empty() {
            return Err(io::Error::other("open files came inside a frame"));
        }
        self.files.extend(files);
        self.decoder.buffer.extend_from_slice(&bytes[..count]);
        Ok(count)
    }
}

/// Reads what is there, and the open files that came with it, without waiting.
pub(crate) fn receive(
    socket: BorrowedFd<'_>,
    bytes: &mut [u8],
) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_DESCRIPTORS))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let got = recvmsg(
        socket,
        &mut [IoSliceMut::new(bytes)],
        &mut ancillary,
        RecvFlags::DONTWAIT | RecvFlags::CMSG_CLOEXEC,
    )?;
    let mut files = Vec::new();
    for message in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(some) = message {
            files.extend(some);
        }
    }
    // The space holds one more than it is made for, to be aligned.
    if got.flags.contains(ReturnFlags::CTRUNC) || files.len() > MAX_DESCRIPTORS {
        return Err(io::Error::other(
            "open files were lost on the way: too many came, or this process has no room",
        ));
    }
    Ok((got.bytes, files))
}
