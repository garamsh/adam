//! The side of the launcher that the core connects to (`adam.launcher.v1beta2`): the frames, and
//! the files that go beside them.

use std::io::{self, IoSlice, IoSliceMut, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

use adam_contract::launcher::v1beta2 as wire;
use prost::Message as _;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use wire::core_to_launcher::Request;
use wire::launcher_to_core::Message as Told;

/// The next request of the core, and the files that came with it.
///
/// # Errors
///
/// When the core is gone or sent what is no request.
pub fn next(core: &mut UnixStream) -> io::Result<(u64, Request, Vec<OwnedFd>)> {
    let mut length = [0; 4];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = RecvAncillaryBuffer::new(&mut space);
    let mut into = [IoSliceMut::new(&mut length)];
    let got = recvmsg(&*core, &mut into, &mut beside, RecvFlags::CMSG_CLOEXEC)?;
    if got.bytes == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    core.read_exact(&mut length[got.bytes..])?;
    let files = beside.drain().flat_map(|one| match one {
        RecvAncillaryMessage::ScmRights(files) => files.collect(),
        _ => Vec::new(),
    });
    let files = files.collect();
    let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
    core.read_exact(&mut bytes)?;
    let asked = wire::CoreToLauncher::decode(bytes.as_slice()).map_err(io::Error::other)?;
    let request = asked.request.ok_or(io::ErrorKind::InvalidData)?;
    Ok((asked.id, request, files))
}

/// Tells the core `told` in answer to the request `id`, or by itself with 0. `file` goes beside it:
/// the lock of a unit that may act on this machine.
///
/// # Errors
///
/// When the core takes it no more.
pub fn tell(
    mut core: &UnixStream,
    id: u64,
    told: Told,
    file: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    let message = wire::LauncherToCore {
        id,
        message: Some(told),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    let frame = [&length.to_be_bytes()[..], &bytes].concat();
    let Some(file) = file else {
        return core.write_all(&frame);
    };
    let files = [file];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut beside = SendAncillaryBuffer::new(&mut space);
    beside.push(SendAncillaryMessage::ScmRights(&files));
    let all = [IoSlice::new(&frame)];
    let sent = sendmsg(core, &all, &mut beside, SendFlags::NOSIGNAL)?;
    core.write_all(&frame[sent..])
}
