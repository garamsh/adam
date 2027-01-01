//! Where the server of the Body contract meets the core: what the server asks the core's task to do,
//! and how it reads the events. The server never touches the journal.

use std::os::fd::OwnedFd;
use std::sync::Arc;

use adam_contract::body::v1alpha1::{
    CancelRequest, Event, ForgetRequest, HaltState, SayRequest, Status,
};
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot, watch};

/// Calls that may wait for the core's task. A caller of one more waits for room.
const WAITING: usize = 64;

/// Why a call was not done. Each is one status code of the contract.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Failed {
    /// The request is wrong and stays wrong: INVALID_ARGUMENT.
    #[error("{0}")]
    Invalid(String),
    /// The body is not in a state for it: FAILED_PRECONDITION.
    #[error("{0}")]
    Precondition(String),
    /// There is no room: RESOURCE_EXHAUSTED. Halt and cancel never answer it.
    #[error("the disk is full")]
    DiskFull,
    /// The core cannot answer now: UNAVAILABLE. The caller sends the same call again.
    #[error("{0}")]
    Unavailable(String),
}

/// The host's ends of the two sockets of an attachment. The host lets go of it by closing one.
#[derive(Debug)]
pub struct Attached {
    pub main: OwnedFd,
    pub halt: OwnedFd,
    /// Why the core ended it, and empty until it did. Without a word the core is stopping.
    pub ended: watch::Receiver<String>,
}

/// Where the core's task puts its answer.
pub type Answer<T> = oneshot::Sender<Result<T, Failed>>;

/// A call that the core's task answers. What it says is on the disk when the answer comes.
#[derive(Debug)]
pub enum Call {
    /// The body now.
    Status { answer: Answer<Status> },
    /// Answered with the input's number. The core finds the brain and knows a key it has had.
    Say {
        request: SayRequest,
        answer: Answer<u64>,
    },
    /// Answered with the input's number.
    Cancel {
        request: CancelRequest,
        answer: Answer<u64>,
    },
    /// Forgets the conversation of a brain. Answered with the units that have yet to delete what they
    /// kept of it.
    Forget {
        request: ForgetRequest,
        answer: Answer<Vec<String>>,
    },
    /// Ends the halt of this number and those before it. Answered with the halt state after it.
    Resume {
        number: u64,
        answer: Answer<HaltState>,
    },
    /// Takes a spec that the server has checked, serialized. The core keeps it, numbers it and
    /// compares it with the one in force. Answered with its revision.
    Configure {
        spec: Bytes,
        replaces: u64,
        answer: Answer<u64>,
    },
    /// Begins a session with a connection that the host holds, in place of the one before.
    Attach {
        connection: String,
        answer: Answer<Attached>,
    },
}

/// A halt. It has a way of its own, which the core's task takes first.
#[derive(Debug)]
pub struct Halt {
    pub reason: String,
    /// The number of this halt.
    pub answer: Answer<u64>,
}

/// What a read of the events found.
#[derive(Debug)]
pub enum Found {
    /// The events after the cursor, in order; none when there is none yet.
    Kept(Vec<Event>),
    /// The events after the cursor are not kept, or the cursor is higher than any event. The stream
    /// goes on after `after`.
    Expired { after: u64 },
}

/// The kept events, read from the disk without the core's task, so a slow caller holds nothing up.
pub trait Events: Send + Sync {
    /// At most `most` events after the event `after`. It reads the disk and so blocks.
    fn after(&self, after: u64, most: usize) -> Result<Found, Failed>;
}

/// The core as the server has it.
#[derive(Clone)]
pub struct Host {
    calls: mpsc::Sender<Call>,
    halts: mpsc::UnboundedSender<Halt>,
    last_event: watch::Receiver<u64>,
    events: Arc<dyn Events>,
}

/// What the core's task takes from the server.
pub struct Inbox {
    pub calls: mpsc::Receiver<Call>,
    /// Without a bound: a halt never waits for room.
    pub halts: mpsc::UnboundedReceiver<Halt>,
    /// The id of the last event that is on the disk.
    pub last_event: watch::Sender<u64>,
}

/// The two ends.
pub fn channel(events: Arc<dyn Events>) -> (Host, Inbox) {
    let (calls, taken_calls) = mpsc::channel(WAITING);
    let (halts, taken_halts) = mpsc::unbounded_channel();
    let (told, last_event) = watch::channel(0);
    let host = Host {
        calls,
        halts,
        last_event,
        events,
    };
    let inbox = Inbox {
        calls: taken_calls,
        halts: taken_halts,
        last_event: told,
    };
    (host, inbox)
}

fn gone() -> Failed {
    Failed::Unavailable("the core is stopping".to_owned())
}

impl Host {
    /// Has the core's task do a call and waits for its answer.
    pub async fn call<T>(&self, call: impl FnOnce(Answer<T>) -> Call) -> Result<T, Failed> {
        let (answer, answered) = oneshot::channel();
        self.calls.send(call(answer)).await.map_err(|_| gone())?;
        answered.await.map_err(|_| gone())?
    }

    /// Halts the body and waits for the halt's number.
    pub async fn halt(&self, reason: String) -> Result<u64, Failed> {
        let (answer, answered) = oneshot::channel();
        self.halts
            .send(Halt { reason, answer })
            .map_err(|_| gone())?;
        answered.await.map_err(|_| gone())?
    }

    /// The id of the last event, which changes when there is a new one.
    pub fn last_event(&self) -> watch::Receiver<u64> {
        self.last_event.clone()
    }

    /// The kept events.
    pub fn events(&self) -> Arc<dyn Events> {
        Arc::clone(&self.events)
    }
}
