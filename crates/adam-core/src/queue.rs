//! What waits to be written to one plugin, by delivery class (`docs/architecture/core.md`).
//!
//! Nothing here blocks: the core puts a message in and goes on, and the plugin's writer takes the
//! next one when the socket has room. Halt and release are not here: they have a socket of their own.

use std::collections::{BTreeMap, VecDeque};

/// Most messages of one stream that wait.
pub const STREAM_DEPTH: usize = 256;

/// Most log messages that wait.
pub const LOG_DEPTH: usize = 1024;

/// How a message may be treated while the reader is slow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Class {
    /// Goes first. Only the latest for each key waits.
    Control(String),
    /// In order, never dropped. The device's number, so that they can be taken back.
    Ordered(u64),
    /// Only the latest value of each key waits.
    State(String),
    /// In order. The oldest of a key are dropped beyond [`STREAM_DEPTH`], and the gap is told.
    Stream(String),
    /// Dropped first, and counted.
    Log,
}

/// A message to write.
#[derive(Debug, PartialEq, Eq)]
pub struct Next<M> {
    /// The message.
    pub message: M,
    /// Messages of its stream that were dropped before it.
    pub gap: u64,
}

struct Latest<M> {
    order: VecDeque<String>,
    values: BTreeMap<String, M>,
}

impl<M> Default for Latest<M> {
    fn default() -> Self {
        Self {
            order: VecDeque::new(),
            values: BTreeMap::new(),
        }
    }
}

impl<M> Latest<M> {
    /// A key keeps its place in the order when its value changes.
    fn put(&mut self, key: String, message: M) {
        if self.values.insert(key.clone(), message).is_none() {
            self.order.push_back(key);
        }
    }

    fn remove(&mut self, key: &str) {
        if self.values.remove(key).is_some() {
            self.order.retain(|waiting| waiting != key);
        }
    }

    fn take(&mut self) -> Option<M> {
        let key = self.order.pop_front()?;
        self.values.remove(&key)
    }
}

struct Stream<M> {
    waiting: VecDeque<M>,
    gap: u64,
}

/// The messages that wait for one plugin.
pub struct Queue<M> {
    control: Latest<M>,
    ordered: VecDeque<(u64, M)>,
    state: Latest<M>,
    streams: BTreeMap<String, Stream<M>>,
    /// The streams that have something, each once, the next in front.
    turn_of_streams: VecDeque<String>,
    log: VecDeque<M>,
    dropped_logs: u64,
    /// Which of the three middle classes is looked at first.
    turn: usize,
}

impl<M> Default for Queue<M> {
    fn default() -> Self {
        Self {
            control: Latest::default(),
            ordered: VecDeque::new(),
            state: Latest::default(),
            streams: BTreeMap::new(),
            turn_of_streams: VecDeque::new(),
            log: VecDeque::new(),
            dropped_logs: 0,
            turn: 0,
        }
    }
}

impl<M> Queue<M> {
    /// Takes a message.
    pub fn put(&mut self, class: Class, message: M) {
        match class {
            Class::Control(key) => self.control.put(key, message),
            Class::Ordered(device) => self.ordered.push_back((device, message)),
            Class::State(key) => self.state.put(key, message),
            Class::Stream(key) => {
                let stream = self.streams.entry(key.clone()).or_insert_with(|| Stream {
                    waiting: VecDeque::new(),
                    gap: 0,
                });
                if stream.waiting.is_empty() {
                    self.turn_of_streams.push_back(key);
                }
                stream.waiting.push_back(message);
                if stream.waiting.len() > STREAM_DEPTH {
                    stream.waiting.pop_front();
                    stream.gap += 1;
                }
            }
            Class::Log => {
                if self.log.len() < LOG_DEPTH {
                    self.log.push_back(message);
                } else {
                    self.dropped_logs += 1;
                }
            }
        }
    }

    /// The next message to write. Control goes first and logs last. Between them the classes take
    /// turns, so that a run of actions does not hold back what a brain sees.
    pub fn take(&mut self) -> Option<Next<M>> {
        let plain = |message| Next { message, gap: 0 };
        if let Some(message) = self.control.take() {
            return Some(plain(message));
        }
        for step in 0..3 {
            let class = (self.turn + step) % 3;
            let next = match class {
                0 => self.ordered.pop_front().map(|(_, message)| plain(message)),
                1 => self.state.take().map(plain),
                _ => self.take_of_streams(),
            };
            if next.is_some() {
                self.turn = (class + 1) % 3;
                return next;
            }
        }
        self.log.pop_front().map(plain)
    }

    fn take_of_streams(&mut self) -> Option<Next<M>> {
        let key = self.turn_of_streams.pop_front()?;
        let stream = self.streams.get_mut(&key)?;
        let message = stream.waiting.pop_front()?;
        let gap = std::mem::take(&mut stream.gap);
        if !stream.waiting.is_empty() {
            self.turn_of_streams.push_back(key);
        }
        Some(Next { message, gap })
    }

    /// Puts an ordered message behind what still waits of a stream, which is over. A state of the
    /// same key is over with it, and does not come after.
    pub fn put_after(&mut self, stream: &str, message: M) {
        if let Some(stream) = self.streams.remove(stream) {
            let waiting = stream.waiting.into_iter().map(|message| (0, message));
            self.ordered.extend(waiting);
        }
        self.turn_of_streams.retain(|key| key != stream);
        self.state.remove(stream);
        self.ordered.push_back((0, message));
    }

    /// Takes back ordered messages that were not written yet, in order. `which` is given the number of
    /// the device too.
    pub fn take_back(&mut self, which: impl Fn(u64, &M) -> bool) -> Vec<M> {
        let mut taken = Vec::new();
        let mut kept = VecDeque::with_capacity(self.ordered.len());
        for (device, message) in self.ordered.drain(..) {
            if which(device, &message) {
                taken.push(message);
            } else {
                kept.push_back((device, message));
            }
        }
        self.ordered = kept;
        taken
    }

    /// Log messages dropped since the queue was made.
    pub fn dropped_logs(&self) -> u64 {
        self.dropped_logs
    }
}
