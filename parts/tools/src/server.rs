//! One tool server over MCP's Streamable HTTP, with the SDK of MCP. Another part that speaks to such a
//! server uses this and not a way of its own.

use std::collections::{HashMap, HashSet};
use std::error::Error as StdError;
use std::sync::Arc;
use std::time::Duration;

use adam_sdk::kinds::tools::{CallEnd, Part, Reason, Tool, ToolList};
use adam_sdk::tunnel::Tunnel;
use reqwest::header::{HeaderName, HeaderValue};
use rmcp::model::{
    CallToolRequest, CallToolRequestParams, CancelledNotificationParam, ClientCapabilities,
    ClientRequest, ContentBlock, Implementation, InitializeRequestParams, ListToolsRequest,
    PaginatedRequestParams, ProtocolVersion, ResourceContents, ServerResult, SubscriptionFilter,
};
use rmcp::service::{
    ClientInitializeError, ClientLifecycleMode, NotificationContext, PeerRequestOptions,
    RoleClient, RunningService, ServiceError, serve_client_with_lifecycle,
};
use rmcp::transport::streamable_http_client::{
    StreamableHttpClientTransport, StreamableHttpClientTransportConfig, StreamableHttpError,
};
use rmcp::transport::{UnixSocketHttpClient, common::unix_socket::UnixSocketError};
use rmcp::{ClientHandler, Peer};
use serde_json::Value;
use tokio::sync::{Notify, RwLock, oneshot};
use tokio::task::JoinSet;

use crate::Error;
use crate::settings::Settings;

/// The most bytes of a list, and of one tool's description.
const MAX_LIST: usize = 8 << 20;
const MAX_DESCRIPTION: usize = 64 << 10;
/// The most bytes of the parts and the structured value of an answer, and of what a server asked.
/// The end of a call has to fit one word to the core.
const MAX_ANSWER: usize = 960 << 10;
/// The most bytes of one response or one event that are read.
const MAX_RESPONSE: usize = 64 << 20;
const MAX_PAGES: usize = 1000;
/// The most calls that the core has open on the device at once.
pub(crate) const MAX_CALLS: u32 = 64;
/// The most requests to the server at once: room for every call, the word that cancels it, and the
/// list. A list that waited behind the calls would end their session.
const MAX_REQUESTS: usize = 4 * MAX_CALLS as usize;
const MAX_NAME: usize = 1 << 10;
const MAX_SAID: usize = 1 << 10;
/// How long opening a session or asking for the list may take.
pub const REACH: Duration = Duration::from_secs(30);

/// Why a call has no answer.
#[derive(Debug)]
pub enum Failed {
    /// It did not run, and why.
    Refused {
        reason: Reason,
        message: String,
        asked: String,
    },
    /// The request did not leave.
    NotSent,
    /// It may have run.
    Unknown(String),
}

fn refused(reason: Reason, message: impl Into<String>) -> Failed {
    Failed::Refused {
        reason,
        message: message.into(),
        asked: String::new(),
    }
}

/// The start of a text, at most `size` bytes and whole characters.
fn start(text: &str, size: usize) -> &str {
    &text[..text.floor_char_boundary(size)]
}

#[derive(Clone)]
struct Handler(Arc<Notify>);

impl ClientHandler for Handler {
    fn get_info(&self) -> InitializeRequestParams {
        // Nothing is offered to the server.
        InitializeRequestParams::new(
            ClientCapabilities::default(),
            Implementation::new("adam-tools", env!("CARGO_PKG_VERSION")),
        )
        .with_protocol_version(ProtocolVersion::V_2025_11_25)
    }

    async fn on_tool_list_changed(&self, _: NotificationContext<RoleClient>) {
        self.0.notify_one();
    }
}

/// Where the server is.
pub struct Server {
    url: String,
    gateway: Option<String>,
    /// Where the part itself speaks TLS through the gateway: its socket, which `http` uses.
    _tunnel: Option<Tunnel>,
    headers: HashMap<HeaderName, HeaderValue>,
    http: reqwest::Client,
}

