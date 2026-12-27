//! The events as a host reads them: from the disk, a few at a time, at the host's own pace. A host
//! that reads slowly holds up its own stream and nothing else.

use std::sync::Arc;

use adam_contract::body::v1alpha1::{Expired, ReadEventsResponse, read_events_response::Message};
use tokio::sync::{OwnedSemaphorePermit, mpsc};
use tonic::Status;

use super::service::status_of;
use crate::host::{Call, Failed, Found, Host};

/// Most events read at once.
const BATCH: usize = 16;
/// Most events that wait to be sent on one stream.
pub(super) const WAITING_EVENTS: usize = 16;

/// Writes the events after `after` to `stream` until the host is gone or the core is.
pub(super) async fn follow(
    host: Host,
    mut after: u64,
    types: Vec<String>,
    stream: mpsc::Sender<Result<ReadEventsResponse, Status>>,
    _place: OwnedSemaphorePermit,
) {
    let log = host.events();
    let mut last = host.last_event();
    loop {
        last.borrow_and_update();
        let reader = Arc::clone(&log);
        let read = tokio::task::spawn_blocking(move || reader.after(after, BATCH)).await;
        let messages = match read {
            Ok(Ok(Found::Kept(events))) if events.is_empty() => {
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
            Ok(Ok(Found::Kept(events))) => {
                after = events.last().map_or(after, |event| event.id);
                events
                    .into_iter()
                    .filter(|event| types.is_empty() || types.contains(&event.r#type))
                    .map(Message::Event)
                    .collect()
            }
            Ok(Ok(Found::Expired { after: next })) => {
                after = next;
                match expired(&host, next).await {
                    Ok(message) => vec![message],
                    Err(failed) => {
                        let _ = stream.send(Err(status_of(failed))).await;
                        return;
                    }
                }
            }
            Ok(Err(failed)) => {
                let _ = stream.send(Err(status_of(failed))).await;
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

async fn expired(host: &Host, after: u64) -> Result<Message, Failed> {
    let status = host.call(|answer| Call::Status { answer }).await?;
    Ok(Message::Expired(Expired {
        status: Some(status),
        after,
    }))
}
