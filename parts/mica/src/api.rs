//! MICA's node API v1: the calls the connection makes and the answers it reads.

mod gateway;

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use adam_sdk::tunnel::Tunnel;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use reqwest::{Method, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::guest::{MAX_ANSWER_BYTES, MAX_LINE_BYTES, MAX_LISTING_BYTES, MAX_REFUSAL_BYTES, clip};

/// Where the node API is and which computer is meant.
#[derive(Clone)]
pub struct Endpoint {
    /// Such as `https://node:7443`.
    pub url: String,
    /// The Sandbox's namespace.
    pub namespace: String,
    /// The Sandbox's name.
    pub name: String,
    /// What is sent as the bearer token. Behind sluice it is the placeholder that the spec names,
    /// never the token.
    pub token: String,
    /// A file that holds the token, read again for each call, so that a new one is taken up. It
    /// goes before `token`, which stands while the file cannot be read.
    pub token_file: Option<PathBuf>,
    /// PEM of the authority that signed the node API's certificate, in place of the system's.
    pub ca_pem: Option<Vec<u8>>,
    /// The Unix socket of the box's gateway, where the box has one. Every call then goes through
    /// it, and `url` must be `https`.
    pub gateway: Option<PathBuf>,
    /// Whether `token` is the placeholder of a secret of the box that is for the node's host. A
    /// call then goes to the gateway as an `http` address in absolute form, the gateway carries it
    /// on over TLS, and `ca_pem` is not looked at. Else the gateway only carries the bytes, and
    /// the TLS is the connection's own.
    pub gateway_puts_token: bool,
}

/// Why a call gave no result.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// No answer: the computer cannot be reached, or the answer broke off.
    #[error("the node API cannot be reached: {0}")]
    Unreachable(String),
    /// The node API refused or failed the call.
    #[error("the node API answered {status} {}: {}", clip(name), clip(detail))]
    Problem {
        /// The last part of the problem's type, such as `file-not-found`.
        name: String,
        /// The HTTP status.
        status: u16,
        /// The problem's detail.
        detail: String,
    },
    /// An answer that the node API's contract does not allow.
    #[error("the node API broke its contract: {}", clip(.0))]
    Broken(String),
}

impl ApiError {
    /// Whether the node API answered with the problem of this name.
    pub fn is(&self, problem: &str) -> bool {
        matches!(self, Self::Problem { name, .. } if name == problem)
    }

    /// Whether the computer refused an `exec` because it runs the most it takes.
    fn is_exec_limit(&self) -> bool {
        matches!(self, Self::Problem { name, detail, .. }
                if name == "runtime-failed" && detail.contains("runs the most commands"))
    }
}

impl From<reqwest::Error> for ApiError {
    fn from(error: reqwest::Error) -> Self {
        // The URL names the path of a file, which does not belong in a log.
        let error = error.without_url();
        let mut text = error.to_string();
        let mut source = std::error::Error::source(&error);
        while let Some(cause) = source {
            text = format!("{text}: {cause}");
            source = cause.source();
        }
        Self::Unreachable(text)
    }
}

/// A command for `exec`.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exec {
    /// The program and its arguments.
    pub command: Vec<String>,
    /// Added over the computer's environment.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl Exec {
    /// `sh -c script` with `arguments` as `$1` and on.
    pub fn script(script: &str, arguments: impl IntoIterator<Item = String>) -> Self {
        let mut command = vec!["sh".to_owned(), "-c".to_owned(), script.to_owned()];
        command.push("sh".to_owned());
        command.extend(arguments);
        Self {
            command,
            env: BTreeMap::new(),
        }
    }
}

/// How an exec ended.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Exit {
    /// The exit code, or 128 plus the signal.
    #[serde(default)]
    pub code: i32,
    /// Set when the command did not run to its end or some output was lost.
    #[serde(default)]
    pub reason: String,
}

