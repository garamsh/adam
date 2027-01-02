//! What waits on the way to the core and on the way from it. What is urgent is taken first on both.

use std::collections::VecDeque;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use adam_core_decide::{Core, Lane, LinkId, Part};
use adam_link::Word;
use adam_link::word::Word as W;

/// Most words of one way that wait for the core. Who has more waits until the core has taken one.
const MOST_WAITING_IN: usize = 64;
/// Most words that wait for a part and may not be dropped. A part that lets more gather does not read.
const MOST_WAITING_OUT: usize = 4096;
/// Most words that wait for a part and may be dropped, of each sort.
const MOST_DROPPABLE: usize = 256;

/// A panic ends the program, so what a lock guards is whole.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the word goes before all that wait.
pub(super) fn is_stop(word: &Word) -> bool {
    matches!(word.word, Some(W::Stop(_) | W::Stopped(_)))
}

/// Something for the loop to do.
pub(super) enum Input {
    Open {
        link: LinkId,
        part: Part,
        out: Arc<Outbox>,
    },
    Heard {
        link: LinkId,
        word: Word,
    },
    Closed {
        link: LinkId,
    },
    Call(Box<dyn FnOnce(&mut Core) + Send>),
    End,
}

#[derive(Default)]
struct Waiting {
    urgent: VecDeque<Input>,
    other: VecDeque<Input>,
}

/// What waits for the loop.
#[derive(Default)]
pub(super) struct Inbox {
    waiting: Mutex<Waiting>,
    come: Condvar,
    taken: Condvar,
}

impl Inbox {
    pub(super) fn put(&self, urgent: bool, input: Input) {
        let mut waiting = locked(&self.waiting);
        let lane = match urgent {
            true => &mut waiting.urgent,
            false => &mut waiting.other,
        };
        lane.push_back(input);
        self.come.notify_one();
    }

