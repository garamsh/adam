//! A node API that runs its calls on this machine: commands with the real `sh`, files in a folder
//! of the test.

use std::collections::HashMap;
use std::convert::Infallible;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use adam_mica_link::api::Endpoint;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http_body_util::BodyExt as _;
use hyper::body::{Body, Frame};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::AsyncReadExt as _;
use tokio::sync::mpsc;

/// A body whose pieces come from a task.
pub struct Pieces(pub mpsc::Receiver<Bytes>);

impl Body for Pieces {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.0
            .poll_recv(context)
            .map(|piece| piece.map(|p| Ok(Frame::data(p))))
    }
}

fn answer(status: StatusCode, body: impl Into<Bytes>) -> Response<Pieces> {
    let (send, receive) = mpsc::channel(1);
    let _ = send.try_send(body.into());
    let mut response = Response::new(Pieces(receive));
    *response.status_mut() = status;
    response
}

fn problem(status: StatusCode, name: &str, detail: &str) -> Response<Pieces> {
    let body = json!({
        "type": format!("tag:sandbox.garam.sh,2026:node-api/{name}"),
        "detail": detail,
    });
    answer(status, body.to_string())
}

/// MICA's guest runs so many `exec`s at once, and MICA's gRPC carries so much in one message.
const MAX_RUNNING: usize = 16;
const MAX_PATCH_BYTES: usize = 4 * 1024 * 1024;

/// The `exec`s of one computer that run now.
#[derive(Clone, Default)]
pub struct Execs(Arc<AtomicUsize>);

/// One of them, until it is dropped.
struct Place(Arc<AtomicUsize>);

impl Execs {
    fn enter(&self) -> Option<Place> {
        let place = Place(Arc::clone(&self.0));
        (self.0.fetch_add(1, Ordering::SeqCst) < MAX_RUNNING).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Starts the fake for as long as the test's runtime lives.
pub async fn start(folder: &Path) -> std::io::Result<Endpoint> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let folder = folder.to_owned();
    let execs = Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, execs) = (folder.clone(), execs.clone());
            tokio::spawn(async move {
                let service =
                    service_fn(move |request| serve(folder.clone(), execs.clone(), request));
                let http = hyper::server::conn::http1::Builder::new();
                // A caller that goes away is part of what is tried.
                let _ = http.serve_connection(TokioIo::new(stream), service).await;
            });
        }
    });
    Ok(Endpoint {
        url,
        namespace: "test".into(),
        name: "computer".into(),
        token: "placeholder".into(),
        token_file: None,
        ca_pem: None,
        gateway: None,
        gateway_puts_token: false,
    })
}

/// Whether a part of the path is a symbolic link, which MICA refuses to pass.
fn passes_link(path: &Path) -> bool {
    path.ancestors().any(|part| part.is_symlink())
}

pub async fn serve<B: Body>(
    folder: PathBuf,
    execs: Execs,
    request: Request<B>,
) -> Result<Response<Pieces>, B::Error> {
    let route = request.uri().path().to_owned();
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    let method = request.method().clone();
    let body = request.into_body().collect().await?.to_bytes();
    let path = PathBuf::from(query.get("path").cloned().unwrap_or_default());
    // Whichever the Sandbox's name is.
    let of = route.split_once("/sandboxes/").map(|(_, of)| of);
    let call = of.and_then(|of| of.split_once('/')).map(|(_, call)| call);
    Ok(match (method, call) {
        (Method::POST, Some("exec")) => exec(&folder, &execs, &body),
        (Method::GET, Some("file")) => read(&path),
        (Method::PUT, Some("file")) => write(&path, &body),
        (Method::PATCH, Some("file")) => patch(&path, &body),
        (Method::GET, Some("files")) => list(&path),
        (Method::GET, Some("files/search")) => {
            search(&path, query.get("pattern").map_or("", String::as_str))
        }
        _ => problem(StatusCode::BAD_REQUEST, "invalid-request", "no such call"),
    })
}

/// A test puts programs of its own before those of this machine in `.programs` of the folder.
fn programs(folder: &Path) -> std::ffi::OsString {
    let mut path = folder.join(".programs").into_os_string();
    path.push(":");
    path.push(std::env::var_os("PATH").unwrap_or_default());
    path
}

