//! The events as a host reads them: from the disk, a few at a time, at the host's own pace. A host
//! that reads slowly holds up its own stream and nothing else.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use adam_contract::body::v1alpha1::{
    Event, Expired, ReadEventsResponse, read_events_response::Message,
};
use prost::Message as _;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_stream::Stream;
use tonic::Status;

use super::listen::Busy;
use super::service::status_of;
use crate::host::{Call, Failed, Found, Host};

/// Most events read at once.
const BATCH: usize = 16;
/// Most events that wait to be sent on one stream.
const WAITING_EVENTS: usize = 16;
/// An event of this size or less is bounded by the number that waits alone.
const SMALL: usize = 64 << 10;
/// Most bytes of larger events that wait on all streams together.
const LARGE_BYTES: usize = 64 << 20;

type Item = Result<ReadEventsResponse, Status>;
type Room = Option<OwnedSemaphorePermit>;

/// What all streams share.
pub(super) struct Shared {
    /// The bytes that larger events may still take.
    room: Arc<Semaphore>,
    /// One read at a time, so that what a read holds beside the room is one batch.
    reads: Semaphore,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            room: Arc::new(Semaphore::new(LARGE_BYTES)),
            reads: Semaphore::new(1),
        }
    }
}

/// The messages of one stream as the server takes them. A message keeps its room until the next one
/// is asked for, which is when a host has read it.
pub(super) struct Queued {
    messages: mpsc::Receiver<(Item, Room)>,
    handed: Room,
}

impl Stream for Queued {
    type Item = Item;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Item>> {
        self.handed = None;
        self.messages.poll_recv(cx).map(|next| {
            next.map(|(item, room)| {
                self.handed = room;
                item
            })
        })
    }
}

/// The stream of the events after `after`. `place` is held until the host is gone.
pub(super) fn follow(
    host: Host,
    after: u64,
    types: Vec<String>,
    shared: Arc<Shared>,
    place: (OwnedSemaphorePermit, Busy),
) -> Queued {
    let (stream, messages) = mpsc::channel(WAITING_EVENTS);
    tokio::spawn(write(host, after, types, shared, stream, place));
    Queued {
        messages,
        handed: None,
    }
}

fn size(event: &Event) -> u32 {
    u32::try_from(event.encoded_len().min(LARGE_BYTES)).unwrap_or(u32::MAX)
}

/// The first of `events` that there is room for, each with its room. `held` is room got before.
fn fitting(room: &Arc<Semaphore>, mut held: Room, events: Vec<Event>) -> Vec<(Event, Room)> {
    let mut fit = Vec::new();
    for event in events {
        let bytes = size(&event);
        let taken = if bytes as usize <= SMALL {
            None
        } else if let Some(held) = held
            .take()
            .filter(|held| held.num_permits() >= bytes as usize)
        {
            Some(held)
        } else {
            match Arc::clone(room).try_acquire_many_owned(bytes) {
                Ok(taken) => Some(taken),
                Err(_) => break,
            }
        };
        fit.push((event, taken));
    }
    fit
}

/// Writes the events after `after` to `stream` until the host is gone or the core is.
async fn write(
    host: Host,
    mut after: u64,
    types: Vec<String>,
    shared: Arc<Shared>,
    stream: mpsc::Sender<(Item, Room)>,
    _place: (OwnedSemaphorePermit, Busy),
) {
    let log = host.events();
    let mut last = host.last_event();
    let mut held = None;
    loop {
        last.borrow_and_update();
        let reader = Arc::clone(&log);
        let Ok(reading) = shared.reads.acquire().await else {
            return;
        };
        let read = tokio::task::spawn_blocking(move || reader.after(after, BATCH)).await;
        match read {
            Ok(Ok(Found::Kept(events))) if events.is_empty() => {
                drop(reading);
                tokio::select! {
                    changed = last.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = stream.closed() => return,
                }
            }
            Ok(Ok(Found::Kept(events))) => {
                let first = events.first().map_or(0, size);
                let fit = fitting(&shared.room, held.take(), events);
                drop(reading);
                if fit.is_empty() {
                    // Nothing is held while it waits; the events are read again after it.
                    let room = Arc::clone(&shared.room).acquire_many_owned(first);
                    held = tokio::select! {
                        room = room => room.ok(),
                        () = stream.closed() => return,
                    };
                }
                for (event, room) in fit {
                    after = event.id;
                    if !types.is_empty() && !types.contains(&event.r#type) {
                        continue;
                    }
                    let response = ReadEventsResponse {
                        message: Some(Message::Event(event)),
                    };
                    if stream.send((Ok(response), room)).await.is_err() {
                        return;
                    }
                }
            }
            Ok(Ok(Found::Expired { after: next })) => {
                drop(reading);
                after = next;
                let item = match expired(&host, next).await {
                    Ok(message) => Ok(ReadEventsResponse {
                        message: Some(message),
                    }),
                    Err(failed) => Err(status_of(failed)),
                };
                let failed = item.is_err();
                if stream.send((item, None)).await.is_err() || failed {
                    return;
                }
            }
            Ok(Err(failed)) => {
                let _ = stream.send((Err(status_of(failed)), None)).await;
                return;
            }
            Err(_) => return,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: u64, bytes: usize) -> Event {
        Event {
            id,
            source: "x".repeat(bytes),
            ..Event::default()
        }
    }

    #[test]
    fn large_events_take_only_what_room_is_left_and_small_ones_none() {
        let room = Arc::new(Semaphore::new(250 << 10));
        let large: Vec<_> = (1..=3).map(|id| event(id, 100 << 10)).collect();

        let first = fitting(&room, None, large.clone());
        assert_eq!(first.len(), 2);
        assert!(fitting(&room, None, large.clone()).is_empty());
        assert_eq!(fitting(&room, None, vec![event(4, 10)]).len(), 1);

        drop(first);
        assert_eq!(fitting(&room, None, large).len(), 2);
    }
}
