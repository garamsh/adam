//! The way over Unix sockets: one for the words in their order, and a second one for the urgent ones, `Stop` and
//! `Stopped`. On a socket a word is four bytes of length, the large end first, and the word.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::thread;

use adam_core_decide::LinkId;
use adam_link::{Message as _, Word};

use super::queue::{Inbox, Input, Of, Outbox, Said, is_stop};

/// The part's ends of a socket way, to be handed to that part alone.
pub struct PartSockets {
    /// For the words in their order.
    pub sure: UnixStream,
    /// For `Stop` and `Stopped`.
    pub urgent: UnixStream,
}

/// Writes one word as it goes over a socket.
///
/// # Errors
///
/// When the socket takes it not.
pub fn write_word(to: &mut impl Write, word: &Word) -> io::Result<()> {
    let bytes = word.encode_to_vec();
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(&bytes);
    to.write_all(&frame)
}

/// Reads one word of at most `most` bytes.
///
/// # Errors
///
/// When the socket ends, or what comes is larger or is no word.
pub fn read_word(from: &mut impl Read, most: usize) -> io::Result<Word> {
    Ok(read_frame(from, most)?.1)
}

/// The next word with the bytes that it came as.
fn read_frame(from: &mut impl Read, most: usize) -> io::Result<(Vec<u8>, Word)> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > most {
        return Err(io::Error::other("a word is larger than is taken"));
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    let word = Word::decode(bytes.as_slice()).map_err(io::Error::other)?;
    Ok((bytes, word))
}

/// Makes a socket way to the part that has this number, and starts what reads and writes the core's ends.
pub(super) fn attach(
    link: LinkId,
    most: usize,
    inbox: &Arc<Inbox>,
    out: &Arc<Outbox>,
) -> io::Result<PartSockets> {
    let (sure, part_sure) = UnixStream::pair()?;
    let (urgent, part_urgent) = UnixStream::pair()?;
    for (socket, is_urgent) in [(sure, false), (urgent, true)] {
        out.shut_with(socket.try_clone()?);
        let mut reader = socket.try_clone()?;
        let inbox_of_reader = inbox.clone();
        thread::Builder::new().spawn(move || {
            let end = loop {
                match read_frame(&mut reader, most) {
                    // Only a stop may pass what waits.
                    Ok((_, word)) if is_urgent && !is_stop(&word) => break None,
                    Ok((bytes, _)) => {
                        inbox_of_reader.put_word(is_urgent, link, Said::Bytes(bytes));
                    }
                    Err(error) => break Some(error.kind()),
                }
            };
            // The urgent socket's end says nothing of what still waits on the other, which is read to its own.
            if !(is_urgent && end == Some(io::ErrorKind::UnexpectedEof)) {
                inbox_of_reader.put(false, Input::Closed { link });
            }
        })?;
        let mut writer = socket;
        let (inbox, out) = (inbox.clone(), out.clone());
        thread::Builder::new().spawn(move || {
            let of = match is_urgent {
                true => Of::Urgent,
                false => Of::Others,
            };
            while let Some(word) = out.take(of, None) {
                if write_word(&mut writer, &word).is_err() {
                    inbox.put(false, Input::Closed { link });
                    break;
                }
            }
        })?;
    }
    Ok(PartSockets {
        sure: part_sure,
        urgent: part_urgent,
    })
}