/// One line of an exec's answer.
#[derive(Debug)]
pub enum ExecEvent {
    /// Output on standard output.
    Stdout(Vec<u8>),
    /// Output on standard error.
    Stderr(Vec<u8>),
    /// The end. Nothing follows.
    Exit(Exit),
}

#[derive(Deserialize)]
struct Line {
    #[serde(default)]
    stream: String,
    #[serde(default)]
    data: String,
    exit: Option<Exit>,
}

/// The answer of a running exec. The computer kills the process when it is dropped.
#[derive(Debug)]
pub struct ExecStream {
    response: Response,
    buffer: VecDeque<u8>,
    scanned: usize,
}

impl ExecStream {
    /// The next event. An answer that ends without an exit is [`ApiError::Unreachable`].
    pub async fn next(&mut self) -> Result<ExecEvent, ApiError> {
        loop {
            if let Some(at) = self
                .buffer
                .iter()
                .skip(self.scanned)
                .position(|b| *b == b'\n')
                && self.scanned + at < MAX_LINE_BYTES
            {
                let line: Vec<u8> = self.buffer.drain(..=self.scanned + at).collect();
                self.scanned = 0;
                return parse(&line);
            }
            self.scanned = self.buffer.len();
            if self.scanned >= MAX_LINE_BYTES {
                return Err(ApiError::Broken("an exec's line without end".into()));
            }
            let Some(chunk) = self.response.chunk().await? else {
                return Err(ApiError::Unreachable("the exec's answer broke off".into()));
            };
            self.buffer.extend(chunk);
        }
    }
}

fn parse(line: &[u8]) -> Result<ExecEvent, ApiError> {
    let line: Line = serde_json::from_slice(line).map_err(|e| ApiError::Broken(e.to_string()))?;
    if let Some(exit) = line.exit {
        return Ok(ExecEvent::Exit(exit));
    }
    let data = STANDARD
        .decode(line.data)
        .map_err(|e| ApiError::Broken(e.to_string()))?;
    match line.stream.as_str() {
        "stdout" => Ok(ExecEvent::Stdout(data)),
        "stderr" => Ok(ExecEvent::Stderr(data)),
        other => Err(ApiError::Broken(format!("an output stream {other:?}"))),
    }
}

/// What a finished exec gave.
#[derive(Debug, Default)]
pub struct Finished {
    /// How it ended.
    pub exit: Exit,
    /// All of its standard output.
    pub stdout: Vec<u8>,
    /// All of its standard error.
    pub stderr: Vec<u8>,
}

/// What a listed path is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    /// A regular file.
    File,
    /// A folder.
    Directory,
    /// A symbolic link.
    Symlink,
    /// Anything else.
    #[serde(other)]
    Other,
}

/// One entry of a listing.
#[derive(Clone, Debug, Deserialize)]
pub struct Entry {
    /// Absolute.
    pub path: String,
    /// What it is.
    pub kind: EntryKind,
    /// In bytes.
    pub size: u64,
}

#[derive(Deserialize)]
struct Listing {
    #[serde(default)]
    entries: Option<Vec<Entry>>,
}

#[derive(Deserialize)]
struct Matches {
    #[serde(default)]
    matches: Option<Vec<String>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Patch<'a> {
    base_digest: &'a str,
    expected_digest: &'a str,
    patch: String,
}

#[derive(Deserialize)]
struct Problem {
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    detail: String,
}

/// The longest a call that is not an exec may take.
const CALL_TIMEOUT: Duration = Duration::from_secs(60);

/// A computer runs only 16 `exec`s at once, and other programs' count too. So many short ones of
/// ours run at a time, so many more for stops, and one that follows.
const SHORT_EXECS: usize = 8;
const URGENT_EXECS: usize = 3;
/// The waits before an `exec` that the computer did not take is sent again. Two bodies on one
/// computer can run more together than it takes.
const AGAIN: [u64; 5] = [50, 100, 200, 400, 800];