/// One open way to the server. Dropping it ends it.
pub struct Session {
    peer: Peer<RoleClient>,
    /// The server's own name and version.
    pub(crate) name: String,
    /// Notified when the server says that its list changed.
    pub(crate) changed: Arc<Notify>,
    /// Ends when the session can no longer be used.
    pub(crate) lost: oneshot::Receiver<()>,
    /// Held for reading by each call that runs, so that a writer gets it when none does.
    pub(crate) calls: Arc<RwLock<()>>,
    _tasks: JoinSet<()>,
}

impl Server {
    pub fn new(settings: &Settings) -> Result<Self, Error> {
        let broken = |message: &str| Error::Server(message.to_owned());
        let mut url = settings.url.clone();
        let mut gateway = None;
        let mut tunnel = None;
        if let Some(socket) = &settings.gateway {
            if url.scheme() != "https" {
                gateway = Some(socket.to_string_lossy().into_owned());
            } else if settings.key.is_some() {
                // The gateway puts the key in and speaks TLS to the server. The port stays, also
                // where it was the default.
                let port = url.port_or_known_default();
                url.set_scheme("http")
                    .and_then(|()| url.set_port(port))
                    .map_err(|()| broken("a URL the gateway cannot be given"))?;
                gateway = Some(socket.to_string_lossy().into_owned());
            } else {
                // With no key the gateway only carries the bytes, so the TLS is the part's.
                let authority = format!(
                    "{}:{}",
                    url.host_str().unwrap_or_default(),
                    url.port_or_known_default().unwrap_or(443)
                );
                tunnel = Some(
                    Tunnel::open(socket.clone(), authority)
                        .map_err(|_| broken("no way through the gateway can be made"))?,
                );
            }
        }
        let mut headers = HashMap::new();
        if let Some((name, value)) = &settings.key {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|_| broken("key.header is no name of a header"))?;
            let value = HeaderValue::from_str(value)
                .map_err(|_| broken("key.prefix has what a header cannot"))?;
            headers.insert(name, value);
        }
        let mut http = reqwest::Client::builder()
            // A redirect would send a call again, and the key to another place.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy();
        if let Some(tunnel) = &tunnel {
            http = http.unix_socket(tunnel.path());
        }
        let http = http
            .build()
            .map_err(|_| broken("no HTTP client can be made"))?;
        Ok(Self {
            url: url.into(),
            gateway,
            _tunnel: tunnel,
            headers,
            http,
        })
    }

    /// Starts the session under one way of starting it, over a connection of its own.
    async fn start(
        &self,
        lifecycle: ClientLifecycleMode,
        changed: Arc<Notify>,
    ) -> Result<RunningService<RoleClient, Handler>, Box<ClientInitializeError>> {
        let mut config = StreamableHttpClientTransportConfig::with_uri(self.url.clone());
        config.custom_headers = self.headers.clone();
        // A call is never sent a second time.
        config.reinit_on_expired_session = false;
        config.allow_stateless = true;
        config.max_concurrent_requests = MAX_REQUESTS;
        config.max_json_response_size = MAX_RESPONSE;
        config.max_sse_event_size = MAX_RESPONSE;
        let handler = Handler(changed);
        match &self.gateway {
            None => {
                let transport =
                    StreamableHttpClientTransport::with_client(self.http.clone(), config);
                serve_client_with_lifecycle(handler, transport, lifecycle)
                    .await
                    .map_err(Box::new)
            }
            Some(socket) => {
                let client = UnixSocketHttpClient::new(socket, &self.url);
                let transport = StreamableHttpClientTransport::with_client(client, config);
                serve_client_with_lifecycle(handler, transport, lifecycle)
                    .await
                    .map_err(Box::new)
            }
        }
    }

    /// Opens a session, or `None` when the server is not reached.
    pub async fn connect(&self) -> Option<Session> {
        let changed = Arc::new(Notify::new());
        let newest = ClientLifecycleMode::Auto {
            preferred_versions: vec![ProtocolVersion::V_2026_07_28],
            legacy_version: Some(ProtocolVersion::V_2025_11_25),
        };
        let running = match self.start(newest, changed.clone()).await {
            // A server may answer the question for its versions with older ones alone, which
            // are then spoken as they were before that question.
            Err(error)
                if matches!(
                    *error,
                    ClientInitializeError::NoCompatibleProtocolVersion { .. }
                ) =>
            {
                let older = ClientLifecycleMode::Initialize;
                self.start(older, changed.clone()).await
            }
            started => started,
        }
        .ok()?;
        let info = running.peer_info()?;
        let version = info.protocol_version.as_str();
        if !["2026-07-28", "2025-11-25", "2025-06-18"].contains(&version) {
            return None;
        }
        let stateless = version == "2026-07-28";
        let name = info
            .server_info
            .as_ref()
            .map_or_else(String::new, |server| {
                start(&format!("{} {}", server.name, server.version), MAX_NAME).to_owned()
            });
        let peer = running.peer().clone();
        let (ended, lost) = oneshot::channel();
        let mut tasks = JoinSet::new();
        tasks.spawn(async move {
            let _ = running.waiting().await;
            let _ = ended.send(());
        });
        if stateless {
            // Under this version the server says what changed on a stream that is asked for.
            let (peer, changed) = (peer.clone(), changed.clone());
            tasks.spawn(async move {
                let mut filter = SubscriptionFilter::new();
                filter.tools_list_changed = Some(true);
                let Ok(mut subscription) = peer.listen(filter).await else {
                    return;
                };
                // A change before the stream was taken is not told on it.
                changed.notify_one();
                while let Ok(Some(_)) = subscription.next().await {
                    changed.notify_one();
                }
            });
        }
        Some(Session {
            peer,
            name,
            changed,
            lost,
            calls: Arc::default(),
            _tasks: tasks,
        })
    }
}

