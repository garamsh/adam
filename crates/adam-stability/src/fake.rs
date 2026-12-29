//! The server of the fake model. It speaks the wire form of the brain's provider over TLS, as
//! `conversation` reads and writes it. A box's gateway leads to no address of the machine itself, so
//! the model is reached at that of a container on Docker's bridge, which carries the connections to
//! a Unix socket here (`tests/bot/forward`).

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::fs;
use std::io;
use std::net::{IpAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rcgen::{CertificateParams, Issuer, KeyPair};
use serde_json::{Value, json};
use tokio::net::UnixListener;
use tokio::sync::{oneshot, watch};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;

use crate::Error;
use crate::conversation::{Conversation, events};
use crate::model::{Call, Outcome};
use crate::needs::Missing;

/// The folder with `ca.pem` and `ca.key`, an authority that this machine's own store of
/// certificates trusts, as a brain in its box does.
const CA: &str = "ADAM_BOT_CA";
/// The program of `tests/bot/forward`, built static.
const FORWARD: &str = "ADAM_TEST_FORWARD";
const PORT: u16 = 8443;

/// The task whose first request gets an answer that breaks off after the API has counted what it
/// used, once in a run, so that a brain writes down what a lost answer cost.
const CUT_ONCE: u32 = 3;

/// A way the model's API fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiFailure {
    /// It answers with this HTTP status.
    Status(u16),
    /// The stream of an answer is cut in the middle, after a tool call began.
    CutStream,
    /// It gives no answer.
    Silence,
}

/// One call the model asked for.
#[derive(Debug)]
struct Asked {
    id: String,
    call: Call,
    outcome: Option<Outcome>,
}

#[derive(Debug, Default)]
struct State {
    gists: Vec<String>,
    asked: Vec<Asked>,
    answers: u64,
    failed: usize,
    cut: BTreeSet<u32>,
}

/// The fake model of one run. Dropping it ends it.
#[derive(Debug)]
pub struct FakeModel {
    address: String,
    state: Arc<Mutex<State>>,
    failing: watch::Sender<Option<ApiFailure>>,
    /// Dropped with the model, which ends its server.
    _ended: oneshot::Sender<()>,
    _way: Way,
}

impl FakeModel {
    /// Starts a server of its own.
    pub fn start() -> Result<FakeModel, Missing> {
        let mut missing = Vec::new();
        let mut given = |variable: &str, what: &str, is_there: fn(&Path) -> bool| {
            let path = std::env::var_os(variable).map(PathBuf::from);
            let path = path.filter(|path| is_there(path));
            if path.is_none() {
                missing.push(format!("{what}: {variable} does not name it"));
            }
            path.unwrap_or_default()
        };
        let authority = given(
            CA,
            "the folder of an authority that this machine trusts, with ca.pem and ca.key",
            |folder| folder.join("ca.pem").is_file() && folder.join("ca.key").is_file(),
        );
        let forward = given(FORWARD, "the program of tests/bot/forward", Path::is_file);
        if !missing.is_empty() {
            return Err(Missing(missing));
        }
        FakeModel::serve(&authority, &forward)
            .map_err(|error| Missing(vec![format!("a way to the fake model: {error}")]))
    }

