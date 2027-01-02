//! A fake model behind an API of Anthropic's shape, for the suite of a brain. It listens on
//! 127.0.0.1, over TLS as [`HOST`] for the suite and over plain HTTP where it is served alone.
//!
//! It does what it is told to: each line `run <script>` of a user's text after its own last answer is
//! one call of the tool `run` with `{"command": <script>}`, and each line `call <tool> <arguments>`,
//! with the arguments as one JSON object, is one call of that tool, all in one answer. With none it
//! answers with a text and is done. After a call that failed or was not run it takes the newest such text only. An answer can be made to go wrong, see [`Trouble`].

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;

/// The name of the model that is served over TLS. No name server knows it: the fake gateway leads it
/// to this machine.
pub const HOST: &str = "model.test";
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
    /// The status 401.
    KeyRefused,
    /// The status 402.
    BalanceEmpty,
    /// The status 429 with the code of a spending limit, which asking again does not end.
    SpendLimit,
    /// The status 404, which says nothing of the account.
    Rejected,
    /// The answer is longer than the request allows: it stops at `max_tokens`, with a call in it.
    CutOff,
    /// No answer at all: the connection stays and says nothing.
    Silence,
}

#[derive(Debug, Default)]
struct State {
    troubles: VecDeque<Trouble>,
    requests: u32,
    /// The bodies of the requests that told the model something.
    told: Vec<Vec<u8>>,
}

/// A fake model that runs until it is dropped.
#[derive(Debug)]
pub struct FakeModel {
    address: String,
    state: Arc<Mutex<State>>,
    served: JoinHandle<()>,
}

impl FakeModel {
    /// Listens on a free port for plain HTTP. It takes requests that carry `key`.
    pub async fn start(key: &str) -> io::Result<Self> {
        Self::listen(key, None).await
    }

    /// Listens on a free port for TLS, as [`HOST`]. With it comes the certificate, in PEM, of the
    /// authority that was made to sign it.
    pub async fn start_tls(key: &str) -> io::Result<(Self, String)> {
        let (acceptor, authority) = certificates().map_err(io::Error::other)?;
        Ok((Self::listen(key, Some(acceptor)).await?, authority))
    }

    async fn listen(key: &str, tls: Option<TlsAcceptor>) -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?.to_string();
        let state = Arc::new(Mutex::new(State::default()));
        let (key, shared) = (key.to_owned(), Arc::clone(&state));
        let served = tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (key, state, tls) = (key.clone(), Arc::clone(&shared), tls.clone());
                // A brain that is killed leaves its connection.
                tokio::spawn(async move {
                    let _ = match tls {
                        Some(tls) => match tls.accept(socket).await {
                            Ok(socket) => serve(socket, &key, &state).await,
                            Err(error) => Err(error),
                        },
                        None => serve(socket, &key, &state).await,
                    };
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

    /// Whether a request for an answer after the first `after` of them held `text`.
    pub fn told(&self, text: &str, after: u32) -> bool {
        let state = lock(&self.state);
        let after = usize::try_from(after).unwrap_or(usize::MAX);
        let mut since = state.told.iter().skip(after);
        since.any(|body| body.windows(text.len()).any(|at| at == text.as_bytes()))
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

/// A new authority and what it signed for [`HOST`].
fn certificates() -> Result<(TlsAcceptor, String), Box<dyn std::error::Error + Send + Sync>> {
    let mut authority = CertificateParams::new(Vec::<String>::new())?;
    authority.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let authority_key = KeyPair::generate()?;
    let pem = authority.self_signed(&authority_key)?.pem();
    let key = KeyPair::generate()?;
    let signed = CertificateParams::new(vec![HOST.to_owned()])?
        .signed_by(&key, &Issuer::new(authority, authority_key))?;
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![signed.der().clone()],
            PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )?;
    Ok((TlsAcceptor::from(Arc::new(config)), pem))
}

/// One request and its answer. The connection is closed after it.
async fn serve(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    key: &str,
    state: &Mutex<State>,
) -> io::Result<()> {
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
                state.told.push(body.to_vec());
                state.troubles.pop_front()
            };
            if trouble == Some(Trouble::Silence) {
                // Until the asker gives up: this connection's task has nothing else to do.
                let mut rest = [0; 1];
                while socket.read(&mut rest).await? > 0 {}
                return Ok(());
            }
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
    let error = json!({"type": kind, "message": "made up"});
    respond_error(status, headers, &error)
}

fn respond_error(status: u16, headers: &str, error: &Value) -> String {
    let body = json!({"type": "error", "error": error});
    respond(status, "application/json", headers, &body.to_string())
}

/// A call that the model was told to make: the tool and its arguments.
type Call = (String, Value);

/// The calls of the lines that came after its own last answer. An answer that was cut off does not
/// count: its calls were not run. When a call of that answer failed or was not run, only the newest
/// text with such a line counts, as a model drops what it was told before a stop.
fn asked(request: &Value) -> Vec<Call> {
    let mut texts: Vec<Vec<Call>> = Vec::new();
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
            texts.push(calls_of(text));
        }
        for block in blocks.into_iter().flatten() {
            failed |= block["is_error"] == true && !is_cut(&block["tool_use_id"]);
            texts.extend(block["text"].as_str().map(calls_of));
        }
    }
    texts.retain(|calls| !calls.is_empty());
    if failed {
        texts.pop().unwrap_or_default()
    } else {
        texts.concat()
    }
}

