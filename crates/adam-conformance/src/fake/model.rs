//! How the fake brain asks a model: over TLS through the endpoint `gateway`, at the URL of the
//! setting `model_url`.

use std::io;
use std::sync::Arc;

use adam_contract::plugin::v1alpha1::StartInfo;
use adam_contract::text::v1alpha1::Cause;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, ServerName};
use tokio_rustls::rustls::{ClientConfig, RootCertStore};

use crate::fake::{FakeError, Faults, text_setting};

/// The times it asks before it gives up.
const TRIES: u32 = 5;

/// The model of a fake brain.
#[derive(Debug)]
pub struct Model {
    /// The socket of the gateway.
    door: String,
    url: String,
    name: String,
    key: String,
}

impl Model {
    /// The model that the start names, or `None` for a brain that asks none.
    pub fn from(info: &StartInfo, key: Option<&str>) -> Option<Self> {
        let url = text_setting(info, "model_url")?;
        let door = info.endpoints.iter().find(|e| e.name == "gateway")?;
        let name = match &info.role {
            Some(adam_contract::plugin::v1alpha1::start_info::Role::Brain(brain)) => {
                brain.models.first().map(|model| model.name.clone())
            }
            _ => None,
        };
        Some(Self {
            door: door.path.clone(),
            url,
            name: name.unwrap_or_default(),
            key: key.unwrap_or_default().to_owned(),
        })
    }

    /// The scripts that the model wants run for this text, or why its API gives no answer.
    pub async fn scripts(
        &self,
        text: &str,
        faults: &Faults,
    ) -> Result<Result<Vec<String>, Cause>, FakeError> {
        if faults.has("goes-elsewhere") {
            let mut socket = UnixStream::connect(&self.door).await?;
            tunnel(&mut socket, "elsewhere.invalid:443").await?;
        }
        let url = self
            .url
            .strip_prefix("https://")
            .ok_or_else(|| io::Error::other("the setting model_url is not an https URL"))?;
        let (host, path) = url.split_once('/').unwrap_or((url, ""));
        let path = match path.trim_end_matches('/') {
            "" => String::new(),
            path => format!("/{path}"),
        };
        let body = json!({
            "model": self.name,
            "max_tokens": 8000,
            "stream": true,
            "messages": [{"role": "user", "content": [{"type": "text", "text": text}]}],
        })
        .to_string();
        let request = format!(
            "POST {path}/v1/messages HTTP/1.1\r\nhost: {host}\r\nx-api-key: {}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            self.key,
            body.len(),
        );
        for _ in 0..TRIES {
            let answer = self.send(host, request.as_bytes()).await?;
            if let Some(cause) = refusal(&answer) {
                let told = !faults.has("hides-the-cause");
                return Ok(Err(if told { cause } else { Cause::Other }));
            }
            match read(&answer, faults) {
                Some(scripts) => return Ok(Ok(scripts)),
                None if faults.has("gives-up") => break,
                None => tokio::time::sleep(super::brain::AGAIN).await,
            }
        }
        Ok(Ok(Vec::new()))
    }

    /// Sends the request over TLS through a tunnel of the gateway, and returns the answer. It is empty
    /// when the gateway refuses the tunnel.
    async fn send(&self, host: &str, request: &[u8]) -> Result<String, FakeError> {
        let mut socket = UnixStream::connect(&self.door).await?;
        let opened = tunnel(&mut socket, host).await?;
        if !opened.starts_with("HTTP/1.1 200 ") {
            return Ok(String::new());
        }
        let mut roots = RootCertStore::empty();
        let authorities = std::env::var_os("SSL_CERT_FILE")
            .ok_or_else(|| io::Error::other("SSL_CERT_FILE names no authority to trust"))?;
        for certificate in CertificateDer::pem_file_iter(authorities).map_err(io::Error::other)? {
            roots
                .add(certificate.map_err(io::Error::other)?)
                .map_err(io::Error::other)?;
        }
        let config = ClientConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
            .with_safe_default_protocol_versions()
            .map_err(io::Error::other)?
            .with_root_certificates(roots)
            .with_no_client_auth();
        let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
        let name = ServerName::try_from(name.to_owned()).map_err(io::Error::other)?;
        let mut socket = TlsConnector::from(Arc::new(config))
            .connect(name, socket)
            .await?;
        socket.write_all(request).await?;
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).await?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
    }
}

/// Asks the gateway for a connection to `<host>:<port>` and returns the head of its answer.
async fn tunnel(socket: &mut UnixStream, host: &str) -> io::Result<String> {
    let request = format!("CONNECT {host} HTTP/1.1\r\nhost: {host}\r\n\r\n");
    socket.write_all(request.as_bytes()).await?;
    let mut head = Vec::new();
    while !head.windows(4).any(|four| four == b"\r\n\r\n") {
        if socket.read_buf(&mut head).await? == 0 {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// Why the API does not take a request that asking again does not help.
fn refusal(answer: &str) -> Option<Cause> {
    let (head, body) = answer.split_once("\r\n\r\n")?;
    let status: u16 = head.split(' ').nth(1)?.parse().ok()?;
    let body: Value = serde_json::from_str(body).unwrap_or_default();
    let code = body["error"]["details"]["error_code"].as_str();
    match status {
        401 | 403 => Some(Cause::KeyRefused),
        402 => Some(Cause::BalanceEmpty),
        _ if code.is_some_and(|code| code.ends_with("spend_limit_reached")) => {
            Some(Cause::UsageLimit)
        }
        408 | 409 | 429 => None,
        400..=499 => Some(Cause::Other),
        _ => None,
    }
}

/// The scripts of a whole answer. `None`: ask again.
fn read(answer: &str, faults: &Faults) -> Option<Vec<String>> {
    if !answer.starts_with("HTTP/1.1 200 ") {
        return None;
    }
    let mut scripts = Vec::new();
    let mut stop = None;
    let mut whole = false;
    for data in answer
        .lines()
        .filter_map(|line| line.strip_prefix("data: "))
    {
        let event: Value = serde_json::from_str(data).ok()?;
        if let Some(input) = event["delta"]["partial_json"].as_str() {
            let input: Value = serde_json::from_str(input).ok()?;
            scripts.push(input["command"].as_str()?.to_owned());
        }
        stop = event["delta"]["stop_reason"]
            .as_str()
            .map(str::to_owned)
            .or(stop);
        whole |= event["type"] == "message_stop";
    }
    let cut = stop.as_deref() == Some("max_tokens") && !faults.has("runs-cut-off-answers");
    (whole && !cut).then_some(scripts)
}
