//! A caller of one body's core. Every call of the contract can be repeated without harm, so one that
//! was not answered is sent again: a core that is starting, or being started again, answers soon.

use std::error::Error as _;
use std::io;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    ForgetRequest, GetStatusRequest, HaltRequest, ResumeRequest, SayRequest, Status as Body,
};
use adam_contract::text::v1beta1::Heard;
use hyper_util::rt::TokioIo;
use tokio::io::AsyncReadExt as _;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::{Code, Response, Status};
use tower::service_fn;

use crate::folder::{self, Folder};
use crate::{App, Failure, render};

/// The most bytes of a message of the Body contract.
const MAX_MESSAGE: usize = 16 << 20;
/// Who says what the command line passes on.
const SOURCE: &str = "person";

pub struct Client {
    pub body: BodyServiceClient<Channel>,
    wait: Duration,
}

/// Connects at the first call, and again after the core was started anew.
fn channel(socket: PathBuf) -> Result<Channel, Failure> {
    // The path goes to the connector as it is; in the address it would be read as a URL.
    let endpoint = Endpoint::from_static("http://localhost");
    Ok(
        endpoint.connect_with_connector_lazy(service_fn(move |_: Uri| {
            let socket = socket.clone();
            async move {
                let stream = tokio::net::UnixStream::connect(socket).await?;
                Ok::<_, io::Error>(TokioIo::new(stream))
            }
        })),
    )
}

/// Why a body that no `adam run` holds is not served.
pub fn not_running(folder: &Folder) -> Failure {
    let name = &folder.name;
    Failure::new(if folder::answers(&folder.body_socket()) {
        format!(
            "no `adam run` holds {name}, but its core still answers: `adam status`, `say`, `halt`, `resume` and `forget` reach it"
        )
    } else {
        format!("{name} does not run; `adam run <spec.yaml>` starts it")
    })
}

/// Whether nothing answered, so that it may answer later.
pub fn unanswered(status: &Status) -> bool {
    // A connection that breaks, as when the core dies, comes with other codes too. It has a source,
    // which what the core answers has not.
    matches!(status.code(), Code::Unavailable | Code::DeadlineExceeded) || status.source().is_some()
}

/// Sends a call until it is answered, or until `wait` is over. One attempt has `attempt`.
macro_rules! again {
    ($wait:expr, $attempt:expr, $call:expr) => {{
        let until = Instant::now() + $wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let answer = match timeout(left.min($attempt), $call).await {
                Ok(answer) => answer.map(Response::into_inner),
                Err(_) => Err(Status::deadline_exceeded("context deadline exceeded")),
            };
            match answer {
                Err(status) if unanswered(&status) => {
                    // No attempt is made once the time is over: it would have none of it, and
                    // would put its own words where the core's last ones are.
                    if timeout_at(until, sleep(Duration::from_millis(100)))
                        .await
                        .is_err()
                    {
                        break Err(Status::new(
                            status.code(),
                            format!(
                                "gave up on the core after {}s: {}",
                                $wait.as_secs(),
                                status.message()
                            ),
                        ));
                    }
                }
                answer => break answer,
            }
        }
    }};
}

/// A new name for a call, which the core takes once.
fn key() -> Result<String, Failure> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| Failure::new(format!("no random key: {why}")))?;
    Ok(format!("{:032x}", u128::from_le_bytes(bytes)))
}

/// Keeps the core's sentence and drops gRPC's words around it.
pub fn plain(status: &Status) -> Failure {
    Failure::new(status.message())
}

impl Client {
    pub fn new(folder: &Folder, wait: Duration) -> Result<Self, Failure> {
        let body = BodyServiceClient::new(channel(folder.body_socket())?)
            .max_decoding_message_size(MAX_MESSAGE)
            .max_encoding_message_size(MAX_MESSAGE);
        Ok(Self { body, wait })
    }

    /// How long one attempt has.
    fn attempt(&self) -> Duration {
        self.wait.min(Duration::from_secs(5))
    }

    pub async fn say(&mut self, brain: &str, text: &str) -> Result<u64, Failure> {
        let request = SayRequest {
            key: key()?,
            brain: brain.to_owned(),
            source: SOURCE.to_owned(),
            heard: Some(Heard {
                text: text.to_owned(),
                ..Heard::default()
            }),
        };
        let answer = again!(self.wait, self.attempt(), self.body.say(request.clone()));
        Ok(answer.map_err(|status| plain(&status))?.input)
    }

