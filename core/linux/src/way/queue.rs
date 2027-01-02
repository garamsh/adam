//! What waits on the way to the core and on the way from it. What is urgent is taken first on both.

use std::collections::{BTreeMap, VecDeque};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use adam_core_decide::{Core, Kind, Lane, LinkId, NotTaken, Part, Taken, Ticket};
use adam_link::word::Word as W;
use adam_link::{Message as _, Word};
use tokio::sync::oneshot;

use crate::store::{Found, Keep};

/// Most words of one way that wait for the core. Who has more waits until the core has taken one.
const MOST_WAITING_IN: usize = 64;
/// Most words that wait for a part and may not be dropped. A part that lets more gather does not read.
const MOST_WAITING_OUT: usize = 4096;
/// Most words that wait for a part and may be dropped, of each sort.
const MOST_DROPPABLE: usize = 256;
/// Most bytes of the words of one way that wait for the core, of each lane. One word alone is taken whatever
/// its size.
const MOST_BYTES_IN: usize = 1 << 20;
/// Most bytes of the words that wait for a part and may not be dropped, and of each sort that may.
const MOST_BYTES_OUT: usize = 16 << 20;
const MOST_BYTES_DROPPABLE: usize = 1 << 20;
/// After this many urgent words one of the others is taken.
const URGENT_IN_A_ROW: u32 = 4;

/// What a lock guards is changed only by moving things into and out of queues, so it is whole after a panic too.
fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the word goes before all that wait.
pub(super) fn is_stop(word: &Word) -> bool {
    matches!(word.word, Some(W::Stop(_) | W::Stopped(_)))
}

/// Hands the deciding part something for a part to take in.
pub(super) type Takes = Box<dyn FnOnce(&mut Core) -> Result<Taken, NotTaken> + Send>;

/// A spec that is to be in force.
pub(super) struct Configure {
    pub(super) spec: Vec<u8>,
    pub(super) replaces: u64,
    /// The kinds that it brings.
    pub(super) kinds: Vec<Kind>,
    pub(super) keep: Keep,
    pub(super) answer: oneshot::Sender<Result<u64, Refused>>,
}

/// Why a spec is not in force.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Another than the one to replace is in force.
    Stale(u64),
    /// No room for it on the disk.
    Full,
}

/// A call that forgets the conversation of a brain.
pub(super) struct Forget {
    pub(super) key: String,
    /// The brain as the call names it.
    pub(super) asked: String,
    /// The one of the spec in force that is meant by it.
    pub(super) named: Option<String>,
    pub(super) answer: oneshot::Sender<Result<Vec<String>, NotForgotten>>,
}

/// Why a conversation is not forgotten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotForgotten {
    /// The key stands for a call that named another brain.
    OtherBrain,
    /// There is no brain that the call means.
    NoBrain,
    /// No room for it on the disk. The conversation may be out of use already; the same call goes on with it.
    Full,
}

/// A word as it waits for the core.
pub(super) enum Said {
    /// As it came over a socket. It takes far less room so than read.
    Bytes(Vec<u8>),
    /// Said inside this program.
    Word(Box<Word>),
}

impl Said {
    fn len(&self) -> usize {
        match self {
            Said::Bytes(bytes) => bytes.len(),
            Said::Word(word) => word.encoded_len(),
        }
    }

    /// The word. None: the bytes are none, which who put them here has ruled out.
    pub(super) fn read(self) -> Option<Word> {
        match self {
            Said::Bytes(bytes) => Word::decode(bytes.as_slice()).ok(),
            Said::Word(word) => Some(*word),
        }
    }
}

/// Asks the deciding part for a write, and gives its ticket.
pub(super) type Writes = Box<dyn FnOnce(&mut Core) -> Option<Ticket> + Send>;

/// Something for the loop to do.
pub(super) enum Input {
    Open {
        link: LinkId,
        part: Part,
        out: Arc<Outbox>,
    },
    Heard {
        link: LinkId,
        said: Said,
    },
    Closed {
        link: LinkId,
    },
    Configure(Configure),
    /// The events after a number are asked for.
    Events {
        after: u64,
        answer: oneshot::Sender<Found>,
    },
    /// Something for a part to take in.
    Take(Takes, oneshot::Sender<Result<u64, NotTaken>>),
    Call(Box<dyn FnOnce(&mut Core) + Send>),
    Write(Writes, oneshot::Sender<bool>),
    Forget(Forget),
    End,
}

/// The words of one way that wait in one lane.
#[derive(Default)]
struct Words {
    words: VecDeque<Said>,
    bytes: usize,
}