fn exec(folder: &Path, execs: &Execs, body: &[u8]) -> Response<Pieces> {
    let Some(place) = execs.enter() else {
        return problem(
            StatusCode::BAD_GATEWAY,
            "runtime-failed",
            "exec: the guest runs the most commands",
        );
    };
    let request: Value = serde_json::from_slice(body).unwrap_or_default();
    let words: Vec<&str> = request["command"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let Some((program, arguments)) = words.split_first() else {
        return problem(StatusCode::BAD_REQUEST, "invalid-request", "no command");
    };
    let env = request["env"].as_object().cloned().unwrap_or_default();
    let spawned = tokio::process::Command::new(program)
        .args(arguments)
        .env("PATH", programs(folder))
        .envs(env.iter().filter_map(|(k, v)| Some((k, v.as_str()?))))
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => {
            return problem(
                StatusCode::BAD_GATEWAY,
                "runtime-failed",
                &error.to_string(),
            );
        }
    };
    let (send, receive) = mpsc::channel(16);
    let (out, err) = (child.stdout.take(), child.stderr.take());
    tokio::spawn(async move {
        let place = place;
        let both = async {
            tokio::join!(forward(out, "stdout", &send), forward(err, "stderr", &send));
            child.wait().await
        };
        // As MICA does, a command whose answer nobody reads is killed.
        let status = tokio::select! {
            status = both => status,
            () = send.closed() => return,
        };
        let code = status.ok().and_then(|s| s.code()).unwrap_or(137);
        // It has ended before its caller hears so.
        drop(place);
        let _ = send.send(line(&json!({"exit": {"code": code}}))).await;
    });
    Response::new(Pieces(receive))
}

fn line(value: &Value) -> Bytes {
    Bytes::from(format!("{value}\n"))
}

async fn forward(
    from: Option<impl tokio::io::AsyncRead + Unpin>,
    stream: &str,
    to: &mpsc::Sender<Bytes>,
) {
    let Some(mut from) = from else { return };
    let mut piece = [0; 4096];
    while let Ok(length @ 1..) = from.read(&mut piece).await {
        let data = STANDARD.encode(&piece[..length]);
        if to
            .send(line(&json!({"stream": stream, "data": data})))
            .await
            .is_err()
        {
            return;
        }
    }
}

fn read(path: &Path) -> Response<Pieces> {
    if passes_link(path) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid-request",
            "not a regular file",
        );
    }
    if path.is_dir() {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid-request",
            "not a regular file",
        );
    }
    match content(path) {
        Ok(content) => answer(StatusCode::OK, content),
        Err(_) => problem(StatusCode::NOT_FOUND, "file-not-found", "nothing there"),
    }
}

fn beside(path: &Path, what: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(what);
    name.into()
}

/// What a read of the file gives. A test says more in a file beside it: `<name>.closed` for a file
/// that only the node API can read, and `<name>.changes` for how many reads a write comes into.
fn content(path: &Path) -> std::io::Result<Vec<u8>> {
    let mode = |mode| std::fs::set_permissions(path, PermissionsExt::from_mode(mode));
    let closed = beside(path, ".closed").exists();
    if closed {
        mode(0o600)?;
    }
    let content = changing(path);
    if closed {
        mode(0o000)?;
    }
    content
}

/// The first half is of the file as it was, the second of what was written over it meanwhile.
fn changing(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut content = std::fs::read(path)?;
    let changes = beside(path, ".changes");
    let left = std::fs::read_to_string(&changes).ok();
    if let Some(left @ 1..) = left.and_then(|left| left.parse::<u32>().ok()) {
        std::fs::write(&changes, (left - 1).to_string())?;
        let new: Vec<u8> = content.iter().map(|byte| byte.wrapping_add(1)).collect();
        std::fs::write(path, &new)?;
        let half = content.len() / 2;
        content[half..].copy_from_slice(&new[half..]);
    }
    Ok(content)
}

