//! The calls by which a host attaches devices, at the fake core.

use std::collections::HashMap;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::body::v1alpha1::Attachment;
use adam_sdk::attach::{Over, carry};
use prost::Message;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Status, Streaming};

use crate::fake::core::links::{Call, Msg};

const WITHIN: Duration = Duration::from_secs(10);

/// What the core gives for an attachment: the host's ends of its two sockets, and where it says why it
/// ended them.
#[derive(Debug)]
pub struct Attached {
    /// Of the main socket.
    pub main: StdUnixStream,
    /// Of the halt socket.
    pub halt: StdUnixStream,
    /// The reason, once there is one.
    pub ended: watch::Receiver<String>,
}

type End = (StdUnixStream, watch::Receiver<String>);
type Waiting = (bool, oneshot::Sender<Result<End, Status>>);

/// The calls whose other one has not come.
#[derive(Clone, Debug, Default)]
pub struct Halves(Arc<Mutex<HashMap<(String, String), Waiting>>>);

/// How the messages of one of the two calls are read and made.
#[derive(Debug)]
pub struct Form<I, O, Up, Down> {
    /// It is the call of the halt socket.
    pub is_halt: bool,
    /// The opening, if this is one.
    pub open: fn(&I) -> Option<Attachment>,
    /// The message for the core.
    pub take: fn(I) -> Option<Up>,
    /// What the host gets.
    pub wrap: fn(Down) -> O,
}

impl Halves {
    /// Serves one of the two calls until it is over.
    pub fn serve<I, O, Up, Down>(
        &self,
        core: mpsc::UnboundedSender<Msg>,
        mut said: Streaming<I>,
        form: Form<I, O, Up, Down>,
    ) -> ReceiverStream<Result<O, Status>>
    where
        I: Send + 'static,
        O: Send + 'static,
        Up: Message + Default + 'static,
        Down: Message + Default + 'static,
    {
        let (answers, answered) = mpsc::channel(1);
        let halves = self.clone();
        tokio::spawn(async move {
            let opened = async {
                let first = tokio::time::timeout(WITHIN, said.message())
                    .await
                    .map_err(|_| Status::aborted("the call was not opened"))??;
                let open = first.as_ref().and_then(form.open);
                let open = open.ok_or_else(|| Status::invalid_argument("no open message"))?;
                halves.meet(&core, open, form.is_halt).await
            };
            let opened = tokio::select! {
                opened = opened => opened,
                () = answers.closed() => return,
            };
            let status = match opened {
                Ok((socket, ended)) => {
                    let wrap = |message| Ok((form.wrap)(message));
                    match carry(&mut said, form.take, &answers, wrap, socket).await {
                        Ok(Over::Socket) => why(ended).await,
                        Ok(Over::Call(_)) | Err(_) => Status::aborted("the host is gone"),
                        Ok(Over::Wrong) => Status::invalid_argument("a second open message"),
                    }
                }
                Err(status) => status,
            };
            // Of no use to a host that is gone.
            let _ = answers.send(Err(status)).await;
        });
        ReceiverStream::new(answered)
    }

    async fn meet(
        &self,
        core: &mpsc::UnboundedSender<Msg>,
        open: Attachment,
        is_halt: bool,
    ) -> Result<End, Status> {
        if !(16..=64).contains(&open.attachment.len()) {
            return Err(Status::invalid_argument("not a name of an attachment"));
        }
        let key = (open.connection, open.attachment);
        let (tell, told) = oneshot::channel();
        let there = {
            let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            match waiting.remove(&key) {
                // It waits no longer, or is this very half.
                Some((other, sender)) if other != is_halt && !sender.is_closed() => Some(sender),
                _ => {
                    waiting.insert(key.clone(), (is_halt, tell));
                    None
                }
            }
        };
        let Some(there) = there else {
            return match tokio::time::timeout(WITHIN, told).await {
                Ok(Ok(end)) => end,
                _ => Err(Status::aborted(
                    "the other call of the attachment is not there",
                )),
            };
        };
        let (reply, answer) = oneshot::channel();
        let gone = || Status::unavailable("the core ends");
        core.send(Msg::Call(Call::Attach(key.0, reply)))
            .map_err(|_| gone())?;
        let attached = answer.await.map_err(|_| gone())?;
        let Attached { main, halt, ended } = match attached {
            Ok(attached) => attached,
            Err(status) => {
                let _ = there.send(Err(status.clone()));
                return Err(status);
            }
        };
        let (ours, theirs) = if is_halt { (halt, main) } else { (main, halt) };
        let _ = there.send(Ok((theirs, ended.clone())));
        Ok((ours, ended))
    }
}

async fn why(mut ended: watch::Receiver<String>) -> Status {
    match ended.wait_for(|reason| !reason.is_empty()).await {
        Ok(reason) => Status::aborted(reason.as_str()),
        Err(_) => Status::unavailable("the core ends"),
    }
}
