//! Open files that this process has no room for. Alone in its file, since the limit is the process's.

use std::error::Error;
use std::fs::File;
use std::io::{IoSlice, Read};
use std::mem::MaybeUninit;
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream as StdUnixStream;

use adam_contract::launcher::v1beta1::CoreToLauncher;
use adam_sdk_old::descriptors::Reader;
use rustix::io::Errno;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
use tokio::net::UnixStream;

#[tokio::test]
async fn open_files_without_room_end_the_connection() -> Result<(), Box<dyn Error>> {
    let limit = getrlimit(Resource::Nofile);
    let low = Rlimit {
        current: Some(64),
        ..limit
    };
    setrlimit(Resource::Nofile, low)?;
    // How many of the two open files have room.
    for room in 0..=2 {
        let (one, two) = UnixStream::pair()?;
        let (theirs, mut ours) = StdUnixStream::pair()?;
        let files = [theirs.as_fd(), theirs.as_fd()];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        assert!(ancillary.push(SendAncillaryMessage::ScmRights(&files)));
        let frame = [0, 0, 0, 2, 0x08, 0x01];
        sendmsg(
            &one,
            &[IoSlice::new(&frame)],
            &mut ancillary,
            SendFlags::empty(),
        )?;
        drop(theirs);

        let mut taken = Vec::new();
        let full = loop {
            match File::open("/dev/null") {
                Ok(file) => taken.push(file),
                Err(error) => break error,
            }
        };
        assert_eq!(full.raw_os_error(), Some(Errno::MFILE.raw_os_error()));
        taken.truncate(taken.len() - room);

        let got = Reader::default().receive::<CoreToLauncher>(&two).await;
        drop(taken);
        if room == 2 {
            assert_eq!(got?.map(|(_, files)| files.len()), Some(2));
            continue;
        }
        let error = got.err().ok_or("open files were lost in silence")?;
        assert!(error.to_string().contains("open files"), "{error}");
        // The end of the stream says that none of them is still open here.
        ours.set_nonblocking(true)?;
        assert_eq!(ours.read(&mut [0])?, 0);
    }
    Ok(())
}
