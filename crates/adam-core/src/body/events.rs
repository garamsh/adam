//! The events as a host reads them: from the disk, a few at a time, at the host's own pace. A host
//! that reads slowly holds up its own stream and nothing else.

use std::sync::Arc;

use adam_contract::body::v1alpha1::{
    Event, Expired, ReadEventsResponse, read_events_response::Message,
};
use tokio::sync::{OwnedSemaphorePermit, mpsc, oneshot, watch};
use tonic::Status;

use super::Call;

/// Most events read at once.
const BATCH: usize = 16;
/// Most events that wait to be sent on one stream.
pub(super) const WAITING_EVENTS: usize = 16;

/// The events that are kept.
pub trait EventLog: Send + Sync + 'static {
    /// The events after `after`, at most `most` of them, in order. It may block on the disk.
    ///
    /// # Errors
    ///
    /// When they cannot be read.
    fn read(&self, after: u64, most: usize) -> Result<Read, Status>;

    /// The number of the last event, which changes with each new one.
    fn last(&self) -> watch::Receiver<u64>;
}

/// What a look into the log gives.
pub enum Read {
    /// The events that follow the cursor, none when it is at the end.
    Events(Vec<Event>),
    /// The events after the cursor are not kept, or the cursor is higher than any event. The stream
    /// goes on after this one.
    Expired(u64),
}

/// Writes the events after `after` to `stream` until the host is gone or the core is.
pub(super) async fn follow(
    log: Arc<dyn EventLog>,
    calls: mpsc::Sender<Call>,
    mut after: u64,
    types: Vec<String>,
    stream: mpsc::Sender<Result<ReadEventsResponse, Status>>,
    _place: OwnedSemaphorePermit,
) {
    let mut last = log.last();
    loop {
        last.borrow_and_update();
        let reader = Arc::clone(&log);
        let read = tokio::task::spawn_blocking(move || reader.read(after, BATCH)).await;
        let messages = match read {
            Ok(Ok(Read::Events(events))) if events.is_empty() => {
                tokio::select! {
                    changed = last.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = stream.closed() => return,
                }
                continue;
            }
            Ok(Ok(Read::Events(events))) => {
                after = events.last().map_or(after, |event| event.id);
                events
                    .into_iter()
                    .filter(|event| types.is_empty() || types.contains(&event.r#type))
                    .map(Message::Event)
                    .collect()
            }
            Ok(Ok(Read::Expired(next))) => {
                after = next;
                match expired(&calls, next).await {
                    Ok(message) => vec![message],
                    Err(status) => {
                        let _ = stream.send(Err(status)).await;
                        return;
                    }
                }
            }
            Ok(Err(status)) => {
                let _ = stream.send(Err(status)).await;
                return;
            }
            Err(_) => return,
        };
        for message in messages {
            let response = ReadEventsResponse {
                message: Some(message),
            };
            if stream.send(Ok(response)).await.is_err() {
                return;
            }
        }
    }
}

async fn expired(calls: &mpsc::Sender<Call>, after: u64) -> Result<Message, Status> {
    let (reply, answer) = oneshot::channel();
    let gone = || Status::unavailable("the core is stopping");
    calls.send(Call::Status(reply)).await.map_err(|_| gone())?;
    let status = answer.await.map_err(|_| gone())??;
    Ok(Message::Expired(Expired {
        status: Some(status),
        after,
    }))
}
