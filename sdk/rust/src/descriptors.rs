//! Frames that carry open files beside them.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};

use bytes::BytesMut;
use prost::Message;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

use crate::channel::ChannelError;
use crate::frame;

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
