//! A way through the box's gateway on which a part itself speaks TLS to the far end: a socket of
//! the part's own, each connection to which the gateway is asked to carry there.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _, copy_bidirectional};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;

/// The most bytes of the gateway's answer to a CONNECT.
const MAX_ANSWER: usize = 8 << 10;
/// The pause before a connection that could not be taken is asked for again.
const AGAIN_AFTER: Duration = Duration::from_millis(100);

/// The socket, which is there while this value is.
pub struct Tunnel {
    path: PathBuf,
    _carrying: JoinSet<()>,
}

impl Tunnel {
    /// A socket whose connections the gateway at `gateway` carries to `authority`, a host and a
    /// port. It is to be called within a Tokio runtime.
    ///
    /// # Errors
    ///
    /// When no socket can be made in the folder for temporary files.
    pub fn open(gateway: PathBuf, authority: String) -> io::Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "adam-tunnel-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let path = std::env::temp_dir().join(name);
        // One that a process of this number left.
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        let mut carrying = JoinSet::new();
        carrying.spawn(accept(listener, gateway, authority));
        Ok(Self {
            path,
            _carrying: carrying,
        })
    }

    /// Where the socket is.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

async fn accept(listener: UnixListener, gateway: PathBuf, authority: String) {
    let mut connections = JoinSet::new();
    loop {
        let (near, _) = taken(|| listener.accept()).await;
        while connections.try_join_next().is_some() {}
        connections.spawn(carry(near, gateway.clone(), authority.clone()));
    }
}

/// What `next` gives, asked again after a pause while it fails: one that cannot be taken now, as
/// where no more files can be open, ends no way.
async fn taken<T, F: Future<Output = io::Result<T>>>(mut next: impl FnMut() -> F) -> T {
    loop {
        if let Ok(taken) = next().await {
            return taken;
        }
        tokio::time::sleep(AGAIN_AFTER).await;
    }
}

/// Dropping `near` without a byte is how its other end learns that there is no way.
async fn carry(mut near: UnixStream, gateway: PathBuf, authority: String) {
    if let Ok(mut far) = connect(&gateway, &authority).await {
        let _ = copy_bidirectional(&mut near, &mut far).await;
    }
}

async fn connect(gateway: &Path, authority: &str) -> io::Result<UnixStream> {
    let mut far = UnixStream::connect(gateway).await?;
    let ask = format!("CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\n\r\n");
    far.write_all(ask.as_bytes()).await?;
    // One byte at a time, so that nothing after the answer is taken.
    let mut answer = Vec::new();
    while !answer.ends_with(b"\r\n\r\n") {
        if answer.len() >= MAX_ANSWER {
            return Err(io::ErrorKind::InvalidData.into());
        }
        answer.push(far.read_u8().await?);
    }
    match answer.split(|byte| *byte == b' ').nth(1) {
        Some([b'2', _, _]) => Ok(far),
        _ => Err(io::ErrorKind::ConnectionRefused.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_connection_that_cannot_be_taken_once_is_asked_for_again() {
        let mut asked = 0;
        let got = taken(|| {
            asked += 1;
            std::future::ready(match asked {
                1 => Err(io::Error::other("no more files")),
                _ => Ok(asked),
            })
        })
        .await;
        assert_eq!(got, 2);
    }

    #[tokio::test]
    async fn a_connection_that_the_gateway_refuses_ends_with_nothing() -> io::Result<()> {
        let folder = tempfile::tempdir()?;
        let path = folder.path().join("gateway");
        let listener = UnixListener::bind(&path)?;
        let tunnel = Tunnel::open(path, "far.test:443".to_owned())?;
        let gateway = async {
            let (mut socket, _) = listener.accept().await?;
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await?);
            }
            socket.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").await?;
            Ok::<_, io::Error>(head)
        };
        let near = async {
            let mut near = UnixStream::connect(tunnel.path()).await?;
            let mut got = Vec::new();
            near.read_to_end(&mut got).await?;
            Ok::<_, io::Error>(got)
        };
        let (head, got) = tokio::try_join!(gateway, near)?;
        assert!(head.starts_with(b"CONNECT far.test:443 HTTP/1.1\r\n"));
        assert!(got.is_empty());
        Ok(())
    }
}
