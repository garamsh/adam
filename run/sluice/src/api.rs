//! The control API of sluice over its Unix socket, as much of it as this crate uses.

use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use http_body_util::{BodyExt as _, Full, Limited};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Method, Request};
use hyper_util::rt::TokioIo;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::net::UnixStream;

use crate::SluiceError;

/// The most of an answer that is read.
const MAX_ANSWER: usize = 1 << 20;

#[derive(Serialize)]
pub(crate) struct Table {
    pub instance: String,
    /// None of its own: sluice has those that it always forbids.
    pub forbidden: [String; 0],
    pub workspaces: Vec<Workspace>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<SealedSecret>,
}

#[derive(Serialize)]
pub(crate) struct Workspace {
    pub id: String,
    pub socket: PathBuf,
    pub hosts: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub internal: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Binding>,
}

#[derive(Serialize)]
pub(crate) struct Binding {
    pub placeholder: String,
    pub secret: SecretRef,
}

#[derive(Clone, Serialize)]
pub(crate) struct SecretRef {
    pub caller: String,
    pub name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SealedSecret {
    #[serde(flatten)]
    pub named: SecretRef,
    pub hosts: Vec<String>,
    pub sealed: String,
    pub key_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct Health {
    pub version: String,
    pub instance: String,
    pub table: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Key {
    pub id: String,
    /// In standard base64.
    public_key: String,
}

impl Key {
    pub(crate) fn public(&self) -> Result<Vec<u8>, SluiceError> {
        STANDARD
            .decode(&self.public_key)
            .map_err(|error| unanswered(&error))
    }
}

#[derive(Deserialize)]
struct Keys {
    keys: Vec<Key>,
}

#[derive(Deserialize)]
struct Authority {
    certificate: String,
}

#[derive(Deserialize)]
struct ErrorAnswer {
    message: String,
}

fn unanswered(error: &dyn std::fmt::Display) -> SluiceError {
    SluiceError::Unanswered(error.to_string())
}

/// Speaks to whichever listens on the control socket. Each call has a connection of its own; the
/// caller bounds its time.
#[derive(Debug)]
pub(crate) struct Client {
    pub socket: PathBuf,
}

impl Client {
    pub(crate) async fn health(&self) -> Result<Health, SluiceError> {
        self.read("/v1/health").await
    }

    pub(crate) async fn keys(&self) -> Result<Vec<Key>, SluiceError> {
        Ok(self.read::<Keys>("/v1/keys").await?.keys)
    }

    /// The CA of a box's id, in PEM.
    pub(crate) async fn authority(&self, id: &str) -> Result<String, SluiceError> {
        let path = format!("/v1/workspaces/{id}/ca");
        Ok(self.read::<Authority>(&path).await?.certificate)
    }

    pub(crate) async fn set_table(&self, table: &Table) -> Result<(), SluiceError> {
        let body = serde_json::to_vec(table).map_err(|error| unanswered(&error))?;
        self.call(Method::PUT, "/v1/table", body).await.map(drop)
    }

    async fn read<T: DeserializeOwned>(&self, path: &str) -> Result<T, SluiceError> {
        let answer = self.call(Method::GET, path, Vec::new()).await?;
        serde_json::from_slice(&answer).map_err(|error| unanswered(&error))
    }

    async fn call(&self, method: Method, path: &str, body: Vec<u8>) -> Result<Bytes, SluiceError> {
        let stream = UnixStream::connect(&self.socket)
            .await
            .map_err(|error| unanswered(&error))?;
        let (mut sender, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|error| unanswered(&error))?;
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header("host", "egress");
        if !body.is_empty() {
            request = request.header("content-type", "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body)))
            .map_err(|error| unanswered(&error))?;
        let answer = async {
            let response = sender
                .send_request(request)
                .await
                .map_err(|error| unanswered(&error))?;
            let status = response.status();
            let body = Limited::new(response.into_body(), MAX_ANSWER)
                .collect()
                .await
                .map_err(|error| unanswered(&error))?
                .to_bytes();
            if status.is_client_error() || status.is_server_error() {
                let message = serde_json::from_slice::<ErrorAnswer>(&body)
                    .ok()
                    .map(|answer| answer.message)
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| status.canonical_reason().unwrap_or("").to_owned());
                return Err(SluiceError::Refused {
                    status: status.as_u16(),
                    message,
                });
            }
            Ok(body)
        };
        tokio::pin!(answer);
        tokio::pin!(connection);
        // The connection carries the bytes of the answer, so it is driven while that is awaited.
        tokio::select! {
            biased;
            answered = &mut answer => answered,
            _ = &mut connection => answer.await,
        }
    }
}