    /// Returns the units that have not deleted their part yet.
    pub async fn forget(&mut self, brain: &str) -> Result<Vec<String>, Failure> {
        let request = ForgetRequest {
            key: key()?,
            brain: brain.to_owned(),
        };
        // The core waits for the units, so one attempt gets all the time there is.
        let answer = again!(self.wait, self.wait, self.body.forget(request.clone()));
        Ok(answer.map_err(|status| plain(&status))?.units_left)
    }

    pub async fn status(&mut self) -> Result<Body, Failure> {
        let answer = again!(
            self.wait,
            self.attempt(),
            self.body.get_status(GetStatusRequest {})
        );
        let answer = answer.map_err(|status| plain(&status))?;
        Ok(answer.status.unwrap_or_default())
    }

    pub async fn halt(&mut self, reason: &str) -> Result<u64, Failure> {
        let request = HaltRequest {
            reason: reason.to_owned(),
        };
        let answer = again!(self.wait, self.attempt(), self.body.halt(request.clone()));
        Ok(answer.map_err(|status| plain(&status))?.number)
    }

    /// Ends the halt `number`, and says what became of the body.
    pub async fn resume(&mut self, name: &str, number: u64) -> Result<String, Failure> {
        let request = ResumeRequest { number };
        match again!(self.wait, self.attempt(), self.body.resume(request)) {
            Err(status) if status.code() == Code::FailedPrecondition => {
                let halt = self.status().await?.halt.unwrap_or_default();
                Err(Failure::new(format!(
                    "halt {number} is not the newest, so {name} stays halted: {}",
                    render::halt(&halt)
                )))
            }
            Err(status) => Err(plain(&status)),
            Ok(answer) => Ok(match answer.halt.filter(|halt| halt.halted) {
                Some(halt) => format!(
                    "halt {number} is over, and {name} is halted since: {}",
                    render::printable(&render::halt(&halt))
                ),
                None => format!("{name} goes on"),
            }),
        }
    }
}

impl App {
    pub(crate) async fn stop(&mut self, arguments: &[String]) -> Result<(), Failure> {
        let [name] = arguments else {
            return Err(Failure::usage());
        };
        let folder = self.folder(name)?;
        let until = Instant::now() + 2 * self.timing.stop_wait + Duration::from_secs(10);
        // `adam run` takes the lock before it listens, so the socket is tried for a while.
        loop {
            if !folder.running()? {
                for socket in [folder.body_socket(), folder.launcher_socket()] {
                    if folder::answers(&socket) {
                        return Err(Failure::new(format!(
                            "no `adam run` holds {name}, so there is none to stop, but a program still answers on {}; {}",
                            socket.display(),
                            how_to_end(&socket)
                        )));
                    }
                }
                return Ok(writeln!(self.out, "{name} does not run")?);
            }
            if let Ok(mut connection) = tokio::net::UnixStream::connect(folder.stop_socket()).await
            {
                let mut answer = Vec::new();
                let left = until.saturating_duration_since(Instant::now());
                let read = timeout(left, connection.read_to_end(&mut answer)).await;
                if answer == b"stopped\n" {
                    return Ok(writeln!(
                        self.out,
                        "{name} is stopped; `adam run` with its spec starts it where it was"
                    )?);
                }
                if let Ok(Err(why)) = read {
                    return Err(Failure::new(format!("wait for {name} to stop: {why}")));
                }
            }
            if Instant::now() >= until {
                return Err(Failure::new(format!("{name} did not stop in time")));
            }
            sleep(Duration::from_millis(100)).await;
        }
    }
}

/// How a person ends the program that answers on `socket`, which `adam` cannot do: it did not start
/// it. A program that is stopped takes no `SIGTERM`, so the second command is named too.
pub fn how_to_end(socket: &Path) -> String {
    #[cfg(target_os = "linux")]
    if let Ok(stream) = UnixStream::connect(socket)
        && let Ok(peer) = rustix::net::sockopt::socket_peercred(&stream)
    {
        let pid = peer.pid.as_raw_nonzero();
        return format!(
            "end that program, process {pid}, with `kill {pid}`, or with `kill -9 {pid}` if it stays"
        );
    }
    "end that program".to_owned()
}