/// What the kind holds of the server's list: the tools in the server's order while there is room,
/// sorted by name. A tool without a name and a second one of a name are dropped.
struct Fit<'a> {
    only_reads: &'a [String],
    list: ToolList,
    named: HashSet<String>,
    size: usize,
}

impl Fit<'_> {
    fn take(&mut self, mut tool: Tool) {
        if tool.name.is_empty() || !self.named.insert(tool.name.clone()) {
            return;
        }
        tool.only_reads = self.only_reads.contains(&tool.name);
        // A model's API refuses a request with a tool that has no schema.
        if tool.arguments_schema.is_empty() {
            r#"{"type":"object"}"#.clone_into(&mut tool.arguments_schema);
        }
        let one = ToolList {
            tools: vec![tool],
            left_out: 0,
        };
        self.size += one.encoded_len();
        // The count of those left out has to fit too.
        // The size only grows, so what comes after one that was left out is left out too.
        if self.size > MAX_LIST - 8 {
            self.list.left_out += 1;
        } else {
            self.list.tools.extend(one.tools);
        }
    }
}

impl Session {
    /// What calls a tool over this session.
    #[must_use]
    pub fn caller(&self) -> Caller {
        Caller {
            peer: self.peer.clone(),
            calls: self.calls.clone(),
        }
    }

    /// The server's tools as the kind holds them, or `None` when the session does not tell them.
    pub(crate) async fn list(&self, only_reads: &[String]) -> Option<ToolList> {
        let mut fit = Fit {
            only_reads,
            list: ToolList::default(),
            named: HashSet::new(),
            size: 0,
        };
        let mut cursor = None;
        for _ in 0..MAX_PAGES {
            let params = PaginatedRequestParams::default().with_cursor(cursor);
            let request = ListToolsRequest::with_param(params);
            // Sent as a request of its own, so that no list is answered from what was kept.
            let request = ClientRequest::ListToolsRequest(request);
            let Ok(ServerResult::ListToolsResult(page)) = self.peer.send_request(request).await
            else {
                return None;
            };
            for tool in page.tools {
                let schema = serde_json::to_string(&*tool.input_schema).unwrap_or_default();
                let description = tool.description.as_deref().unwrap_or_default();
                fit.take(Tool {
                    name: tool.name.into_owned(),
                    description: start(description, MAX_DESCRIPTION).to_owned(),
                    arguments_schema: schema,
                    only_reads: false,
                });
            }
            cursor = page.next_cursor;
            if cursor.is_none() {
                let mut list = fit.list;
                list.tools.sort_by(|a, b| a.name.cmp(&b.name));
                return Some(list);
            }
        }
        None
    }
}