fn write(path: &Path, content: &[u8]) -> Response<Pieces> {
    if passes_link(path) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid-request",
            "not a directory",
        );
    }
    let made = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, content));
    match made {
        Ok(()) => answer(StatusCode::NO_CONTENT, ""),
        Err(_) => problem(
            StatusCode::BAD_REQUEST,
            "invalid-request",
            "not a directory",
        ),
    }
}

fn digest(content: &[u8]) -> String {
    let hex: String = Sha256::digest(content)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("sha256:{hex}")
}

fn patch(path: &Path, body: &[u8]) -> Response<Pieces> {
    if passes_link(path) {
        return problem(
            StatusCode::BAD_REQUEST,
            "invalid-request",
            "not a regular file",
        );
    }
    let Ok(current) = std::fs::read(path) else {
        return problem(StatusCode::NOT_FOUND, "file-not-found", "nothing there");
    };
    let request: Value = serde_json::from_slice(body).unwrap_or_default();
    let text = |name: &str| request[name].as_str().unwrap_or_default();
    if digest(&current) == text("expectedDigest") {
        return answer(StatusCode::NO_CONTENT, "");
    }
    let diff = STANDARD.decode(text("patch")).unwrap_or_default();
    if diff.len() > MAX_PATCH_BYTES {
        return problem(
            StatusCode::BAD_GATEWAY,
            "runtime-failed",
            "message too large",
        );
    }
    let patched = diffy::Patch::from_bytes(&diff)
        .ok()
        .and_then(|diff| diffy::apply_bytes(&current, &diff).ok())
        .filter(|patched| digest(patched) == text("expectedDigest"));
    match patched {
        Some(patched) if digest(&current) == text("baseDigest") => write(path, &patched),
        _ => problem(StatusCode::CONFLICT, "file-conflict", "neither digest"),
    }
}

fn list(path: &Path) -> Response<Pieces> {
    let Ok(folder) = std::fs::read_dir(path) else {
        return if path.exists() {
            problem(
                StatusCode::BAD_REQUEST,
                "invalid-request",
                "not a directory",
            )
        } else {
            problem(StatusCode::NOT_FOUND, "file-not-found", "nothing there")
        };
    };
    let entries: Vec<Value> = folder
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let kind = if kind.is_symlink() {
                "symlink"
            } else if kind.is_dir() {
                "directory"
            } else {
                "file"
            };
            let size = entry.metadata().ok()?.len();
            Some(json!({"path": entry.path(), "kind": kind, "size": size}))
        })
        .collect();
    answer(StatusCode::OK, json!({ "entries": entries }).to_string())
}

/// Whether a name matches a pattern of one part, in which `*` stands for any text.
fn part_matches(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((start, rest)) => name.strip_prefix(start).is_some_and(|after| {
            (0..=after.len())
                .filter(|at| after.is_char_boundary(*at))
                .any(|at| part_matches(rest, &after[at..]))
        }),
    }
}

/// Whether a path matches a pattern, part by part; `**` stands for any number of parts.
fn path_matches(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.split_first(), path.split_first()) {
        (None, None) => true,
        (Some((&"**", rest)), _) => (0..=path.len()).any(|at| path_matches(rest, &path[at..])),
        (Some((part, rest)), Some((name, below))) => {
            part_matches(part, name) && path_matches(rest, below)
        }
        _ => false,
    }
}

/// The files below `path` that match the glob, relative to it.
fn search(path: &Path, pattern: &str) -> Response<Pieces> {
    let pattern: Vec<&str> = pattern.split('/').collect();
    let mut matches = Vec::new();
    let mut folders = vec![path.to_owned()];
    while let Some(folder) = folders.pop() {
        let entries = std::fs::read_dir(folder).into_iter().flatten();
        for entry in entries.filter_map(Result::ok) {
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                folders.push(entry.path());
                continue;
            }
            let found = entry.path();
            let Some(below) = found.strip_prefix(path).ok().and_then(Path::to_str) else {
                continue;
            };
            if path_matches(&pattern, &below.split('/').collect::<Vec<_>>()) {
                matches.push(below.to_owned());
            }
        }
    }
    answer(StatusCode::OK, json!({ "matches": matches }).to_string())
}