/// A client of one computer's node API.
#[derive(Clone)]
pub struct NodeApi {
    client: reqwest::Client,
    base: Url,
    token: String,
    token_file: Option<PathBuf>,
    gateway: Option<PathBuf>,
    /// The socket that `client` uses, where the connection speaks TLS through the gateway.
    _tunnel: Option<Arc<Tunnel>>,
    short: Arc<Semaphore>,
    urgent: Arc<Semaphore>,
}

impl NodeApi {
    /// Makes no call.
    pub fn new(endpoint: &Endpoint) -> Result<Self, ApiError> {
        let mut base = Url::parse(&endpoint.url).map_err(|e| ApiError::Broken(e.to_string()))?;
        let mut gateway = None;
        let mut tunnel = None;
        if let Some(socket) = &endpoint.gateway {
            if base.scheme() != "https" {
                return Err(ApiError::Broken(
                    "a URL that is not https behind a gateway".into(),
                ));
            }
            let port = base.port_or_known_default();
            if endpoint.gateway_puts_token {
                // The gateway speaks TLS to the node. The port stays, also where it was the
                // default.
                base.set_scheme("http")
                    .and_then(|()| base.set_port(port))
                    .map_err(|()| ApiError::Broken("a URL the gateway cannot be given".into()))?;
                gateway = Some(socket.clone());
            } else {
                let host = base.host_str().unwrap_or_default();
                let authority = format!("{host}:{}", port.unwrap_or(443));
                let opened = Tunnel::open(socket.clone(), authority).map_err(|error| {
                    ApiError::Broken(format!("no way through the gateway: {error}"))
                })?;
                tunnel = Some(opened);
            }
        }
        base.path_segments_mut()
            .map_err(|()| ApiError::Broken("a URL that takes no path".into()))?
            .pop_if_empty()
            .extend([
                "v1",
                "namespaces",
                &endpoint.namespace,
                "sandboxes",
                &endpoint.name,
            ]);
        let mut client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .tcp_keepalive(Duration::from_secs(15))
            // A redirected exec would run a second time.
            .redirect(reqwest::redirect::Policy::none());
        if let Some(pem) = &endpoint.ca_pem {
            client = client.tls_certs_only([reqwest::Certificate::from_pem(pem)?]);
        }
        if let Some(tunnel) = &tunnel {
            client = client.unix_socket(tunnel.path());
        }
        Ok(Self {
            client: client.build()?,
            base,
            token: endpoint.token.clone(),
            token_file: endpoint.token_file.clone(),
            gateway,
            _tunnel: tunnel.map(Arc::new),
            short: Arc::new(Semaphore::new(SHORT_EXECS)),
            urgent: Arc::new(Semaphore::new(URGENT_EXECS)),
        })
    }

    fn call(&self, method: Method, parts: &[&str], query: &[(&str, &str)]) -> RequestBuilder {
        let mut url = self.base.clone();
        if let Ok(mut segments) = url.path_segments_mut() {
            segments.extend(parts);
        }
        self.client
            .request(method, url)
            .query(query)
            .bearer_auth(self.bearer())
    }

    fn bearer(&self) -> String {
        let read = self.token_file.as_ref().map(std::fs::read_to_string);
        match read {
            Some(Ok(token)) => token.trim().to_owned(),
            _ => self.token.clone(),
        }
    }

    /// Sends a request and gives the head of the answer; the body follows as it is read.
    async fn send(&self, request: RequestBuilder) -> Result<Response, ApiError> {
        let response = match &self.gateway {
            None => request.send().await?,
            Some(socket) => gateway::send(socket, request.build()?).await?,
        };
        accept(response).await
    }

