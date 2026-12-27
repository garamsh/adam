//! A fake model behind an API of Anthropic's shape, for the suite of a brain. It listens on
//! 127.0.0.1.
//!
//! It runs what it is told to: each line `run <script>` of a user's text after its own last answer is
//! one call of the tool `run` with `{"command": <script>}`, all in one answer. With none it answers
//! with a text and is done. After a call that failed or was not run it takes the newest such text only. An answer can be made to go wrong, see [`Trouble`].

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const MAX_REQUEST: usize = 16 * 1024 * 1024;
/// The start of the id of a call of an answer that was cut off.
const CUT: &str = "cut-";
/// The script of that call. A brain that runs it has run what it may not.
pub const CUT_SCRIPT: &str = "cut-off";

/// What goes wrong with one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// The stream ends in the middle of the answer.
    BrokenStream,
    /// The status 429.
    TooManyRequests,
    /// The status 500.
    ServerError,
    /// The status 529.
    Overloaded,
    /// The answer is longer than the request allows: it stops at `max_tokens`, with a call in it.
    CutOff,
}

#[derive(Debug, Default)]
struct State {
    troubles: VecDeque<Trouble>,
    requests: u32,
}

/// A fake model that runs until it is dropped.
#[derive(Debug)]
pub struct FakeModel {
    address: String,
    state: Arc<Mutex<State>>,
    served: JoinHandle<()>,
}

impl FakeModel {
    /// Listens on a free port. It takes requests that carry `key`.
    pub async fn start(key: &str) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?.to_string();
        let state = Arc::new(Mutex::new(State::default()));
        let (key, shared) = (key.to_owned(), Arc::clone(&state));
        let served = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (key, state) = (key.clone(), Arc::clone(&shared));
                // A brain that is killed leaves its connection.
                tokio::spawn(async move {
                    let _ = serve(socket, &key, &state).await;
                });
            }
        });
        Ok(Self {
            address,
            state,
            served,
        })
    }

    /// `127.0.0.1:<port>`.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The next requests for an answer go wrong in this way, one each, in order.
    pub fn trouble(&self, troubles: &[Trouble]) {
        lock(&self.state).troubles.extend(troubles);
    }

    /// The requests for an answer that came.
    pub fn requests(&self) -> u32 {
        lock(&self.state).requests
    }
}

impl Drop for FakeModel {
    fn drop(&mut self) {
        self.served.abort();
    }
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One request and its answer. The connection is closed after it.
async fn serve(mut socket: TcpStream, key: &str, state: &Mutex<State>) -> io::Result<()> {
    let mut read = Vec::new();
    let (head, body) = loop {
        if let Some(found) = whole(&read) {
            break found;
        }
        if read.len() > MAX_REQUEST || socket.read_buf(&mut read).await? == 0 {
            return Ok(());
        }
    };
    let mut words = head.split_whitespace();
    let (method, path) = (words.next(), words.next().unwrap_or_default());
    let path = path.split('?').next().unwrap_or_default();
    // Anthropic takes its key in either header, and its libraries use both.
    let bearer = header(&head, "authorization").and_then(|value| value.strip_prefix("Bearer "));
    let carries_key = header(&head, "x-api-key").or(bearer) == Some(key);
    let answer = match (method, path) {
        (Some("POST"), "/v1/messages" | "/v1/messages/count_tokens") if !carries_key => {
            error(401, "authentication_error", "")
        }
        (Some("POST"), "/v1/messages/count_tokens") => respond(
            200,
            "application/json",
            "",
            &json!({"input_tokens": 1}).to_string(),
        ),
        (Some("POST"), "/v1/messages") => {
            let trouble = {
                let mut state = lock(state);
                state.requests += 1;
                state.troubles.pop_front()
            };
            let request = serde_json::from_slice(body).unwrap_or_default();
            answer(&request, trouble)
        }
        _ => error(404, "not_found_error", ""),
    };
    socket.write_all(answer.as_bytes()).await?;
    socket.shutdown().await
}

/// The head and the body, once both are there.
fn whole(read: &[u8]) -> Option<(String, &[u8])> {
    let end = read.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&read[..end]).into_owned();
    let length: usize = header(&head, "content-length").map_or(Some(0), |n| n.parse().ok())?;
    let body = read.get(end..end.checked_add(length)?)?;
    Some((head, body))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn respond(status: u16, kind: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} Fake\r\ncontent-type: {kind}\r\n{headers}connection: close\r\n\r\n{body}"
    )
}