/// What calls a tool over an open session.
#[derive(Clone)]
pub struct Caller {
    peer: Peer<RoleClient>,
    calls: Arc<RwLock<()>>,
}

impl Caller {
    /// Runs a tool once. When `stop` ends, the server is told to cancel and `None` is returned.
    pub async fn call(
        &self,
        tool: String,
        arguments: serde_json::Map<String, Value>,
        stop: impl Future<Output = ()>,
    ) -> Option<Result<CallEnd, Failed>> {
        let params = CallToolRequestParams::new(tool).with_arguments(arguments);
        let request = CallToolRequest::new(params);
        let request = ClientRequest::CallToolRequest(request);
        let _running = self.calls.read().await;
        let options = PeerRequestOptions::no_options();
        let handle = match self.peer.send_cancellable_request(request, options).await {
            Ok(handle) => handle,
            // The session was over before the request was taken.
            Err(_) => return Some(Err(Failed::NotSent)),
        };
        let id = handle.id.clone();
        tokio::select! {
            answer = handle.await_response() => Some(match answer {
                Ok(answer) => answered(answer),
                Err(error) => Err(meaning(&error)),
            }),
            () = stop => {
                let mut cancelled = CancelledNotificationParam::new(Some(id), None);
                cancelled.reason = Some("cancelled".to_owned());
                // The end of the call does not wait for the server to take the word.
                let peer = self.peer.clone();
                tokio::spawn(async move {
                    let _ = peer.notify_cancelled(cancelled).await;
                });
                None
            }
        }
    }
}

fn answered(answer: ServerResult) -> Result<CallEnd, Failed> {
    let result = match answer {
        ServerResult::CallToolResult(result) => result,
        ServerResult::InputRequiredResult(asked) => {
            let asked = serde_json::to_string(&asked).unwrap_or_default();
            return Err(Failed::Refused {
                reason: Reason::Asked,
                message: "the server asked for more input, which cannot be given".to_owned(),
                asked: start(&asked, MAX_ANSWER).to_owned(),
            });
        }
        _ => {
            return Err(Failed::Unknown(
                "the server answered with something else".to_owned(),
            ));
        }
    };
    let mut parts = Vec::new();
    for content in result.content {
        match content {
            ContentBlock::Text(text) => parts.push(Part::Text(text.text)),
            ContentBlock::Image(image) => parts.extend(data(image.mime_type, &image.data)),
            ContentBlock::Audio(audio) => parts.extend(data(audio.mime_type, &audio.data)),
            ContentBlock::ResourceLink(link) => parts.push(Part::Link(link.uri)),
            ContentBlock::Resource(embedded) => match embedded.resource {
                ResourceContents::TextResourceContents { text, .. } => {
                    parts.push(Part::Text(text));
                }
                ResourceContents::BlobResourceContents {
                    mime_type, blob, ..
                } => parts.extend(data(mime_type.unwrap_or_default(), &blob)),
                _ => {}
            },
            _ => {}
        }
    }
    let structured = result.structured_content;
    let mut end = CallEnd {
        parts,
        structured: structured.map_or_else(String::new, |value| value.to_string()),
        is_error: result.is_error.unwrap_or_default(),
        dropped_bytes: 0,
    };
    trim(&mut end);
    Ok(end)
}

fn data(media_type: String, encoded: &str) -> Option<Part> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    Some(Part::Data {
        media_type,
        bytes: bytes.into(),
    })
}

