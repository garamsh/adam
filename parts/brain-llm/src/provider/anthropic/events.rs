//! The events of a streamed message, put together into one answer. The answer is kept as it came,
//! block by block, so that it can be sent back unchanged.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

use super::super::{Call, Reply, Stop, Usage};

/// Lines of `text/event-stream`, cut into the data of each event.
#[derive(Default)]
pub(super) struct Lines {
    pending: Vec<u8>,
    data: Vec<u8>,
}

impl Lines {
    /// Takes the next bytes and returns the data of each event that they end.
    pub(super) fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut start = 0;
        while let Some(length) = self.pending[start..].iter().position(|b| *b == b'\n') {
            let line = &self.pending[start..start + length];
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            start += length + 1;
            if line.is_empty() {
                if !self.data.is_empty() {
                    events.push(std::mem::take(&mut self.data));
                }
            } else if let Some(data) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
            }
        }
        self.pending.drain(..start);
        events
    }
}

/// What the API says went wrong, in a body or inside a stream.
#[derive(Default, Deserialize)]
pub(super) struct ApiError {
    #[serde(rename = "type", default)]
    pub(super) kind: String,
    #[serde(default)]
    pub(super) details: Option<Details>,
}

#[derive(Deserialize)]
pub(super) struct Details {
    #[serde(default)]
    pub(super) error_code: Option<String>,
}

/// What one event means to the caller.
pub(super) enum Step {
    /// More is to come.
    More,
    /// The answer is whole.
    Whole,
    /// The API reports an error.
    Failed(ApiError),
}

type Fields = BTreeMap<String, Box<RawValue>>;

/// A block of the answer while its pieces come.
struct Part {
    fields: Fields,
    text: BTreeMap<&'static str, String>,
    input: String,
}

/// The answer so far.
#[derive(Default)]
pub(super) struct Message {
    parts: Vec<Part>,
    stop_reason: Option<String>,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    content_block: Option<Fields>,
    #[serde(default)]
    delta: Option<Value>,
    #[serde(default)]
    message: Option<Value>,
    #[serde(default)]
    usage: Option<Value>,
    #[serde(default)]
    error: Option<ApiError>,
}

/// An event that does not fit what came before.
pub(super) struct Unreadable;

impl Message {
    /// Takes one event. An event of a kind that is not known is passed over.
    pub(super) fn take(&mut self, data: &[u8], used: &mut Usage) -> Result<Step, Unreadable> {
        let event: Event = serde_json::from_slice(data).map_err(|_| Unreadable)?;
        match event.kind.as_str() {
            "message_start" => count(event.message.as_ref().map(|m| &m["usage"]), used),
            "content_block_start" => {
                let fields = event.content_block.ok_or(Unreadable)?;
                if event.index != Some(self.parts.len()) {
                    return Err(Unreadable);
                }
                self.parts.push(Part {
                    fields,
                    text: BTreeMap::new(),
                    input: String::new(),
                });
            }
            "content_block_delta" => {
                let part = event.index.and_then(|i| self.parts.get_mut(i));
                let (part, delta) = part.zip(event.delta).ok_or(Unreadable)?;
                let (field, from) = match delta["type"].as_str() {
                    Some("text_delta") => ("text", "text"),
                    Some("thinking_delta") => ("thinking", "thinking"),
                    Some("signature_delta") => ("signature", "signature"),
                    Some("input_json_delta") => {
                        part.input
                            .push_str(delta["partial_json"].as_str().ok_or(Unreadable)?);
                        return Ok(Step::More);
                    }
                    _ => return Ok(Step::More),
                };
                let piece = delta[from].as_str().ok_or(Unreadable)?;
                let start = string(&part.fields, field);
                part.text.entry(field).or_insert(start).push_str(piece);
            }
            "message_delta" => {
                if let Some(reason) = event.delta.as_ref().and_then(|d| d["stop_reason"].as_str()) {
                    self.stop_reason = Some(reason.to_owned());
                }
                count(event.usage.as_ref(), used);
            }
            "message_stop" => return Ok(Step::Whole),
            "error" => return Ok(Step::Failed(event.error.unwrap_or_default())),
            _ => {}
        }
        Ok(Step::More)
    }

    /// The whole answer, or nothing when it ended for a reason that is not known.
    pub(super) fn reply(self) -> Option<Reply> {
        let stop = match self.stop_reason.as_deref()? {
            "end_turn" | "tool_use" | "stop_sequence" => Stop::Done,
            "max_tokens" | "model_context_window_exceeded" => Stop::CutOff,
            "refusal" => Stop::Refused,
            _ => return None,
        };
        let (mut text, mut calls, mut content) = (String::new(), Vec::new(), Vec::new());
        for mut part in self.parts {
            for (field, whole) in std::mem::take(&mut part.text) {
                part.fields.insert(field.to_owned(), raw(&whole)?);
            }
            match string(&part.fields, "type").as_str() {
                "text" => {
                    let words = string(&part.fields, "text");
                    // The API refuses an empty block of text that is sent back.
                    if words.trim().is_empty() {
                        continue;
                    }
                    text.push_str(&words);
                }
                "tool_use" => {
                    let input = match (part.input.is_empty(), part.fields.get("input")) {
                        (true, Some(given)) => given.get().to_owned(),
                        (true, None) => "{}".to_owned(),
                        (false, _) => std::mem::take(&mut part.input),
                    };
                    // An input that was cut off is no JSON: the call is kept, and sent back empty.
                    let sent = RawValue::from_string(input.clone())
                        .or_else(|_| RawValue::from_string("{}".to_owned()))
                        .ok()?;
                    part.fields.insert("input".to_owned(), sent);
                    calls.push(Call {
                        id: string(&part.fields, "id"),
                        name: string(&part.fields, "name"),
                        input,
                    });
                }
                _ => {}
            }
            content.push(part.fields);
        }
        let content = serde_json::to_string(&content).ok()?;
        Some(Reply {
            raw: format!(r#"{{"role":"assistant","content":{content}}}"#),
            text,
            calls,
            stop,
        })
    }
}

fn string(fields: &Fields, name: &str) -> String {
    fields
        .get(name)
        .and_then(|value| serde_json::from_str(value.get()).ok())
        .unwrap_or_default()
}

fn raw(text: &str) -> Option<Box<RawValue>> {
    serde_json::value::to_raw_value(text).ok()
}

/// The counts of the API are of the whole answer so far: a later one takes the place of an earlier.
fn count(usage: Option<&Value>, used: &mut Usage) {
    let Some(usage) = usage else { return };
    for (name, field) in [
        ("input_tokens", &mut used.input),
        ("cache_creation_input_tokens", &mut used.cache_write),
        ("cache_read_input_tokens", &mut used.cache_read),
        ("output_tokens", &mut used.output),
    ] {
        if let Some(count) = usage[name].as_u64() {
            *field = count;
        }
    }
}