fn is_cut(id: &Value) -> bool {
    id.as_str().is_some_and(|id| id.starts_with(CUT))
}

fn calls_of(text: &str) -> Vec<Call> {
    text.lines().filter_map(call_of).collect()
}

/// A line that is none of the two forms, as one with arguments that are no JSON object, is no call.
fn call_of(line: &str) -> Option<Call> {
    if let Some(script) = line.strip_prefix("run ") {
        return Some(run_of(script));
    }
    let (tool, arguments) = line.strip_prefix("call ")?.split_once(' ')?;
    let arguments: Value = serde_json::from_str(arguments).ok()?;
    arguments.is_object().then(|| (tool.to_owned(), arguments))
}

fn run_of(script: &str) -> Call {
    ("run".to_owned(), json!({"command": script}))
}

fn answer(request: &Value, trouble: Option<Trouble>) -> String {
    match trouble {
        Some(Trouble::TooManyRequests) => {
            return error(429, "rate_limit_error", "retry-after-ms: 20\r\n");
        }
        Some(Trouble::ServerError) => return error(500, "api_error", ""),
        Some(Trouble::Overloaded) => return error(529, "overloaded_error", ""),
        Some(Trouble::KeyRefused) => return error(401, "authentication_error", ""),
        Some(Trouble::BalanceEmpty) => return error(402, "billing_error", ""),
        Some(Trouble::Rejected) => return error(404, "not_found_error", ""),
        Some(Trouble::SpendLimit) => {
            let details = json!({"error_code": "enforced_spend_limit_reached"});
            let error =
                json!({"type": "rate_limit_error", "message": "made up", "details": details});
            return respond_error(429, "", &error);
        }
        _ => {}
    }
    let turn = request["messages"].as_array().map_or(0, Vec::len);
    let (calls, id, stop) = match trouble {
        Some(Trouble::CutOff) => (vec![run_of(CUT_SCRIPT)], CUT, "max_tokens"),
        _ => {
            let calls = asked(request);
            let stop = if calls.is_empty() {
                "end_turn"
            } else {
                "tool_use"
            };
            (calls, "call-", stop)
        }
    };
    let mut blocks: Vec<(Value, Value)> = calls
        .iter()
        .enumerate()
        .map(|(at, (tool, arguments))| {
            let id = format!("{id}{turn}-{at}");
            let start = json!({"type": "tool_use", "id": id, "name": tool, "input": {}});
            let input = arguments.to_string();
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