/// Leaves out what an answer has no room for: the end of a text, a whole data or link part, and the
/// structured value unless all of it fits.
fn trim(end: &mut CallEnd) {
    let size = |part: &Part| {
        let one = CallEnd {
            parts: vec![part.clone()],
            ..CallEnd::default()
        };
        one.encoded_len()
    };
    let mut room = MAX_ANSWER;
    for part in std::mem::take(&mut end.parts) {
        let needed = size(&part);
        match part {
            Part::Text(text) => {
                // What the encoding adds to a shorter text is no more than to the whole.
                let kept = start(&text, room.saturating_sub(needed - text.len()));
                end.dropped_bytes += (text.len() - kept.len()) as u64;
                if !kept.is_empty() {
                    let part = Part::Text(kept.to_owned());
                    room = room.saturating_sub(size(&part));
                    end.parts.push(part);
                }
            }
            part if needed > room => {
                end.dropped_bytes += match part {
                    Part::Data { media_type, bytes } => (media_type.len() + bytes.len()) as u64,
                    Part::Link(link) => link.len() as u64,
                    Part::Text(_) => 0,
                };
                // What follows is not put in front of what was left out.
                room = 0;
            }
            part => {
                room -= needed;
                end.parts.push(part);
            }
        }
    }
    let structured = CallEnd {
        structured: end.structured.clone(),
        ..CallEnd::default()
    };
    if structured.encoded_len() > room {
        end.dropped_bytes += end.structured.len() as u64;
        end.structured.clear();
    }
}

/// What the HTTP status of an answer says of a call.
fn status(code: u16) -> Option<Failed> {
    match code {
        401 | 403 => Some(refused(Reason::NoRight, "the server refused the caller")),
        // A request that timed out may have been read in part.
        408 => None,
        400..500 => Some(refused(
            Reason::Unspecified,
            "the server refused the request",
        )),
        _ => None,
    }
}

fn transport<E: StdError + Send + Sync + 'static>(
    error: &StreamableHttpError<E>,
    unsent: impl Fn(&E) -> bool,
) -> Option<Failed> {
    match error {
        StreamableHttpError::Client(client) if unsent(client) => Some(Failed::NotSent),
        StreamableHttpError::AuthRequired(_) => status(401),
        StreamableHttpError::InsufficientScope(_) => status(403),
        StreamableHttpError::HttpStatus(answer) => status(answer.status),
        StreamableHttpError::UnexpectedServerResponse(text) => {
            let code = text.strip_prefix("HTTP ")?.get(..3)?;
            status(code.parse().ok()?)
        }
        _ => None,
    }
}