    /// Starts a command and answers when the node API has taken it.
    pub async fn exec(&self, exec: &Exec) -> Result<ExecStream, ApiError> {
        let mut waits = AGAIN.iter();
        let response = loop {
            let request = self.call(Method::POST, &["exec"], &[]).json(exec);
            let sent = tokio::time::timeout(CALL_TIMEOUT, self.send(request))
                .await
                .map_err(|_| ApiError::Unreachable("no answer to an exec".into()))?;
            match (sent, waits.next()) {
                // The computer refused it for its number, so nothing of it ran. The same problem
                // also tells of a start whose outcome is unknown, which is not sent again.
                (Err(error), Some(wait)) if error.is_exec_limit() => {
                    tokio::time::sleep(Duration::from_millis(*wait)).await;
                }
                (sent, _) => break sent?,
            }
        };
        Ok(ExecStream {
            response,
            buffer: VecDeque::new(),
            scanned: 0,
        })
    }

    /// Runs a short command to its end.
    pub async fn run(&self, exec: &Exec) -> Result<Finished, ApiError> {
        // Never closed, so it fails at nothing.
        let _place = self.short.acquire().await;
        self.run_now(exec).await
    }

    /// As [`NodeApi::run`], with places of its own.
    pub(crate) async fn run_urgent(&self, exec: &Exec) -> Result<Finished, ApiError> {
        let _place = self.urgent.acquire().await;
        self.run_now(exec).await
    }

    async fn run_now(&self, exec: &Exec) -> Result<Finished, ApiError> {
        let all = async {
            let mut stream = self.exec(exec).await?;
            let mut finished = Finished::default();
            loop {
                let event = stream.next().await?;
                if let ExecEvent::Stdout(data) | ExecEvent::Stderr(data) = &event
                    && finished.stdout.len() + finished.stderr.len() + data.len() > MAX_ANSWER_BYTES
                {
                    return Err(ApiError::Broken("a script printed too much".into()));
                }
                match event {
                    ExecEvent::Stdout(data) => finished.stdout.extend(data),
                    ExecEvent::Stderr(data) => finished.stderr.extend(data),
                    ExecEvent::Exit(exit) => {
                        finished.exit = exit;
                        return Ok(finished);
                    }
                }
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, all)
            .await
            .map_err(|_| ApiError::Unreachable("a short command did not end".into()))?
    }

    /// A file's bytes, given piece by piece. A large file takes long, so what is bounded is each
    /// wait, not the whole call.
    pub async fn read(
        &self,
        path: &str,
        mut take: impl FnMut(Bytes) + Send,
    ) -> Result<(), ApiError> {
        let request = self.call(Method::GET, &["file"], &[("path", path)]);
        let mut response = next(self.send(request)).await??;
        while let Some(chunk) = next(response.chunk()).await?? {
            take(chunk);
        }
        Ok(())
    }

    /// Replaces or makes a file, and the folders above it, for `owner` as `uid:gid`.
    pub async fn write(&self, path: &str, content: Bytes, owner: &str) -> Result<(), ApiError> {
        let request = self
            .call(Method::PUT, &["file"], &[("path", path), ("owner", owner)])
            .header("Content-Type", "application/octet-stream")
            .body(content);
        within(self.send(request)).await?;
        Ok(())
    }

    /// Patches a file from the digest `base` to `expected`, each as `sha256:<hex>`.
    pub async fn patch(
        &self,
        path: &str,
        base: &str,
        expected: &str,
        unified_diff: &[u8],
    ) -> Result<(), ApiError> {
        let body = Patch {
            base_digest: base,
            expected_digest: expected,
            patch: STANDARD.encode(unified_diff),
        };
        let request = self
            .call(Method::PATCH, &["file"], &[("path", path)])
            .json(&body);
        within(self.send(request)).await?;
        Ok(())
    }

    /// The direct entries of a folder.
    pub async fn list(&self, path: &str) -> Result<Vec<Entry>, ApiError> {
        let request = self.call(Method::GET, &["files"], &[("path", path)]);
        let listing: Listing = within(async { json(self.send(request).await?).await }).await?;
        Ok(listing.entries.unwrap_or_default())
    }

    /// The paths below `path` that match the glob `pattern`.
    pub async fn search(&self, path: &str, pattern: &str) -> Result<Vec<String>, ApiError> {
        let query = [("path", path), ("pattern", pattern)];
        let request = self.call(Method::GET, &["files", "search"], &query);
        let found: Matches = within(async { json(self.send(request).await?).await }).await?;
        Ok(found.matches.unwrap_or_default())
    }
}

/// The answer's body, of which no more than `most` is taken, and whether that was all.
async fn body(mut response: Response, most: usize) -> Result<(Vec<u8>, bool), ApiError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        let room = most - body.len();
        if chunk.len() > room {
            body.extend_from_slice(&chunk[..room]);
            return Ok((body, false));
        }
        body.extend_from_slice(&chunk);
    }
    Ok((body, true))
}

