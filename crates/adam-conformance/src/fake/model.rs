//! How the fake brain asks a model: over plain HTTP through the endpoint `gateway`, at the URL of the
//! setting `model_url`.

use adam_contract::plugin::v1alpha1::StartInfo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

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

    /// The scripts that the model wants run for this text.
    pub async fn scripts(&self, text: &str, faults: &Faults) -> Result<Vec<String>, FakeError> {
        if faults.has("goes-elsewhere") {
            let request = "CONNECT elsewhere.invalid:443 HTTP/1.1\r\n\r\n";
            self.send(request.as_bytes()).await?;
        }
        let body = json!({
            "model": self.name,
            "max_tokens": 8000,
            "stream": true,
            "messages": [{"role": "user", "content": [{"type": "text", "text": text}]}],
        })
        .to_string();
        let request = format!(
            "POST {}/v1/messages HTTP/1.1\r\nhost: model\r\nx-api-key: {}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            self.url,
            self.key,
            body.len(),
        );
        for _ in 0..TRIES {
            let answer = self.send(request.as_bytes()).await?;
            match read(&answer, faults) {
                Some(scripts) => return Ok(scripts),
                None if faults.has("gives-up") => break,
                None => tokio::time::sleep(super::brain::AGAIN).await,
            }
        }
        Ok(Vec::new())
    }

    async fn send(&self, request: &[u8]) -> Result<String, FakeError> {
        let mut socket = UnixStream::connect(&self.door).await?;
        socket.write_all(request).await?;
        let mut answer = Vec::new();
        socket.read_to_end(&mut answer).await?;
        Ok(String::from_utf8_lossy(&answer).into_owned())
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