impl Words {
    fn takes(&self, bytes: usize) -> bool {
        self.words.is_empty()
            || (self.words.len() < MOST_WAITING_IN && self.bytes + bytes <= MOST_BYTES_IN)
    }

    fn push(&mut self, said: Said) {
        self.bytes += said.len();
        self.words.push_back(said);
    }

    fn pop(&mut self) -> Option<Said> {
        let said = self.words.pop_front()?;
        self.bytes -= said.len();
        Some(said)
    }
}

#[derive(Default)]
struct Waiting {
    /// What who runs the core wants done before all else.
    own: VecDeque<Input>,
    /// The urgent words, by way.
    urgent: BTreeMap<LinkId, Words>,
    /// The ways that have urgent words, in the order of their turns.
    turns: VecDeque<LinkId>,
    /// All else, in the order in which it came. A word stands here as its way's turn to have one taken.
    other: VecDeque<Other>,
    words: BTreeMap<LinkId, Words>,
    in_a_row: u32,
    closed: bool,
}

enum Other {
    Input(Input),
    Word(LinkId),
}

impl Waiting {
    fn urgent_word(&mut self) -> Option<Input> {
        let link = self.turns.pop_front()?;
        let words = self.urgent.get_mut(&link)?;
        let said = words.pop()?;
        if words.words.is_empty() {
            self.urgent.remove(&link);
        } else {
            self.turns.push_back(link);
        }
        Some(Input::Heard { link, said })
    }

    fn other(&mut self) -> Option<Input> {
        match self.other.pop_front()? {
            Other::Input(input) => Some(input),
            Other::Word(link) => {
                let words = self.words.get_mut(&link)?;
                let said = words.pop()?;
                if words.words.is_empty() {
                    self.words.remove(&link);
                }
                Some(Input::Heard { link, said })
            }
        }
    }

    fn urgent(&mut self, held: bool) -> Option<Input> {
        self.own.pop_front().or_else(|| match held {
            true => None,
            false => self.urgent_word(),
        })
    }

    /// With the words held, only what who runs the core wants done before all else.
    fn next(&mut self, held: bool) -> Option<Input> {
        if held || !self.own.is_empty() {
            return self.own.pop_front();
        }
        if self.in_a_row >= URGENT_IN_A_ROW && !self.other.is_empty() {
            self.in_a_row = 0;
            return self.other();
        }
        if let Some(urgent) = self.urgent_word() {
            self.in_a_row += 1;
            return Some(urgent);
        }
        self.in_a_row = 0;
        self.other()
    }
}

/// What waits for the loop.
#[derive(Default)]
pub(super) struct Inbox {
    waiting: Mutex<Waiting>,
    come: Condvar,
    taken: Condvar,
}

impl Inbox {
    /// Lays down something that is no word. After the loop has ended, a way that would open is closed.
    pub(super) fn put(&self, urgent: bool, input: Input) {
        let mut waiting = locked(&self.waiting);
        if waiting.closed {
            if let Input::Open { out, .. } = input {
                out.close();
            }
            return;
        }
        match urgent {
            true => waiting.own.push_back(input),
            false => waiting.other.push_back(Other::Input(input)),
        }
        self.come.notify_one();
    }