/// A listing or what a search found.
async fn json<T: serde::de::DeserializeOwned>(response: Response) -> Result<T, ApiError> {
    let (body, all) = body(response, MAX_LISTING_BYTES).await?;
    if !all {
        return Err(ApiError::Broken("a listing too long to take".into()));
    }
    serde_json::from_slice(&body).map_err(|e| ApiError::Broken(e.to_string()))
}

/// A whole call that is not an exec.
async fn within<T>(call: impl Future<Output = Result<T, ApiError>>) -> Result<T, ApiError> {
    tokio::time::timeout(CALL_TIMEOUT, call)
        .await
        .map_err(|_| ApiError::Unreachable("no answer to a call".into()))?
}

/// One wait of an answer that is read piece by piece.
async fn next<T>(part: impl Future<Output = T>) -> Result<T, ApiError> {
    tokio::time::timeout(CALL_TIMEOUT, part)
        .await
        .map_err(|_| ApiError::Unreachable("an answer stopped".into()))
}

async fn accept(response: Response) -> Result<Response, ApiError> {
    let status = response.status();
    if status == StatusCode::OK || status == StatusCode::NO_CONTENT {
        return Ok(response);
    }
    let (body, _) = body(response, MAX_REFUSAL_BYTES).await?;
    // What refuses on the way, as a gateway does, says it in plain text. The status counts.
    let problem = serde_json::from_slice(&body).unwrap_or_else(|_| Problem {
        kind: String::new(),
        detail: clip(String::from_utf8_lossy(&body).trim()),
    });
    let name = problem.kind.rsplit('/').next().unwrap_or_default();
    Err(ApiError::Problem {
        name: name.to_owned(),
        status: status.as_u16(),
        detail: problem.detail,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: Vec<u8>) -> Response {
        Response::from(hyper::Response::new(text))
    }

    #[tokio::test]
    async fn no_more_of_a_body_is_taken_than_asked_for() {
        let (taken, all) = body(of(vec![7; 10]), 4).await.expect("it reads");
        assert_eq!((taken.len(), all), (4, false));

        let listing = json::<String>(of(vec![b' '; MAX_LISTING_BYTES + 1])).await;
        assert!(matches!(listing, Err(ApiError::Broken(why)) if why.contains("too long")));
    }

    #[test]
    fn an_error_holds_only_the_start_of_what_was_said() {
        let long = "x".repeat(100_000);
        let problem = ApiError::Problem {
            status: 500,
            name: long.clone(),
            detail: long.clone(),
        };

        assert!(problem.to_string().len() < 500);
        assert!(ApiError::Broken(long).to_string().len() < 300);
    }

    #[test]
    fn only_a_refusal_for_the_number_of_execs_is_sent_again() {
        let failed = |detail: &str| ApiError::Problem {
            name: "runtime-failed".into(),
            status: 500,
            detail: detail.into(),
        };

        assert!(failed("exec: the guest runs the most commands").is_exec_limit());
        assert!(!failed("exec: it may have started").is_exec_limit());
    }
}