    /// Puts a word of a way, and waits as long as too many of the same way wait already.
    pub(super) fn put_word(&self, urgent: bool, link: LinkId, word: Word) {
        let of_link =
            |input: &&Input| matches!(input, Input::Heard { link: of, .. } if *of == link);
        let mut waiting = locked(&self.waiting);
        loop {
            let lane = match urgent {
                true => &waiting.urgent,
                false => &waiting.other,
            };
            if lane.iter().filter(of_link).count() < MOST_WAITING_IN {
                break;
            }
            waiting = self
                .taken
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let lane = match urgent {
            true => &mut waiting.urgent,
            false => &mut waiting.other,
        };
        lane.push_back(Input::Heard { link, word });
        self.come.notify_one();
    }

    /// The next thing to do, what is urgent first. None: nothing came until then.
    pub(super) fn take(&self, until: Instant) -> Option<Input> {
        let mut waiting = locked(&self.waiting);
        loop {
            let next = match waiting.urgent.pop_front() {
                Some(urgent) => Some(urgent),
                None => waiting.other.pop_front(),
            };
            if next.is_some() {
                self.taken.notify_all();
                return next;
            }
            let left = until.checked_duration_since(Instant::now())?;
            waiting = self
                .come
                .wait_timeout(waiting, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

#[derive(Default)]
struct Lanes {
    urgent: VecDeque<Word>,
    sure: VecDeque<Word>,
    newest: VecDeque<Word>,
    bounded: VecDeque<Word>,
    log: VecDeque<Word>,
    closed: bool,
}

/// Which words a newer one takes the place of.
fn stream_of(word: &Word) -> Option<(u32, u32)> {
    match &word.word {
        Some(W::Event(event)) => Some((event.device, event.stream)),
        Some(W::Alive(_)) => Some((0, 0)),
        _ => None,
    }
}

/// What waits to go to one part.
#[derive(Default)]
pub(super) struct Outbox {
    lanes: Mutex<Lanes>,
    come: Condvar,
    /// The sockets of the way, if it has any.
    sockets: Mutex<Vec<UnixStream>>,
}

/// Which lanes a reader takes from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Of {
    Urgent,
    /// All but the urgent one, which has a way of its own.
    Others,
    All,
}

impl Outbox {
    /// Lays words down to go. False: the part lets too much gather, and its way is to be closed.
    pub(super) fn put(&self, lane: Lane, words: Vec<Word>) -> bool {
        let mut lanes = locked(&self.lanes);
        if lanes.closed {
            return true;
        }
        let fits = match lane {
            Lane::Urgent => {
                lanes.urgent.extend(words);
                lanes.urgent.len() <= MOST_WAITING_OUT
            }
            Lane::Sure => {
                lanes.sure.extend(words);
                lanes.sure.len() <= MOST_WAITING_OUT
            }
            Lane::Newest => {
                // An event in several words takes the place of the whole one before.
                if let Some(stream) = words.first().and_then(stream_of) {
                    lanes.newest.retain(|old| stream_of(old) != Some(stream));
                }
                lanes.newest.extend(words);
                lanes.newest.len() <= MOST_WAITING_OUT
            }
            Lane::Bounded | Lane::Log => {
                let queue = match lane {
                    Lane::Log => &mut lanes.log,
                    _ => &mut lanes.bounded,
                };
                if queue.len() + words.len() <= MOST_DROPPABLE {
                    queue.extend(words);
                }
                true
            }
        };
        self.come.notify_all();
        fits
    }

    /// Has this socket ended with the way, so that no thread stays in a read or a write of it.
    pub(super) fn shut_with(&self, socket: UnixStream) {
        locked(&self.sockets).push(socket);
    }

    /// Nothing more goes. What waits is dropped, and the part sees its sockets end.
    pub(super) fn close(&self) {
        for socket in locked(&self.sockets).drain(..) {
            // One that the part has ended already cannot be ended again.
            let _ = socket.shutdown(Shutdown::Both);
        }
        *locked(&self.lanes) = Lanes {
            closed: true,
            ..Lanes::default()
        };
        self.come.notify_all();
    }

    /// The next word of these lanes. None: none came until then, or the way is closed.
    pub(super) fn take(&self, of: Of, until: Option<Instant>) -> Option<Word> {
        let mut lanes = locked(&self.lanes);
        loop {
            let Lanes {
                urgent,
                sure,
                newest,
                bounded,
                log,
                closed,
            } = &mut *lanes;
            let next = (of != Of::Others)
                .then(|| urgent.pop_front())
                .flatten()
                .or_else(|| {
                    (of != Of::Urgent)
                        .then(|| {
                            sure.pop_front()
                                .or_else(|| newest.pop_front())
                                .or_else(|| bounded.pop_front())
                                .or_else(|| log.pop_front())
                        })
                        .flatten()
                });
            if next.is_some() || *closed {
                return next;
            }
            lanes = match until {
                Some(until) => {
                    let left = until.checked_duration_since(Instant::now())?;
                    self.come
                        .wait_timeout(lanes, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .come
                    .wait(lanes)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

/// The part's end of the way inside one program.
pub struct Local {
    pub(super) link: LinkId,
    pub(super) inbox: Arc<Inbox>,
    pub(super) out: Arc<Outbox>,
}

impl Local {
    /// Says a word to the core. It waits as long as the core has too many of this part's to take.
    pub fn say(&self, word: Word) {
        let urgent = is_stop(&word);
        self.inbox.put_word(urgent, self.link, word);
    }

    /// The next word from the core, what is urgent first. None: none came within this time, or the way is closed.
    #[must_use]
    pub fn hear(&self, within: Duration) -> Option<Word> {
        self.out.take(Of::All, Some(Instant::now() + within))
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        self.inbox.put(false, Input::Closed { link: self.link });
    }
}

#[cfg(test)]
mod tests {
    use adam_link::{Alive, Event, Stop};

    use super::*;

    fn word(word: W) -> Word {
        Word { word: Some(word) }
    }

    fn event(stream: u32, sequence: u64) -> Word {
        word(W::Event(Event {
            stream,
            sequence,
            ..Event::default()
        }))
    }

    fn alive(now_us: u64) -> Word {
        word(W::Alive(Alive { now_us }))
    }

    fn all_of(out: &Outbox, of: Of) -> Vec<Word> {
        std::iter::from_fn(|| out.take(of, Some(Instant::now()))).collect()
    }

    #[test]
    fn an_urgent_word_goes_before_all_that_wait_to_a_part() {
        let out = Outbox::default();
        let stop = word(W::Stop(Stop::default()));
        assert!(out.put(Lane::Sure, vec![alive(1), alive(2)]));
        assert!(out.put(Lane::Urgent, vec![stop.clone()]));
        assert_eq!(all_of(&out, Of::All), [stop, alive(1), alive(2)]);
    }

    #[test]
    fn an_urgent_word_goes_before_all_that_wait_for_the_core() {
        let inbox = Inbox::default();
        inbox.put_word(false, 1, alive(1));
        inbox.put_word(true, 1, alive(2));
        let order: Vec<Word> = std::iter::from_fn(|| inbox.take(Instant::now()))
            .filter_map(|input| match input {
                Input::Heard { word, .. } => Some(word),
                _ => None,
            })
            .collect();
        assert_eq!(order, [alive(2), alive(1)]);
    }

    #[test]
    fn a_newer_state_takes_the_place_of_the_one_of_its_stream() {
        let out = Outbox::default();
        for one in [event(1, 1), event(2, 1), event(1, 2)] {
            assert!(out.put(Lane::Newest, vec![one]));
        }
        assert_eq!(all_of(&out, Of::All), [event(2, 1), event(1, 2)]);
    }

    #[test]
    fn what_may_be_dropped_is_dropped_and_what_may_not_ends_the_way() {
        let out = Outbox::default();
        for number in 0..=MOST_WAITING_OUT {
            let fits = out.put(Lane::Sure, vec![alive(number as u64)]);
            assert_eq!(fits, number < MOST_WAITING_OUT, "{number}");
            assert!(out.put(Lane::Log, vec![alive(number as u64)]));
        }
        assert_eq!(
            all_of(&out, Of::All).len(),
            MOST_WAITING_OUT + 1 + MOST_DROPPABLE
        );
    }
}
