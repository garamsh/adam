//! A way between two sides on one machine: a stream for the words, and a second one on which the urgent words
//! go, so that they pass what waits. On each, four bytes of length, the large end first, and one word.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::Duration;

use adam_link::word::Word as W;
use adam_link::{Message, Word};

/// No word is longer than this.
const LARGEST: usize = 1 << 20;

/// Which of the two streams.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lane {
    /// Before everything that waits.
    Urgent,
    /// In order.
    Sure,
}

/// A word as it came.
#[derive(Debug)]
pub struct Heard {
    /// On which stream.
    pub lane: Lane,
    /// None: a word that this side does not know.
    pub word: Option<W>,
    /// How many bytes it had.
    pub bytes: usize,
}

/// The other side closed the way.
#[derive(Debug, PartialEq, Eq)]
pub struct Closed;

/// One end of a way.
pub struct Way {
    sure: UnixStream,
    urgent: UnixStream,
    heard: Receiver<Heard>,
}

impl Way {
    /// Takes the two streams and begins to read them.
    pub fn new(sure: UnixStream, urgent: UnixStream) -> io::Result<Self> {
        let (to, heard) = channel();
        read(sure.try_clone()?, Lane::Sure, to.clone());
        read(urgent.try_clone()?, Lane::Urgent, to);
        Ok(Self {
            sure,
            urgent,
            heard,
        })
    }

    /// Sends a word.
    pub fn send(&mut self, lane: Lane, word: W) -> io::Result<()> {
        self.send_bytes(lane, &Word { word: Some(word) }.encode_to_vec())
    }

    /// Sends bytes as one word, whatever they are.
    pub fn send_bytes(&mut self, lane: Lane, bytes: &[u8]) -> io::Result<()> {
        let stream = match lane {
            Lane::Urgent => &mut self.urgent,
            Lane::Sure => &mut self.sure,
        };
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let mut frame = length.to_be_bytes().to_vec();
        frame.extend_from_slice(bytes);
        stream.write_all(&frame)
    }

    /// The next word, or none within this time.
    pub fn receive(&mut self, patience: Duration) -> Result<Option<Heard>, Closed> {
        match self.heard.recv_timeout(patience) {
            Ok(heard) => Ok(Some(heard)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(RecvTimeoutError::Disconnected) => Err(Closed),
        }
    }
}

impl Drop for Way {
    fn drop(&mut self) {
        // The threads that read hold the streams too, so they are shut and not only closed.
        for stream in [&self.sure, &self.urgent] {
            let _gone = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// Ends when the stream does, or on what is no word.
fn read(mut stream: UnixStream, lane: Lane, to: Sender<Heard>) {
    thread::spawn(move || {
        let mut one = || -> io::Result<Heard> {
            let mut length = [0; 4];
            stream.read_exact(&mut length)?;
            let length = u32::from_be_bytes(length) as usize;
            if length > LARGEST {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let mut bytes = vec![0; length];
            stream.read_exact(&mut bytes)?;
            let word = Word::decode(bytes.as_slice()).map_err(io::Error::other)?;
            Ok(Heard {
                lane,
                word: word.word,
                bytes: length,
            })
        };
        while let Ok(heard) = one() {
            if to.send(heard).is_err() {
                return;
            }
        }
    });
}
