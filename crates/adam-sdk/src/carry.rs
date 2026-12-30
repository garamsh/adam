//! The way between a call and a socket, for [`attach`](crate::attach), for Adam's core and for its fake.
//! It is no part of the SDK and may change at any time.

use std::io;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::pin::pin;

use prost::Message;
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tonic::{Status, Streaming};

use crate::channel;

/// Why a call and its socket are over.
#[derive(Debug)]
pub enum Over {
    /// The other side ended the call, with this status if it gave one.
    Call(Option<Status>),
    /// This side closed the socket.
    Socket,
    /// The other side sent a message that does not belong there.
    Wrong,
}

/// Carries messages both ways between one call and one socket until one of the two is over. `take`
/// finds in what the call brings the message for the socket, and `wrap` makes what the call sends.
/// What the socket still held when this side closed it goes to the call before this returns.
///
/// # Errors
///
/// When the socket cannot be used.
pub async fn carry<I, O, Up, Down>(
    brought: &mut Streaming<I>,
    take: impl Fn(I) -> Option<Up>,
    sent: &mpsc::Sender<O>,
    wrap: impl Fn(Down) -> O,
    socket: StdUnixStream,
) -> io::Result<Over>
where
    Up: Message + Default,
    Down: Message + Default,
{
    socket.set_nonblocking(true)?;
    let (mut sender, mut receiver) = channel::channel::<Up, Down>(UnixStream::from_std(socket)?);
    let mut down = pin!(async {
        while let Ok(Some(message)) = receiver.receive().await {
            if sent.send(wrap(message)).await.is_err() {
                return;
            }
        }
    });
    let up = async move {
        loop {
            let message = match brought.message().await {
                Ok(Some(message)) => message,
                Ok(None) => return Over::Call(None),
                Err(status) => return Over::Call(Some(status)),
            };
            let Some(message) = take(message) else {
                return Over::Wrong;
            };
            if sender.send(&message).await.is_err() {
                return Over::Socket;
            }
        }
    };
    let over = tokio::select! {
        () = &mut down => Over::Socket,
        over = up => {
            if matches!(over, Over::Socket) {
                down.await;
            }
            over
        }
    };
    Ok(over)
}
