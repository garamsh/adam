//! Devices that the host holds. The two calls of an attachment carry what the two sockets of a plugin
//! carry, so the core's task sees a connection as any other. Here the halves find each other, and
//! each message goes between its call and its socket.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::body::v1alpha1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, Attachment,
    attach_halts_request, attach_request,
};
use adam_contract::plugin::v1alpha1::{CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore};
use adam_sdk::attach::{Over, carry};
use prost::Message;
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Status, Streaming};

use super::listen::Busy;
use super::service::status_of;
use crate::host::{Attached, Call, Host};

/// How long the core waits for the first message of a call, and then for the other half.
const WITHIN: Duration = Duration::from_secs(10);

/// What the core sends on one of the two calls.
pub(super) type Answers<A> = ReceiverStream<Result<A, Status>>;

/// What a message of the host is.
pub(super) enum Said<M> {
    Open(Attachment),
    Message(M),
    Nothing,
}

/// The messages of one of the two calls.
pub(super) trait Half: Message + Default + 'static {
    type Answer: Send + 'static;
    /// What goes to the core.
    type Up: Message + Default + 'static;
    /// What comes from it.
    type Down: Message + Default + 'static;
    const SIDE: Side;

    fn said(self) -> Said<Self::Up>;
    fn answer(message: Self::Down) -> Self::Answer;
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Side {
    Main,
    Halt,
}

impl Half for AttachRequest {
    type Answer = AttachResponse;
    type Up = PluginToCore;
    type Down = CoreToPlugin;
    const SIDE: Side = Side::Main;

    fn said(self) -> Said<PluginToCore> {
        match self.message {
            Some(attach_request::Message::Open(open)) => Said::Open(open),
            Some(attach_request::Message::FromConnection(message)) => Said::Message(message),
            None => Said::Nothing,
        }
    }

    fn answer(message: CoreToPlugin) -> AttachResponse {
        AttachResponse {
            to_connection: Some(message),
        }
    }
}

impl Half for AttachHaltsRequest {
    type Answer = AttachHaltsResponse;
    type Up = HaltToCore;
    type Down = HaltToPlugin;
    const SIDE: Side = Side::Halt;

    fn said(self) -> Said<HaltToCore> {
        match self.message {
            Some(attach_halts_request::Message::Open(open)) => Said::Open(open),
            Some(attach_halts_request::Message::FromConnection(message)) => Said::Message(message),
            None => Said::Nothing,
        }
    }

    fn answer(message: HaltToPlugin) -> AttachHaltsResponse {
        AttachHaltsResponse {
            to_connection: Some(message),
        }
    }
}

/// One of the two sockets of an attachment, and why the core ended it once it did.
struct End {
    socket: OwnedFd,
    ended: watch::Receiver<String>,
}

/// The connection and the attachment that a half names.
type Key = (String, String);
type Waiting = (Side, oneshot::Sender<Result<End, Status>>);

/// The halves that wait for their other one.
#[derive(Default)]
pub(super) struct Attachments(Mutex<HashMap<Key, Waiting>>);

/// Takes a half that waits no longer out of the table.
struct Waits<'a>(&'a Attachments, &'a Key);

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.lock().remove(self.1);
    }
}

impl Attachments {
    fn lock(&self) -> MutexGuard<'_, HashMap<Key, Waiting>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Carries a half until it is over, and says then why.
    pub(super) fn carry<H: Half>(
        self: Arc<Self>,
        host: Host,
        mut said: Streaming<H>,
        place: OwnedSemaphorePermit,
        busy: Busy,
    ) -> Answers<H::Answer> {
        let (answers, answered) = mpsc::channel(1);
        tokio::spawn(async move {
            let _busy = busy;
            let end = tokio::select! {
                end = self.whole(&host, &mut said) => end,
                () = answers.closed() => return,
            };
            drop(place);
            let over = match end {
                Ok(end) => between(end, said, &answers).await,
                Err(status) => status,
            };
            // A host that has gone needs no reason.
            let _ = answers.send(Err(over)).await;
        });
        ReceiverStream::new(answered)
    }

    /// The end of this half, once the other one is there and the core took both.
    async fn whole<H: Half>(&self, host: &Host, said: &mut Streaming<H>) -> Result<End, Status> {
        let first = tokio::time::timeout(WITHIN, said.message())
            .await
            .map_err(|_| Status::aborted("the call was not opened in 10 s"))??;
        let Some(Said::Open(open)) = first.map(H::said) else {
            return Err(Status::invalid_argument(
                "the first message is not an open one",
            ));
        };
        let named = (16..=64).contains(&open.attachment.len());
        if !named || !open.attachment.is_ascii() {
            return Err(Status::invalid_argument(
                "the name of an attachment has 16 to 64 characters",
            ));
        }
        let key = (open.connection, open.attachment);
        let (tell, told) = oneshot::channel();
        let other = match self.lock().entry(key.clone()) {
            Entry::Vacant(free) => {
                free.insert((H::SIDE, tell));
                None
            }
            Entry::Occupied(there) if there.get().0 == H::SIDE => {
                return Err(Status::invalid_argument("the attachment is there already"));
            }
            Entry::Occupied(there) => Some(there.remove().1),
        };
        let Some(other) = other else {
            let _waits = Waits(self, &key);
            return match tokio::time::timeout(WITHIN, told).await {
                Ok(Ok(end)) => end,
                Ok(Err(_)) => Err(Status::aborted("the other call of the attachment ended")),
                Err(_) => Err(Status::aborted(
                    "the other call of the attachment did not come in 10 s",
                )),
            };
        };
        let connection = key.0;
        let attached = host
            .call(|answer| Call::Attach { connection, answer })
            .await
            .map_err(status_of);
        let Attached { main, halt, ended } = match attached {
            Ok(attached) => attached,
            Err(status) => {
                let _ = other.send(Err(status.clone()));
                return Err(status);
            }
        };
        let (ours, theirs) = match H::SIDE {
            Side::Main => (main, halt),
            Side::Halt => (halt, main),
        };
        let theirs = End {
            socket: theirs,
            ended: ended.clone(),
        };
        // When that half is gone, its socket closes here and the core ends this one.
        let _ = other.send(Ok(theirs));
        Ok(End {
            socket: ours,
            ended,
        })
    }
}

/// Carries the messages both ways, and returns why it is over.
async fn between<H: Half>(
    end: End,
    mut said: Streaming<H>,
    answers: &mpsc::Sender<Result<H::Answer, Status>>,
) -> Status {
    let take = |said: H| match said.said() {
        Said::Message(message) => Some(message),
        Said::Open(_) | Said::Nothing => None,
    };
    let wrap = |message| Ok(H::answer(message));
    match carry(&mut said, take, answers, wrap, end.socket.into()).await {
        Ok(Over::Socket) => reason(end.ended).await,
        Ok(Over::Call(Some(status))) => status,
        Ok(Over::Call(None)) => Status::aborted("the host ended the call"),
        Ok(Over::Wrong) => {
            Status::invalid_argument("only the first message is an open one, and none is empty")
        }
        Err(error) => Status::unavailable(format!("the socket failed: {error}")),
    }
}

async fn reason(mut ended: watch::Receiver<String>) -> Status {
    match ended.wait_for(|reason| !reason.is_empty()).await {
        Ok(reason) => Status::aborted(reason.as_str()),
        Err(_) => Status::unavailable("the core is stopping"),
    }
}