    /// Puts a word of a way, and waits as long as too much of the same way waits already. After the loop has
    /// ended it is dropped.
    pub(super) fn put_word(&self, urgent: bool, link: LinkId, said: Said) {
        let bytes = said.len();
        let mut waiting = locked(&self.waiting);
        loop {
            if waiting.closed {
                return;
            }
            let of = match urgent {
                true => waiting.urgent.get(&link),
                false => waiting.words.get(&link),
            };
            if of.is_none_or(|words| words.takes(bytes)) {
                break;
            }
            waiting = self
                .taken
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
        let waiting = &mut *waiting;
        if urgent {
            let words = waiting.urgent.entry(link).or_default();
            if words.words.is_empty() {
                waiting.turns.push_back(link);
            }
            words.push(said);
        } else {
            waiting.words.entry(link).or_default().push(said);
            waiting.other.push_back(Other::Word(link));
        }
        self.come.notify_one();
    }

    /// The next thing to do, what is urgent first, and now and then one that is not. None: nothing came until
    /// then.
    pub(super) fn take(&self, until: Instant, held: bool) -> Option<Input> {
        let mut waiting = locked(&self.waiting);
        loop {
            if let Some(next) = waiting.next(held) {
                self.taken.notify_all();
                return Some(next);
            }
            let left = until.checked_duration_since(Instant::now())?;
            waiting = self
                .come
                .wait_timeout(waiting, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    /// The next urgent thing that waits already.
    pub(super) fn take_urgent(&self, held: bool) -> Option<Input> {
        let next = locked(&self.waiting).urgent(held);
        if next.is_some() {
            self.taken.notify_all();
        }
        next
    }

    /// How many things wait.
    pub(super) fn len(&self) -> usize {
        let waiting = locked(&self.waiting);
        let urgent: usize = waiting.urgent.values().map(|one| one.words.len()).sum();
        waiting.own.len() + urgent + waiting.other.len()
    }

    /// The loop has ended: who waits to say something goes on, and each way that was about to open is closed.
    pub(super) fn close(&self) {
        let mut waiting = locked(&self.waiting);
        let left = std::mem::take(&mut *waiting);
        waiting.closed = true;
        drop(waiting);
        let others = left.other.into_iter().filter_map(|other| match other {
            Other::Input(input) => Some(input),
            Other::Word(_) => None,
        });
        for input in left.own.into_iter().chain(others) {
            if let Input::Open { out, .. } = input {
                out.close();
            }
        }
        self.taken.notify_all();
    }
}

/// The words of one lane to a part, as they were given: those of one event in several words are together.
#[derive(Default)]
struct Queue {
    groups: VecDeque<VecDeque<Word>>,
    /// Whether the first group has begun to go.
    begun: bool,
    words: usize,
    bytes: usize,
}

impl Queue {
    fn push(&mut self, words: Vec<Word>) {
        if words.is_empty() {
            return;
        }
        self.words += words.len();
        self.bytes += words.iter().map(Word::encoded_len).sum::<usize>();
        self.groups.push_back(words.into());
    }

    fn pop(&mut self) -> Option<Word> {
        let group = self.groups.front_mut()?;
        let word = group.pop_front()?;
        self.begun = !group.is_empty();
        if !self.begun {
            self.groups.pop_front();
        }
        self.words -= 1;
        self.bytes -= word.encoded_len();
        Some(word)
    }

    /// Drops what waits of this stream, but for what has begun to go: its reader gets all of it or none.
    fn drop_stream(&mut self, stream: (u32, u32)) {
        let begun = self.begun;
        let mut at = 0;
        let (words, bytes) = (&mut self.words, &mut self.bytes);
        self.groups.retain(|group| {
            let keep = (begun && at == 0) || group.front().and_then(stream_of) != Some(stream);
            at += 1;
            if !keep {
                *words -= group.len();
                *bytes -= group.iter().map(Word::encoded_len).sum::<usize>();
            }
            keep
        });
    }
}

#[derive(Default)]
struct Lanes {
    urgent: Queue,
    sure: Queue,
    newest: Queue,
    bounded: Queue,
    log: Queue,
    closed: bool,
}

impl Lanes {
    /// Whether what may not be dropped is still no more than a part may let wait.
    fn fits(&self) -> bool {
        let lanes = [&self.urgent, &self.sure, &self.newest];
        lanes.iter().all(|lane| lane.words <= MOST_WAITING_OUT)
            && lanes.iter().map(|lane| lane.bytes).sum::<usize>() <= MOST_BYTES_OUT
    }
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
                lanes.urgent.push(words);
                lanes.fits()
            }
            Lane::Sure => {
                lanes.sure.push(words);
                lanes.fits()
            }
            Lane::Newest => {
                // An event in several words takes the place of the whole one before.
                if let Some(stream) = words.first().and_then(stream_of) {
                    lanes.newest.drop_stream(stream);
                }
                lanes.newest.push(words);
                lanes.fits()
            }
            Lane::Bounded | Lane::Log => {
                let queue = match lane {
                    Lane::Log => &mut lanes.log,
                    _ => &mut lanes.bounded,
                };
                let bytes: usize = words.iter().map(Word::encoded_len).sum();
                // One that waits alone is taken whatever its size, or a large event would never get through.
                let room = queue.words == 0
                    || (queue.words + words.len() <= MOST_DROPPABLE
                        && queue.bytes + bytes <= MOST_BYTES_DROPPABLE);
                if room {
                    queue.push(words);
                }
                true
            }
        };
        self.come.notify_all();
        fits
    }

    /// Has this socket ended with the way, so that no thread stays in a read or a write of it.
    pub(super) fn shut_with(&self, socket: UnixStream) {
        let mut sockets = locked(&self.sockets);
        if locked(&self.lanes).closed {
            let _ = socket.shutdown(Shutdown::Both);
        } else {
            sockets.push(socket);
        }
    }

    /// Nothing more goes. What waits is dropped, and the part sees its sockets end.
    pub(super) fn close(&self) {
        let mut sockets = locked(&self.sockets);
        *locked(&self.lanes) = Lanes {
            closed: true,
            ..Lanes::default()
        };
        for socket in sockets.drain(..) {
            // One that the part has ended already cannot be ended again.
            let _ = socket.shutdown(Shutdown::Both);
        }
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
                .then(|| urgent.pop())
                .flatten()
                .or_else(|| {
                    (of != Of::Urgent)
                        .then(|| {
                            sure.pop()
                                .or_else(|| newest.pop())
                                .or_else(|| bounded.pop())
                                .or_else(|| log.pop())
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
    /// Says a word to the core. It waits as long as the core has too much of this part's to take. After the loop
    /// has ended the word is dropped.
    pub fn say(&self, word: Word) {
        let urgent = is_stop(&word);
        let said = Said::Word(Box::new(word));
        self.inbox.put_word(urgent, self.link, said);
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
        put(&inbox, false, 1, alive(1));
        put(&inbox, true, 1, alive(2));
        let order: Vec<Word> = heard(&inbox).into_iter().map(|(_, word)| word).collect();
        assert_eq!(order, [alive(2), alive(1)]);
    }

    fn put(inbox: &Inbox, urgent: bool, link: LinkId, word: Word) {
        inbox.put_word(urgent, link, Said::Word(Box::new(word)));
    }

    fn heard(inbox: &Inbox) -> Vec<(LinkId, Word)> {
        std::iter::from_fn(|| inbox.take(Instant::now(), false))
            .filter_map(|input| match input {
                Input::Heard { link, said } => Some((link, said.read()?)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn urgent_words_take_turns_and_leave_room_for_the_others() {
        let inbox = Inbox::default();
        for number in 0..8 {
            put(&inbox, true, 1, alive(number));
        }
        put(&inbox, true, 2, alive(100));
        put(&inbox, false, 3, alive(200));
        let links: Vec<LinkId> = heard(&inbox).into_iter().map(|(link, _)| link).collect();
        assert_eq!(links, [1, 2, 1, 1, 3, 1, 1, 1, 1, 1]);
    }

    #[test]
    fn a_way_holds_so_many_bytes_for_the_core() {
        let mut words = Words::default();
        let large = vec![0; MOST_BYTES_IN];
        assert!(words.takes(large.len() * 2));
        words.push(Said::Bytes(large));
        assert!(!words.takes(1));
        assert!(words.pop().is_some());
        assert!(words.takes(1));
    }

    #[test]
    fn a_part_lets_so_many_bytes_wait() {
        let out = Outbox::default();
        let large = word(W::Event(Event {
            data: vec![0; 1 << 20],
            ..Event::default()
        }));
        let taken = (0..128)
            .take_while(|_| out.put(Lane::Sure, vec![large.clone()]))
            .count();
        // Each is a little more than a MiB.
        assert_eq!(taken, MOST_BYTES_OUT / (1 << 20) - 1);
    }

    #[test]
    fn what_may_be_dropped_is_taken_when_nothing_waits_however_large() {
        let out = Outbox::default();
        let words = vec![alive(1); MOST_DROPPABLE + 1];
        assert!(out.put(Lane::Bounded, words.clone()));
        assert!(out.put(Lane::Bounded, vec![alive(2)]));
        assert_eq!(all_of(&out, Of::All), words);
    }

    #[test]
    fn words_that_are_held_stay_and_what_the_core_wants_is_done() {
        let inbox = Inbox::default();
        put(&inbox, true, 1, alive(1));
        put(&inbox, false, 1, alive(2));
        inbox.put(true, Input::End);
        assert!(matches!(inbox.take(Instant::now(), true), Some(Input::End)));
        assert!(inbox.take(Instant::now(), true).is_none());
        assert_eq!(heard(&inbox).len(), 2);
    }

    #[test]
    fn an_event_that_has_begun_to_go_goes_whole() {
        let out = Outbox::default();
        let part = |sequence, more| {
            word(W::Event(Event {
                stream: 1,
                sequence,
                more,
                ..Event::default()
            }))
        };
        assert!(out.put(Lane::Newest, vec![part(1, true), part(1, false)]));
        let first = out.take(Of::All, Some(Instant::now()));
        assert!(out.put(Lane::Newest, vec![part(2, true), part(2, false)]));
        assert!(out.put(Lane::Newest, vec![part(3, false)]));
        let mut got: Vec<Word> = first.into_iter().collect();
        got.extend(all_of(&out, Of::All));
        assert_eq!(got, [part(1, true), part(1, false), part(3, false)]);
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