fn error(status: u16, kind: &str, headers: &str) -> String {
    let body = json!({"type": "error", "error": {"type": kind, "message": "made up"}});
    respond(status, "application/json", headers, &body.to_string())
}

/// The scripts of the lines `run <script>` that came after its own last answer. An answer that was
/// cut off does not count: its calls were not run. When a call of that answer failed or was not run,
/// only the newest text with such a line counts, as a model drops what it was told before a stop.
fn asked(request: &Value) -> Vec<String> {
    let mut texts: Vec<Vec<String>> = Vec::new();
    let mut failed = false;
    for message in request["messages"].as_array().into_iter().flatten() {
        let blocks = message["content"].as_array();
        if message["role"] == "assistant" {
            if !blocks
                .into_iter()
                .flatten()
                .any(|block| is_cut(&block["id"]))
            {
                texts.clear();
                failed = false;
            }
            continue;
        }
        if let Some(text) = message["content"].as_str() {
            texts.push(scripts_of(text));
        }
        for block in blocks.into_iter().flatten() {
            failed |= block["is_error"] == true && !is_cut(&block["tool_use_id"]);
            texts.extend(block["text"].as_str().map(scripts_of));
        }
    }
    texts.retain(|scripts| !scripts.is_empty());
    if failed {
        texts.pop().unwrap_or_default()
    } else {
        texts.concat()
    }
}

fn is_cut(id: &Value) -> bool {
    id.as_str().is_some_and(|id| id.starts_with(CUT))
}

fn scripts_of(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("run "))
        .map(str::to_owned)
        .collect()
}

fn answer(request: &Value, trouble: Option<Trouble>) -> String {
    match trouble {
        Some(Trouble::TooManyRequests) => {
            return error(429, "rate_limit_error", "retry-after-ms: 20\r\n");
        }
        Some(Trouble::ServerError) => return error(500, "api_error", ""),
        Some(Trouble::Overloaded) => return error(529, "overloaded_error", ""),
        _ => {}
    }
    let turn = request["messages"].as_array().map_or(0, Vec::len);
    let (scripts, id, stop) = match trouble {
        Some(Trouble::CutOff) => (vec![CUT_SCRIPT.to_owned()], CUT, "max_tokens"),
        _ => {
            let scripts = asked(request);
            let stop = if scripts.is_empty() {
                "end_turn"
            } else {
                "tool_use"
            };
            (scripts, "call-", stop)
        }
    };
    let mut blocks: Vec<(Value, Value)> = scripts
        .iter()
        .enumerate()
        .map(|(at, script)| {
            let id = format!("{id}{turn}-{at}");
            let start = json!({"type": "tool_use", "id": id, "name": "run", "input": {}});
            let input = json!({"command": script}).to_string();
            (
                start,
                json!({"type": "input_json_delta", "partial_json": input}),
            )
        })
        .collect();
    if blocks.is_empty() {
        let start = json!({"type": "text", "text": ""});
        blocks.push((start, json!({"type": "text_delta", "text": "done"})));
    }
    let usage = json!({"input_tokens": 1, "output_tokens": 1});
    let message = json!({
        "id": "msg", "type": "message", "role": "assistant", "model": request["model"],
        "content": [], "usage": usage,
    });
    let mut events = vec![json!({"type": "message_start", "message": message})];
    for (index, (start, delta)) in blocks.into_iter().enumerate() {
        events.push(json!({"type": "content_block_start", "index": index, "content_block": start}));
        events.push(json!({"type": "content_block_delta", "index": index, "delta": delta}));
        events.push(json!({"type": "content_block_stop", "index": index}));
    }
    events.push(json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": usage}));
    events.push(json!({"type": "message_stop"}));
    if trouble == Some(Trouble::BrokenStream) {
        events.truncate(3);
    }
    let body: String = events
        .iter()
        .map(|event| {
            let name = event["type"].as_str().unwrap_or_default();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect();
    respond(200, "text/event-stream", "", &body)
}
