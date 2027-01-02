//! Open files that go with a frame.

use std::error::Error;
use std::io::{IoSlice, Read, Write};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::net::UnixStream as StdUnixStream;

use adam_contract::launcher::v1beta1::{CoreToLauncher, List, core_to_launcher};
use adam_sdk_old::descriptors::{self, MAX_DESCRIPTORS, Reader};
use rustix::io::{FdFlags, fcntl_getfd};
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use tokio::net::UnixStream;

#[tokio::test]
async fn open_files_arrive_with_their_message_and_in_its_order() -> Result<(), Box<dyn Error>> {
    let (one, two) = UnixStream::pair()?;
    let mut ours = Vec::new();
    // By the message they go with.
    let words = [vec!["main", "halt"], vec![], vec!["other"]];
    for (id, some) in (1..).zip(&words) {
        let mut theirs = Vec::new();
        for word in some {
            let (their, our) = StdUnixStream::pair()?;
            theirs.push(their);
            ours.push((our, *word));
        }
        let message = CoreToLauncher {
            id,
            request: Some(core_to_launcher::Request::List(List {})),
        };
        let files: Vec<BorrowedFd<'_>> = theirs.iter().map(AsFd::as_fd).collect();
        descriptors::send(&one, &message, &files).await?;
    }
    drop(one);

    let mut reader = Reader::default();
    for (id, some) in (1..).zip(&words) {
        let next = reader.receive::<CoreToLauncher>(&two).await?;
        let (message, files) = next.ok_or("no message")?;
        assert_eq!(message.id, id);
        assert_eq!(files.len(), some.len());
        for (file, word) in files.into_iter().zip(some) {
            // A child process would inherit it otherwise.
            assert!(fcntl_getfd(&file)?.contains(FdFlags::CLOEXEC));
            StdUnixStream::from(file).write_all(word.as_bytes())?;
        }
    }
    assert!(reader.receive::<CoreToLauncher>(&two).await?.is_none());
    for (mut our, word) in ours {
        let mut got = String::new();
        our.read_to_string(&mut got)?;
        assert_eq!(got, word);
    }
    Ok(())
}

/// Sends bytes and this many open files, of which it keeps only the other end.
fn send(to: &StdUnixStream, bytes: &[u8], files: usize) -> Result<StdUnixStream, Box<dyn Error>> {
    let (theirs, ours) = StdUnixStream::pair()?;
    let files = vec![theirs.as_fd(); files];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_DESCRIPTORS + 3))];
    let mut ancillary = SendAncillaryBuffer::new(&mut space);
    assert!(ancillary.push(SendAncillaryMessage::ScmRights(&files)));
    let sent = sendmsg(
        to,
        &[IoSlice::new(bytes)],
        &mut ancillary,
        SendFlags::empty(),
    )?;
    assert_eq!(sent, bytes.len());
    Ok(ours)
}

#[tokio::test]
async fn open_files_that_do_not_fit_end_the_connection() -> Result<(), Box<dyn Error>> {
    let frame = [0, 0, 0, 2, 0x08, 0x01];
    // How much of the frame goes ahead of the open files, how many they are, and whether that fails.
    for (before, count, fails) in [
        (0, MAX_DESCRIPTORS, false),
        (0, MAX_DESCRIPTORS + 1, true),
        (0, MAX_DESCRIPTORS + 3, true),
        (4, 1, true),
    ] {
        let (mut one, two) = StdUnixStream::pair()?;
        two.set_nonblocking(true)?;
        let two = UnixStream::from_std(two)?;
        one.write_all(&frame[..before])?;
        let mut ours = send(&one, &frame[before..], count)?;
        one.write_all(&frame)?;

        let mut reader = Reader::default();
        let first = reader.receive::<CoreToLauncher>(&two).await;
        if !fails {
            assert_eq!(first?.map(|(_, files)| files.len()), Some(count));
            continue;
        }
        let error = first.err().ok_or("open files were lost in silence")?;
        assert!(error.to_string().contains("open files"), "{error}");
        // The end of the stream says that none of them is still open here.
        ours.set_nonblocking(true)?;
        assert_eq!(ours.read(&mut [0])?, 0);
        let later = reader.receive::<CoreToLauncher>(&two).await.err();
        let later = later.ok_or("the connection goes on after an error")?;
        assert!(later.to_string().contains("failed before"), "{later}");
    }
    Ok(())
}
