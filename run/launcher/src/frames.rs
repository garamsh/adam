//! What goes over a socket of a launcher. A frame is four bytes of length, big-endian, and then
//! the message. Open files come with the first byte of theirs.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;

use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use tokio::io::Interest;
use tokio::net::UnixStream;

/// The most bytes of one message.
const MOST_FRAME: usize = 16 << 20;

/// The next frame and the files that came with it, `None` at the end of the connection.
pub async fn read(stream: &UnixStream) -> io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    read_at_most(stream, MOST_FRAME).await
}

/// As [`read`], for a message of `most` bytes at most.
pub(crate) async fn read_at_most(
    stream: &UnixStream,
    most: usize,
) -> io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut files = Vec::new();
    let mut header = [0; 4];
    if !fill(stream, &mut header, &mut files).await? {
        return Ok(None);
    }
    let length = u32::from_be_bytes(header) as usize;
    if length > most {
        return Err(io::Error::other(format!("a message of {length} bytes")));
    }
    // Grown as it comes, so that a length alone takes no memory.
    let mut body = Vec::new();
    let mut some = vec![0; length.min(64 << 10)];
    while body.len() < length {
        let next = some.len().min(length - body.len());
        let Some(next) = some.get_mut(..next) else {
            break;
        };
        if !fill(stream, next, &mut files).await? {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        body.extend_from_slice(next);
    }
    Ok(Some((body, files)))
}

/// Fills all of `into`, and no byte more, so that no file of the next frame comes along. `false`:
/// the connection ended before the first byte.
async fn fill(stream: &UnixStream, into: &mut [u8], files: &mut Vec<OwnedFd>) -> io::Result<bool> {
    let mut done = 0;
    while let Some(rest) = into.get_mut(done..).filter(|rest| !rest.is_empty()) {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || receive(stream, rest, files)) {
            Ok(0) if done == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => done += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn receive(stream: &UnixStream, into: &mut [u8], files: &mut Vec<OwnedFd>) -> io::Result<usize> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    // Without the flag a process that the launcher starts would have what came.
    let got = recvmsg(
        stream,
        &mut [IoSliceMut::new(into)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(came) = message {
            files.extend(came);
        }
    }
    if got.flags.contains(ReturnFlags::CTRUNC) || files.len() > 4 {
        return Err(io::Error::other("more open files than any message takes"));
    }
    Ok(got.bytes)
}

/// Writes `frame`, which has its length in front, and sends `files` with its first byte. Who
/// calls this sets how long it may take.
pub async fn write(stream: &UnixStream, frame: &[u8], files: &[OwnedFd]) -> io::Result<()> {
    let mut done = 0;
    while let Some(rest) = frame.get(done..).filter(|rest| !rest.is_empty()) {
        stream.writable().await?;
        let sent: &[OwnedFd] = if done == 0 { files } else { &[] };
        match stream.try_io(Interest::WRITABLE, || transmit(stream, rest, sent)) {
            Ok(count) => done += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn transmit(stream: &UnixStream, bytes: &[u8], files: &[OwnedFd]) -> io::Result<usize> {
    use std::os::fd::AsFd as _;
    let borrowed: Vec<_> = files.iter().map(|file| file.as_fd()).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !borrowed.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&borrowed)) {
        return Err(io::Error::other("too many open files for one message"));
    }
    Ok(sendmsg(
        stream,
        &[IoSlice::new(bytes)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?)
}