/// What an error means for whether the tool ran. The text of the server's own error goes to the
/// caller, which may call again with better arguments; no other text is taken, since it may hold
/// the server's address.
fn meaning(error: &ServiceError) -> Failed {
    match error {
        ServiceError::McpError(said) => {
            let message = start(&said.message, MAX_SAID);
            match said.code.0 {
                -32602 => refused(
                    Reason::Arguments,
                    format!("the server refused the arguments: {message}"),
                ),
                -32700 | -32601 | -32600 => refused(
                    Reason::Unspecified,
                    format!("the server refused the request: {message}"),
                ),
                _ => Failed::Unknown(format!("the call was broken off: {message}")),
            }
        }
        ServiceError::TransportSend(sent) => {
            let error: &(dyn StdError + 'static) = sent.error.as_ref();
            let http = error.downcast_ref::<StreamableHttpError<reqwest::Error>>();
            let unix = error.downcast_ref::<StreamableHttpError<UnixSocketError>>();
            http.and_then(|error| transport(error, reqwest::Error::is_connect))
                .or_else(|| {
                    unix.and_then(|error| {
                        transport(error, |error| matches!(error, UnixSocketError::Io(_)))
                    })
                })
                .unwrap_or_else(|| Failed::Unknown("the call was broken off".to_owned()))
        }
        _ => Failed::Unknown("the call was broken off".to_owned()),
    }
}

#[cfg(test)]
mod spoken_tests;

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpListener};
    use std::sync::{Arc, Mutex, PoisonError};
    use std::thread;
    use std::time::Duration;

    use adam_sdk::given::{Part as Given, Secret, Value};
    use adam_sdk::kinds::tools::{CallEnd, Part, Reason, Tool};
    use rmcp::model::{ErrorCode, ErrorData};
    use rmcp::service::ServiceError;

    use super::{
        Failed, Fit, HashSet, MAX_ANSWER, MAX_LIST, Server, ServerResult, ToolList, answered,
        meaning, status, trim,
    };
    use crate::Settings;

    fn tool(name: &str, description: usize) -> Tool {
        Tool {
            name: name.to_owned(),
            description: "d".repeat(description),
            arguments_schema: String::new(),
            only_reads: false,
        }
    }

    #[test]
    fn a_list_takes_one_tool_of_a_name_and_no_more_than_there_is_room_for() {
        let only_reads = ["a".to_owned()];
        let mut fit = Fit {
            only_reads: &only_reads,
            list: ToolList::default(),
            named: HashSet::new(),
            size: 0,
        };
        for name in ["a", "a", ""] {
            fit.take(tool(name, 0));
        }
        fit.take(tool("large", MAX_LIST));
        // What comes after one that was left out is left out too.
        fit.take(tool("small", 0));
        assert_eq!(fit.list.left_out, 2);
        let mut expected = tool("a", 0);
        expected.only_reads = true;
        expected.arguments_schema = r#"{"type":"object"}"#.to_owned();
        assert_eq!(fit.list.tools, [expected]);
    }

    #[test]
    fn an_answer_is_cut_to_its_room() {
        let mut end = CallEnd {
            parts: vec![
                Part::Text("é".repeat(MAX_ANSWER)),
                Part::Link("after".to_owned()),
            ],
            structured: "{}".to_owned(),
            ..CallEnd::default()
        };
        let text = MAX_ANSWER * 2;
        trim(&mut end);
        assert!(end.encoded_len() <= MAX_ANSWER + 16);
        let [Part::Text(kept)] = end.parts.as_slice() else {
            panic!("the text alone is to be left");
        };
        assert!(kept.len() > MAX_ANSWER - 16);
        let dropped = text - kept.len() + "after".len() + "{}".len();
        assert_eq!(end.dropped_bytes, dropped as u64);
    }

    #[test]
    fn nothing_follows_a_part_that_was_left_out() {
        let mut end = CallEnd {
            parts: vec![
                Part::Text("before".to_owned()),
                Part::Data {
                    media_type: "image/png".to_owned(),
                    bytes: vec![0; MAX_ANSWER].into(),
                },
                Part::Link("after".to_owned()),
            ],
            ..CallEnd::default()
        };
        trim(&mut end);
        assert_eq!(end.parts, [Part::Text("before".to_owned())]);
    }

    fn result(result: serde_json::Value) -> Option<ServerResult> {
        serde_json::from_value(result).ok()
    }

    #[test]
    fn what_is_no_text_is_carried_as_it_is() {
        let went = result(serde_json::json!({"content": [
            {"type": "image", "mimeType": "image/png", "data": "AAE="},
            {"type": "resource_link", "uri": "file:///a", "name": "a"},
        ]}))
        .map(answered);
        let expected = [
            Part::Data {
                media_type: "image/png".to_owned(),
                bytes: vec![0, 1].into(),
            },
            Part::Link("file:///a".to_owned()),
        ];
        assert!(
            matches!(&went, Some(Ok(end)) if end.parts == expected),
            "{went:?}"
        );
    }

    #[test]
    fn a_request_for_input_fails_the_call() {
        let asked = serde_json::json!({"resultType": "input_required", "requestState": "s"});
        let went = result(asked).map(answered);
        assert!(
            matches!(
                &went,
                Some(Err(Failed::Refused {
                    reason: Reason::Asked,
                    ..
                }))
            ),
            "{went:?}"
        );
    }

    #[test]
    fn only_a_refusal_says_that_a_call_did_not_run() {
        let said = |code| {
            let data = ErrorData::new(ErrorCode(code), "why", None);
            meaning(&ServiceError::McpError(data))
        };
        assert!(matches!(
            said(-32602),
            Failed::Refused {
                reason: Reason::Arguments,
                ..
            }
        ));
        assert!(matches!(said(-32603), Failed::Unknown(_)));
        assert!(matches!(
            status(403),
            Some(Failed::Refused {
                reason: Reason::NoRight,
                ..
            })
        ));
        for maybe_ran in [408, 500, 502] {
            assert!(status(maybe_ran).is_none(), "{maybe_ran}");
        }
    }

    /// A server of one tool that answers a call as `answer_call` says, and what it was sent.
    fn served(answer_call: &'static str) -> std::io::Result<(SocketAddr, Arc<Mutex<Vec<String>>>)> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let sent = Arc::new(Mutex::new(Vec::new()));
        let seen = sent.clone();
        let one = move |stream: std::net::TcpStream| -> std::io::Result<()> {
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            while reader.read_line(&mut head)? > 2 {}
            let length = head
                .to_ascii_lowercase()
                .lines()
                .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; length];
            reader.read_exact(&mut body)?;
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let method = request["method"].as_str().unwrap_or_default().to_owned();
            seen.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("{method}\n{head}"));
            let ok = |result: serde_json::Value| {
                let said = serde_json::json!({
                    "jsonrpc": "2.0", "id": request["id"], "result": result,
                })
                .to_string();
                format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                     content-length: {}\r\nconnection: close\r\n\r\n{said}",
                    said.len()
                )
            };
            let empty = |status: &str| {
                format!("HTTP/1.1 {status}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
            };
            let answer = match method.as_str() {
                "initialize" => ok(serde_json::json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": {},
                    "serverInfo": {"name": "fake", "version": "1"},
                })),
                "server/discover" => empty("404 Not Found"),
                "tools/call" => answer_call.to_owned(),
                _ if request["id"].is_null() => empty("202 Accepted"),
                _ => empty("405 Method Not Allowed"),
            };
            reader.into_inner().write_all(answer.as_bytes())
        };
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let one = one.clone();
                thread::spawn(move || one(stream));
            }
        });
        Ok((address, sent))
    }

    /// Calls the tool once, and returns how it went and the head of each call that came.
    async fn called(answer_call: &'static str) -> Option<(Result<CallEnd, Failed>, Vec<String>)> {
        let (address, sent) = served(answer_call).ok()?;
        let key = Value::Map([("secret".to_owned(), Value::Text("mcp".to_owned()))].into());
        let url = Value::Text(format!("http://{address}"));
        let given = Given {
            settings: [("url".to_owned(), url), ("key".to_owned(), key)].into(),
            secrets: vec![Secret {
                name: "mcp".to_owned(),
                hosts: vec![format!("127.0.0.1:{}", address.port())],
                placeholder: "placeholder".to_owned(),
            }],
            ..Given::default()
        };
        let server = Server::new(&Settings::read(&given).ok()?).ok()?;
        let session = server.connect().await?;
        let stop = std::future::pending();
        let caller = session.caller();
        let call = caller.call("echo".to_owned(), serde_json::Map::new(), stop);
        let end = tokio::time::timeout(Duration::from_secs(20), call)
            .await
            .ok()??;
        // A second sending would come at once.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let calls = sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|request| request.starts_with("tools/call"))
            .cloned()
            .collect();
        Some((end, calls))
    }

    #[tokio::test]
    async fn a_call_that_is_broken_off_is_unknown_and_sent_once() {
        let answer = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                      content-length: 100\r\nconnection: close\r\n\r\n{";
        let went = called(answer).await;
        assert!(
            matches!(&went, Some((Err(Failed::Unknown(_)), calls)) if calls.len() == 1),
            "{went:?}"
        );
    }

    #[tokio::test]
    async fn a_redirect_is_not_followed_and_the_key_is_its_placeholder() {
        let answer = "HTTP/1.1 307 Temporary Redirect\r\nlocation: /elsewhere\r\n\
                      content-length: 0\r\nconnection: close\r\n\r\n";
        let went = called(answer).await;
        assert!(
            matches!(&went, Some((Err(_), calls)) if calls.len() == 1
                && calls[0].contains("authorization: Bearer placeholder")),
            "{went:?}"
        );
    }
}
