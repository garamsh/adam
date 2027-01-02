//! A computer that is reached over a network which a test can cut. The computer is the fake node API
//! of `adam-mica`, which runs its commands on this machine. While the link is cut, what either side
//! sends is held and neither is told, as on a network that is away.

use std::io::{self, BufRead as _, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::{TcpStream, UnixStream};
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

use crate::Error;
use crate::server::Server;

/// The computer and the way to it. Dropping it ends both.
#[derive(Debug)]
pub struct Link {
    server: Server,
    cut: watch::Sender<bool>,
    node: Child,
}

impl Link {
    /// Starts the computer with `folder` as the one its commands start in.
    pub fn start(fake_node: &Path, folder: &Path) -> Result<Link, Error> {
        let mut node = Command::new(fake_node)
            .arg(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut url = String::new();
        if let Some(said) = node.stdout.take() {
            BufReader::new(said).read_line(&mut url)?;
        }
        let (cut, is_cut) = watch::channel(false);
        let to: Arc<str> = url.trim().trim_start_matches("http://").into();
        let server = Server::start(move |socket, tls| {
            let (to, is_cut) = (Arc::clone(&to), is_cut.clone());
            async move {
                // How a connection ends, its two sides are told.
                let _ = carry(socket, tls, &to, is_cut).await;
            }
        });
        match server {
            Ok(server) => Ok(Link { server, cut, node }),
            Err(missing) => {
                node.kill()?;
                node.wait()?;
                Err(missing.into())
            }
        }
    }

    /// The host and port the connection is to reach. The host is a name.
    pub fn address(&self) -> String {
        self.server.named()
    }

    /// The content of an `/etc/hosts` that holds the name.
    pub fn hosts(&self) -> String {
        self.server.hosts()
    }

    /// Cuts the link, or joins it again.
    pub fn cut(&self, cut: bool) {
        self.cut.send_replace(cut);
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.node.kill();
        let _ = self.node.wait();
    }
}

/// Waits until the link is joined.
async fn joined(cut: &mut watch::Receiver<bool>) -> io::Result<()> {
    let joined = cut.wait_for(|cut| !cut).await;
    joined.map(|_| ()).map_err(io::Error::other)
}

async fn carry(
    socket: UnixStream,
    tls: TlsAcceptor,
    to: &str,
    mut cut: watch::Receiver<bool>,
) -> io::Result<()> {
    joined(&mut cut).await?;
    let (near_in, near_out) = tokio::io::split(tls.accept(socket).await?);
    let (far_in, far_out) = TcpStream::connect(to).await?.into_split();
    // An answer that is over ends the connection, and so does a caller that goes away.
    tokio::select! {
        result = pass(near_in, far_out, cut.clone()) => result,
        result = pass(far_in, near_out, cut) => result,
    }
}

async fn pass(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    mut cut: watch::Receiver<bool>,
) -> io::Result<()> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let read = from.read(&mut buffer).await?;
        joined(&mut cut).await?;
        if read == 0 {
            return to.shutdown().await;
        }
        to.write_all(&buffer[..read]).await?;
        to.flush().await?;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::time::timeout;

    use super::*;

    #[tokio::test]
    async fn what_is_sent_over_a_cut_link_arrives_after_it_is_joined() -> io::Result<()> {
        let (mut near, from) = tokio::io::duplex(64);
        let (to, mut far) = tokio::io::duplex(64);
        let (cut, is_cut) = watch::channel(true);
        tokio::spawn(pass(from, to, is_cut));
        let mut line = [0; 5];

        near.write_all(b"late\n").await?;
        let early = timeout(Duration::from_millis(100), far.read_exact(&mut line)).await;
        assert!(early.is_err());

        cut.send_replace(false);
        far.read_exact(&mut line).await?;
        assert_eq!(&line, b"late\n");
        Ok(())
    }
}
