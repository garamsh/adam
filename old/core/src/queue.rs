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
    /// In order with those, and never taken back. No state and no stream is written before it.
    Fence,
    /// In order with those, in its place among the states of this key: one that waits goes before it,
    /// and one that comes later after it.
    AmongStates(String),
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

    fn remove(&mut self, key: &str) -> Option<M> {
        let removed = self.values.remove(key)?;
        self.order.retain(|waiting| waiting != key);
        Some(removed)
    }

    /// The next whose key may go.
    fn take(&mut self, may_go: impl Fn(&str) -> bool) -> Option<M> {
        let next = self.order.iter().position(|key| may_go(key))?;
        let key = self.order.remove(next)?;
        self.values.remove(&key)
    }
}

/// An ordered message.
struct Ordered<M> {
    device: u64,
    fence: bool,
    /// The states of this key wait for it.
    among: Option<String>,
    message: M,
}

struct Stream<M> {
    waiting: VecDeque<M>,
    gap: u64,
}

/// The messages that wait for one plugin.
pub struct Queue<M> {
    control: Latest<M>,
    ordered: VecDeque<Ordered<M>>,
    /// How many of the ordered are fences.
    fences: usize,
    /// How many of the ordered the states of a key wait for.
    among: BTreeMap<String, usize>,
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
            fences: 0,
            among: BTreeMap::new(),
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
            Class::Ordered(device) => self.put_ordered(device, message),
            Class::Fence => {
                self.fences += 1;
                self.ordered.push_back(Ordered {
                    device: 0,
                    fence: true,
                    among: None,
                    message,
                });
            }
            Class::AmongStates(key) => {
                if let Some(state) = self.state.remove(&key) {
                    self.put_ordered(0, state);
                }
                *self.among.entry(key.clone()).or_default() += 1;
                self.ordered.push_back(Ordered {
                    device: 0,
                    fence: false,
                    among: Some(key),
                    message,
                });
            }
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

    fn put_ordered(&mut self, device: u64, message: M) {
        self.ordered.push_back(Ordered {
            device,
            fence: false,
            among: None,
            message,
        });
    }

    fn take_ordered(&mut self) -> Option<M> {
        let next = self.ordered.pop_front()?;
        self.fences -= usize::from(next.fence);
        self.went(next.among);
        Some(next.message)
    }

    /// An ordered message does not wait any more.
    fn went(&mut self, among: Option<String>) {
        if let Some(key) = among
            && let Some(waiting) = self.among.get_mut(&key)
        {
            *waiting -= 1;
            if *waiting == 0 {
                self.among.remove(&key);
            }
        }
    }

    /// Puts a state in the place of one of the same key that waits. Gives the message back when none does.
    pub fn replace_state(&mut self, key: &str, message: M) -> Result<M, M> {
        match self.state.values.get_mut(key) {
            Some(waiting) => Ok(std::mem::replace(waiting, message)),
            None => Err(message),
        }
    }

    /// Takes the state of this key back that was not written yet.
    pub fn take_back_state(&mut self, key: &str) -> Option<M> {
        self.state.remove(key)
    }

    fn take_state(&mut self) -> Option<M> {
        self.state.take(|key| !self.among.contains_key(key))
    }

    /// The next message to write. Control goes first and logs last. Between them the classes take
    /// turns, so that a run of actions does not hold back what a brain sees, but while a fence waits only
    /// the ordered ones go.
    pub fn take(&mut self) -> Option<Next<M>> {
        let plain = |message| Next { message, gap: 0 };
        if let Some(message) = self.control.take(|_| true) {
            return Some(plain(message));
        }
        if self.fences > 0 {
            return self.take_ordered().map(plain);
        }
        for step in 0..3 {
            let class = (self.turn + step) % 3;
            let next = match class {
                0 => self.take_ordered().map(plain),
                1 => self.take_state().map(plain),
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
            for message in stream.waiting {
                self.put_ordered(0, message);
            }
        }
        self.turn_of_streams.retain(|key| key != stream);
        self.state.remove(stream);
        self.put_ordered(0, message);
    }

    /// Takes back ordered messages that were not written yet, in order. `which` is given the number of
    /// the device too.
    pub fn take_back(&mut self, which: impl Fn(u64, &M) -> bool) -> Vec<M> {
        let (mut taken, mut gone) = (Vec::new(), Vec::new());
        let mut kept = VecDeque::with_capacity(self.ordered.len());
        for waiting in self.ordered.drain(..) {
            if !waiting.fence && which(waiting.device, &waiting.message) {
                gone.extend(waiting.among);
                taken.push(waiting.message);
            } else {
                kept.push_back(waiting);
            }
        }
        self.ordered = kept;
        for key in gone {
            self.went(Some(key));
        }
        taken
    }

    /// The ordered messages that wait.
    pub fn ordered(&self) -> impl Iterator<Item = &M> {
        self.ordered.iter().map(|waiting| &waiting.message)
    }

    /// Log messages dropped since the queue was made.
    pub fn dropped_logs(&self) -> u64 {
        self.dropped_logs
    }
}
