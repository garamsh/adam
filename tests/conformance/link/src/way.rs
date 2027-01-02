//! A way between two sides on one machine: a stream for the words, and a second one on which the urgent words
//! go, so that they pass what waits. On each, four bytes of length, the large end first, and one word.

use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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
    /// Takes nothing from the stream of the sure words while it is set.
    deaf: Arc<AtomicBool>,
    /// Where the words of each lane wait to be written, when sending does not wait for the other side.
    queued: Option<[Sender<Vec<u8>>; 2]>,
}

impl Way {
    /// Takes the two streams and begins to read them.
    pub fn new(sure: UnixStream, urgent: UnixStream) -> io::Result<Self> {
        let (to, heard) = channel();
        let deaf = Arc::new(AtomicBool::new(false));
        read(sure.try_clone()?, Lane::Sure, to.clone(), deaf.clone());
        read(urgent.try_clone()?, Lane::Urgent, to, Arc::default());
        Ok(Self {
            sure,
            urgent,
            heard,
            deaf,
            queued: None,
        })
    }

    /// From here on, sending does not wait for the other side to read.
    pub fn never_wait(&mut self) -> io::Result<()> {
        let sure = write(self.sure.try_clone()?);
        let urgent = write(self.urgent.try_clone()?);
        self.queued = Some([sure, urgent]);
        Ok(())
    }

    /// Stops or goes on reading the sure words. One that was on its way when it stopped still comes.
    pub fn read_sure(&self, read: bool) {
        self.deaf.store(!read, Ordering::Relaxed);
    }

    /// Bytes of sure words that have come and were not taken.
    pub fn unread(&self) -> io::Result<u64> {
        rustix::io::ioctl_fionread(&self.sure).map_err(io::Error::from)
    }

    /// Sends a word.
    pub fn send(&mut self, lane: Lane, word: W) -> io::Result<()> {
        self.send_bytes(lane, &Word { word: Some(word) }.encode_to_vec())
    }

    /// Sends bytes as one word, whatever they are.
    pub fn send_bytes(&mut self, lane: Lane, bytes: &[u8]) -> io::Result<()> {
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let mut frame = length.to_be_bytes().to_vec();
        frame.extend_from_slice(bytes);
        if let Some([sure, urgent]) = &self.queued {
            let queue = match lane {
                Lane::Urgent => urgent,
                Lane::Sure => sure,
            };
            return queue
                .send(frame)
                .map_err(|_| io::ErrorKind::BrokenPipe.into());
        }
        match lane {
            Lane::Urgent => self.urgent.write_all(&frame),
            Lane::Sure => self.sure.write_all(&frame),
        }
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

/// Writes what is queued, until the stream ends.
fn write(mut stream: UnixStream) -> Sender<Vec<u8>> {
    let (to, queued) = channel::<Vec<u8>>();
    thread::spawn(move || {
        for frame in queued {
            if stream.write_all(&frame).is_err() {
                return;
            }
        }
    });
    to
}

/// Ends when the stream does, or on what is no word.
fn read(mut stream: UnixStream, lane: Lane, to: Sender<Heard>, deaf: Arc<AtomicBool>) {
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
        loop {
            while deaf.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(5));
            }
            let Ok(heard) = one() else { return };
            if to.send(heard).is_err() {
                return;
            }
        }
    });
}