    fn serve(authority: &Path, forward: &Path) -> Result<FakeModel, Error> {
        let mut way = Way::folder()?;
        let socket = way.sockets.join("model");
        let listener = std::os::unix::net::UnixListener::bind(&socket)?;
        listener.set_nonblocking(true)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o666))?;
        let address = way.open(forward)?;
        let tls = certificate(authority, address)?;
        let state = Arc::new(Mutex::new(State::default()));
        let (failing, fails) = watch::channel(None);
        let (ended, end) = oneshot::channel();
        // The rows block the thread they run on.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    _ = end => {}
                    result = accept(listener, tls, shared, fails) => {
                        if let Err(error) = result {
                            eprintln!("the fake model ended: {error}");
                        }
                    }
                }
            });
        });
        let from = Instant::now();
        while let Err(error) = TcpStream::connect((address, PORT)) {
            if from.elapsed() > Duration::from_secs(30) {
                return Err(format!("the forwarder at {address}: {error}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(FakeModel {
            address: format!("{address}:{PORT}"),
            state,
            failing,
            _ended: ended,
            _way: way,
        })
    }

    /// The host and port the brain is to reach.
    pub fn address(&self) -> &str {
        &self.address
    }

    /// The requests it was sent, in order, without what differs between two runs.
    pub fn requests(&self) -> Vec<String> {
        lock(&self.state).gists.clone()
    }

    /// Every command and edit it asked for, with what the last request that told of it said.
    pub fn exchanges(&self) -> Vec<(Call, Option<Outcome>)> {
        let state = lock(&self.state);
        let asked = state.asked.iter();
        asked
            .filter(|one| one.call != Call::Wait)
            .map(|one| (one.call.clone(), one.outcome.clone()))
            .collect()
    }

    /// How many requests it answered with a failure it was told to give.
    pub fn failed_requests(&self) -> usize {
        lock(&self.state).failed
    }

    /// Answers every request with `failure` until it is told `None`.
    pub fn fail(&mut self, failure: Option<ApiFailure>) {
        self.failing.send_replace(failure);
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The container that carries connections to the socket, and its image, which holds the forwarder
/// alone, so nothing is pulled.
#[derive(Debug)]
struct Way {
    sockets: PathBuf,
    image: Option<String>,
    container: Option<String>,
}

fn docker(arguments: &[&str], stdin: Stdio) -> Result<String, Error> {
    let output = Command::new("docker")
        .args(arguments)
        .stdin(stdin)
        .output()
        .map_err(|error| format!("docker: {error}"))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(format!("docker {}: {}", arguments[0], said.trim()).into());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl Way {
    fn folder() -> io::Result<Way> {
        let sockets = std::env::temp_dir().join(format!(
            "adam-model-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .map_or(0, |since| since.as_nanos())
                & 0xffff_ffff
        ));
        fs::create_dir(&sockets)?;
        // The container's user is nobody.
        fs::set_permissions(&sockets, fs::Permissions::from_mode(0o755))?;
        Ok(Way {
            sockets,
            image: None,
            container: None,
        })
    }

    /// Starts the container and gives its address.
    fn open(&mut self, forward: &Path) -> Result<IpAddr, Error> {
        let (folder, name) = (forward.parent(), forward.file_name());
        let (Some(folder), Some(name)) = (folder, name) else {
            return Err(format!("{} is no file", forward.display()).into());
        };
        let mut archive = Command::new("tar")
            .arg("--create")
            .arg("--directory")
            .arg(folder)
            .arg("--")
            .arg(name)
            .stdout(Stdio::piped())
            .spawn()?;
        let content = archive.stdout.take().ok_or("no archive")?;
        let image = docker(&["import", "-"], content.into());
        if !archive.wait()?.success() {
            return Err("no archive of the forwarder".into());
        }
        let image = self.image.insert(image?);
        let volume = format!("{}:/fakes:ro", self.sockets.display());
        let program = format!("/{}", name.to_string_lossy());
        let listen = format!(":{PORT}=/fakes/model");
        let container = docker(
            &[
                "run",
                "--detach",
                "--read-only",
                "--cap-drop",
                "ALL",
                "--security-opt",
                "no-new-privileges",
                "--user",
                "65534:65534",
                "--volume",
                &volume,
                image,
                &program,
                &listen,
            ],
            Stdio::null(),
        )?;
        let container = self.container.insert(container);
        let format = "{{.NetworkSettings.Networks.bridge.IPAddress}}";
        let address = docker(&["inspect", "--format", format, container], Stdio::null())?;
        Ok(address.parse()?)
    }
}

impl Drop for Way {
    fn drop(&mut self) {
        let container = self.container.iter().map(|one| ["rm", "--force", one]);
        let image = self.image.iter().map(|one| ["rmi", "--force", one]);
        for arguments in container.chain(image) {
            if let Err(error) = docker(&arguments, Stdio::null()) {
                eprintln!("left over: {error}");
            }
        }
        if let Err(error) = fs::remove_dir_all(&self.sockets) {
            eprintln!("left over: {}: {error}", self.sockets.display());
        }
    }
}

/// What serves as `address`, signed by the authority.
fn certificate(authority: &Path, address: IpAddr) -> Result<TlsAcceptor, Error> {
    let signer = KeyPair::from_pem(&fs::read_to_string(authority.join("ca.key"))?)?;
    let signed_by = fs::read_to_string(authority.join("ca.pem"))?;
    let issuer = Issuer::from_ca_cert_pem(&signed_by, signer)?;
    let key = KeyPair::generate()?;
    let signed = CertificateParams::new(vec![address.to_string()])?.signed_by(&key, &issuer)?;
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()?
        .with_no_client_auth()
        .with_single_cert(
            vec![signed.der().clone()],
            PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )?;
    Ok(TlsAcceptor::from(Arc::new(config)))
}

async fn accept(
    listener: std::os::unix::net::UnixListener,
    tls: TlsAcceptor,
    state: Arc<Mutex<State>>,
    fails: watch::Receiver<Option<ApiFailure>>,
) -> io::Result<()> {
    let listener = UnixListener::from_std(listener)?;
    loop {
        let (socket, _) = listener.accept().await?;
        let (tls, state, fails) = (tls.clone(), Arc::clone(&state), fails.clone());
        // A brain that is killed leaves its connection, so how one ends says nothing.
        tokio::spawn(async move {
            let Ok(socket) = tls.accept(socket).await else {
                return;
            };
            let service = service_fn(|request| answer(request, &state, fails.clone()));
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(socket), service)
                .await;
        });
    }
}

async fn answer(
    request: Request<Incoming>,
    state: &Mutex<State>,
    mut fails: watch::Receiver<Option<ApiFailure>>,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let path = request.uri().path().to_owned();
    let Ok(body) = request.into_body().collect().await else {
        return Ok(error(400, "invalid_request_error"));
    };
    let request: Value = serde_json::from_slice(&body.to_bytes()).unwrap_or_default();
    if path != "/v1/messages" {
        return Ok(error(404, "not_found_error"));
    }
    let failure = *fails.borrow_and_update();
    if failure.is_some() {
        lock(state).failed += 1;
    }
    match failure {
        Some(ApiFailure::Status(status)) => {
            let kind = match status {
                429 => "rate_limit_error",
                529 => "overloaded_error",
                _ => "api_error",
            };
            return Ok(error(status, kind));
        }
        Some(ApiFailure::Silence) => {
            // The request is lost: the brain asks again when the API is back.
            let _ = fails.changed().await;
            return Ok(error(529, "overloaded_error"));
        }
        Some(ApiFailure::CutStream) | None => {}
    }
    let events = lock(state).answer(&request, failure.is_some());
    let stream: String = events
        .iter()
        .map(|event| {
            let name = event["type"].as_str().unwrap_or_default();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect();
    Ok(respond(200, "text/event-stream", stream))
}

impl State {
    /// The events of the answer to a request, which is cut in its middle when it is to `fail`.
    fn answer(&mut self, request: &Value, fail: bool) -> Vec<Value> {
        let talk = Conversation::read(request);
        self.take(&talk);
        self.answers += 1;
        let id = format!("call-{}", self.answers);
        let answer = talk.answer();
        let input_tokens = request["messages"].to_string().len() / 4;
        let mut events = events(&request["model"], &id, &answer, input_tokens);
        if fail {
            // The call has begun and its arguments are there.
            events.truncate(3);
            return events;
        }
        if talk.current() == Some((CUT_ONCE, true)) && self.cut.insert(CUT_ONCE) {
            events.truncate(1);
            return events;
        }
        if let Some(gist) = talk.gist()
            && self.gists.last() != Some(&gist)
        {
            self.gists.push(gist);
        }
        if let crate::conversation::Answer::Call(call, _) = answer {
            self.asked.push(Asked {
                id,
                call,
                outcome: None,
            });
        }
        events
    }

    /// Takes in what a request tells of the calls.
    fn take(&mut self, talk: &Conversation) {
        for told in &talk.told {
            let found = match &told.id {
                Some(id) => self.asked.iter_mut().find(|one| one.id == *id),
                None => self
                    .asked
                    .iter_mut()
                    .rev()
                    .find(|one| one.call == told.call),
            };
            if let Some(one) = found {
                one.outcome = Some(told.outcome.clone());
            }
        }
        // The brain kept no answer whose call no request holds. A request for a summary leaves out
        // the newest part.
        if !talk.asks_for_summary {
            self.asked
                .retain(|one| one.outcome.is_some() || one.call == Call::Wait);
        }
    }
}

fn respond(status: u16, kind: &str, body: String) -> Response<Full<Bytes>> {
    let mut response = Response::new(Full::new(Bytes::from(body)));
    *response.status_mut() =
        hyper::StatusCode::from_u16(status).unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    if let Ok(kind) = hyper::header::HeaderValue::from_str(kind) {
        response
            .headers_mut()
            .insert(hyper::header::CONTENT_TYPE, kind);
    }
    response
}

fn error(status: u16, kind: &str) -> Response<Full<Bytes>> {
    let body = json!({"type": "error", "error": {"type": kind, "message": "made up"}});
    respond(status, "application/json", body.to_string())
}
