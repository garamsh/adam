//! The socket of the contract. Only the core's own user reaches it: the file lets no other user
//! connect, and a connection of another user is closed all the same. It holds so many connections:
//! one more, or one past the limit of open files, closes the oldest that no call is on, so a new
//! one, and its halt, gets in.

use std::collections::BTreeMap;
use std::fs::{self, Permissions};
use std::io::{self, Write as _};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use rustix::io::Errno;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tonic::Request;
use tonic::transport::server::Connected;

/// Most connections at once. It is more than the calls and the streams that are held at once.
const CONNECTIONS: usize = 256;
/// How long no connection is accepted after one could not be.
const PAUSE: Duration = Duration::from_millis(100);

/// One connection as the calls on it know it.
#[derive(Default)]
pub(super) struct Place {
    calls: AtomicUsize,
    closed: AtomicBool,
    /// The task that reads and writes the connection.
    waker: Mutex<Option<Waker>>,
}

impl Place {
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(waker) = lock(&self.waker).take() {
            waker.wake();
        }
    }
}

/// Held while a call is on a connection.
pub(super) struct Busy(Option<Arc<Place>>);

impl Busy {
    pub(super) fn of<T>(request: &Request<T>) -> Self {
        let place = request.extensions().get::<Arc<Place>>().cloned();
        if let Some(place) = &place {
            place.calls.fetch_add(1, Ordering::SeqCst);
        }
        Self(place)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        if let Some(place) = &self.0 {
            place.calls.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// The connections that are open, the oldest first.
#[derive(Default)]
pub(super) struct Connections(Mutex<(u64, BTreeMap<u64, Arc<Place>>)>);

impl Connections {
    fn admit(self: &Arc<Self>, stream: UnixStream) -> Connection {
        let mut held = lock(&self.0);
        let (next, open) = &mut *held;
        if open.len() >= CONNECTIONS {
            let gone = oldest_idle(open).or_else(|| open.keys().next().copied());
            close(open, gone);
        }
        *next += 1;
        let place = Arc::new(Place::default());
        open.insert(*next, Arc::clone(&place));
        Connection {
            stream,
            at: *next,
            place,
            all: Arc::clone(self),
        }
    }

    /// Gives back the file of a connection that no call is on, if there is one.
    fn close_idle(&self) {
        let open = &mut lock(&self.0).1;
        let gone = oldest_idle(open);
        close(open, gone);
    }
}

fn oldest_idle(open: &BTreeMap<u64, Arc<Place>>) -> Option<u64> {
    open.iter()
        .find(|(_, place)| place.calls.load(Ordering::SeqCst) == 0)
        .map(|(&at, _)| at)
}

fn close(open: &mut BTreeMap<u64, Arc<Place>>, at: Option<u64>) {
    if let Some(place) = at.and_then(|at| open.remove(&at)) {
        place.close();
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A connection that ends when it is closed here as when its other end does.
pub(super) struct Connection {
    stream: UnixStream,
    at: u64,
    place: Arc<Place>,
    all: Arc<Connections>,
}

impl Connection {
    fn poll<T>(
        &mut self,
        cx: &mut Context<'_>,
        go: impl FnOnce(Pin<&mut UnixStream>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        *lock(&self.place.waker) = Some(cx.waker().clone());
        if self.place.closed.load(Ordering::SeqCst) {
            return Poll::Ready(Err(io::ErrorKind::ConnectionAborted.into()));
        }
        go(Pin::new(&mut self.stream), cx)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        lock(&self.all.0).1.remove(&self.at);
    }
}

impl Connected for Connection {
    type ConnectInfo = Arc<Place>;

    fn connect_info(&self) -> Self::ConnectInfo {
        Arc::clone(&self.place)
    }
}

impl AsyncRead for Connection {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        self.poll(cx, |stream, cx| stream.poll_read(cx, buf))
    }
}

impl AsyncWrite for Connection {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.poll(cx, |stream, cx| stream.poll_write(cx, buf))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.poll(cx, |stream, cx| stream.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// Listens on `path`, also when the socket of a core before is still there. The store, which one
/// core has at a time, keeps a second core from taking the socket of the first.
pub(super) fn own_user_only(path: &Path) -> io::Result<ReceiverStream<io::Result<Connection>>> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => fs::remove_file(path)?,
        Ok(_) => return Err(io::Error::other("body.sock is there and is no socket")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    let connections = Arc::new(Connections::default());
    let (accepted, incoming) = mpsc::channel(1);
    tokio::spawn(accept(listener, connections, accepted));
    Ok(ReceiverStream::new(incoming))
}

/// Accepts until the server takes no more.
async fn accept(
    listener: UnixListener,
    connections: Arc<Connections>,
    server: mpsc::Sender<io::Result<Connection>>,
) {
    let own = rustix::process::geteuid().as_raw();
    loop {
        let next = tokio::select! {
            next = listener.accept() => next,
            () = server.closed() => return,
        };
        match next {
            Ok((stream, _)) => {
                if stream.peer_cred().is_ok_and(|peer| peer.uid() == own)
                    && server.send(Ok(connections.admit(stream))).await.is_err()
                {
                    return;
                }
            }
            Err(error) => {
                // Nothing is done where even this cannot be said.
                let _ = writeln!(io::stderr(), "body.sock accepts no connection: {error}");
                // The limit of open files can be under the most connections held here.
                let full = [Errno::MFILE, Errno::NFILE].map(Errno::raw_os_error);
                if error
                    .raw_os_error()
                    .is_some_and(|code| full.contains(&code))
                {
                    connections.close_idle();
                }
                tokio::time::sleep(PAUSE).await;
            }
        }
    }
}
