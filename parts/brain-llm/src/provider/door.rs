//! The way out of the brain's box: its gateway, an HTTP proxy on a Unix socket.

use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

use rustls::ClientConfig;
use rustls::crypto::aws_lc_rs;
use rustls::pki_types::ServerName;
use rustls_platform_verifier::BuilderVerifierExt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

const MAX_ANSWER: usize = 8 * 1024;

/// Why there is no connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DialError {
    /// The gateway does not let the address be reached.
    #[error("the box's gateway refused the address")]
    Blocked,
    /// It could not be reached.
    #[error("the API cannot be reached")]
    Unreachable,
}

/// Opens connections to a model's API.
pub trait Dial {
    /// One connection, ready for HTTP.
    type Connection: AsyncRead + AsyncWrite + Unpin;

    /// Opens one to `host` and `port`.
    ///
    /// # Errors
    ///
    /// When there is none.
    fn dial(
        &self,
        host: &str,
        port: u16,
    ) -> impl Future<Output = Result<Self::Connection, DialError>>;
}

/// Connections through the box's gateway, with TLS to the far end, so the gateway sees no key. The
/// proxies that the environment names are not read.
pub struct Gateway {
    path: PathBuf,
    tls: TlsConnector,
}

impl Gateway {
    /// The gateway on the socket at `path`. The far end is trusted as the system's authorities say.
    ///
    /// # Errors
    ///
    /// When the system's authorities cannot be used.
    pub fn new(path: PathBuf) -> io::Result<Self> {
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .and_then(BuilderVerifierExt::with_platform_verifier)
            .map_err(io::Error::other)?
            .with_no_client_auth();
        Ok(Self {
            path,
            tls: TlsConnector::from(Arc::new(config)),
        })
    }

    async fn open(&self, host: &str, port: u16) -> io::Result<Option<UnixStream>> {
        let mut socket = UnixStream::connect(&self.path).await?;
        let connect = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n\r\n");
        socket.write_all(connect.as_bytes()).await?;
        // One byte at a time, so that nothing after the answer is taken.
        let mut answer = Vec::new();
        while !answer.ends_with(b"\r\n\r\n") {
            if answer.len() >= MAX_ANSWER {
                return Err(io::ErrorKind::InvalidData.into());
            }
            answer.push(socket.read_u8().await?);
        }
        let status = answer.split(|byte| *byte == b' ').nth(1);
        match status {
            Some(b"403") => Ok(None),
            Some([b'2', _, _]) => Ok(Some(socket)),
            _ => Err(io::ErrorKind::InvalidData.into()),
        }
    }
}

impl Dial for Gateway {
    type Connection = TlsStream<UnixStream>;

    async fn dial(&self, host: &str, port: u16) -> Result<Self::Connection, DialError> {
        let socket = self
            .open(host, port)
            .await
            .map_err(|_| DialError::Unreachable)?
            .ok_or(DialError::Blocked)?;
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        let name = ServerName::try_from(bare.to_owned()).map_err(|_| DialError::Unreachable)?;
        self.tls
            .connect(name, socket)
            .await
            .map_err(|_| DialError::Unreachable)
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::UnixListener;

    use super::*;

    /// A gateway that answers one CONNECT with `status` and returns the request and what followed.
    async fn dial_against(status: &str) -> (DialError, String, Vec<u8>) {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("gateway");
        let listener = UnixListener::bind(&path).unwrap();
        let gateway = Gateway::new(path).unwrap();
        let serve = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await.unwrap());
            }
            let answer = format!("HTTP/1.1 {status}\r\n\r\n");
            socket.write_all(answer.as_bytes()).await.unwrap();
            let mut after = vec![0; 1];
            let read = socket.read(&mut after).await.unwrap();
            after.truncate(read);
            (String::from_utf8(head).unwrap(), after)
        };
        let (dialed, (head, after)) = tokio::join!(gateway.dial("model.test", 443), serve);
        (dialed.err().unwrap(), head, after)
    }

    #[tokio::test]
    async fn a_refusal_of_the_gateway_is_told_apart() {
        let (error, head, _) = dial_against("403 Forbidden").await;
        assert_eq!(error, DialError::Blocked);
        assert!(head.starts_with("CONNECT model.test:443 HTTP/1.1\r\n"));
        let (error, ..) = dial_against("502 Bad Gateway").await;
        assert_eq!(error, DialError::Unreachable);
    }

    #[tokio::test]
    async fn tls_starts_once_the_gateway_agrees() {
        let (error, _, after) = dial_against("200 Connection established").await;
        assert_eq!(error, DialError::Unreachable);
        // The first byte of a TLS handshake.
        assert_eq!(after, [0x16]);
    }
}
