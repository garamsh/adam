//! The launcher as the sandbox sees it: one socket that is reached again and again, requests with
//! an answer each, and the states of boxes that come by themselves.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use adam_contract::launcher::v1beta1 as wire;
use adam_sdk::channel::{Receiver, channel};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::sleep;

const FIRST_WAIT: Duration = Duration::from_millis(10);
const LONG_WAIT: Duration = Duration::from_secs(1);

/// The launcher was not reached, or went away before it answered. The request may have had its
/// effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the launcher is not reached")]
pub struct Away;

type Answer = wire::launcher_to_sandbox::Message;

struct Request {
    request: wire::sandbox_to_launcher::Request,
    answer: oneshot::Sender<Answer>,
}

/// What the launcher says by itself.
#[derive(Debug)]
pub enum Heard {
    /// It is reached.
    Up,
    /// It is not reached any more.
    Down,
    /// A command started or ended.
    State(Box<wire::BoxState>),
}

/// Asks the launcher. Every clone asks over the same socket.
#[derive(Clone, Debug)]
pub struct Boxes {
    requests: mpsc::Sender<Request>,
    up: watch::Receiver<bool>,
}

impl Boxes {
    /// Starts to reach the launcher at `path`. What it says by itself goes to `hear`, a state
    /// before the answer that brought it. The work ends with the task that is returned.
    pub fn reach(
        path: PathBuf,
        hear: impl Fn(Heard) + Send + Sync + 'static,
    ) -> (Self, JoinSet<()>) {
        let (requests, asked) = mpsc::channel(64);
        let (said, up) = watch::channel(false);
        let mut work = JoinSet::new();
        work.spawn(keep(path, asked, said, hear));
        (Self { requests, up }, work)
    }

    /// Returns when the launcher is reached.
    pub async fn wait(&self) {
        let mut up = self.up.clone();
        if up.wait_for(|up| *up).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// Makes one request.
    ///
    /// # Errors
    ///
    /// When no answer came.
    pub async fn ask(&self, request: wire::sandbox_to_launcher::Request) -> Result<Answer, Away> {
        if !*self.up.borrow() {
            return Err(Away);
        }
        let (answer, answered) = oneshot::channel();
        let request = Request { request, answer };
        self.requests.send(request).await.map_err(|_| Away)?;
        answered.await.map_err(|_| Away)
    }
}

async fn keep(
    path: PathBuf,
    mut asked: mpsc::Receiver<Request>,
    up: watch::Sender<bool>,
    hear: impl Fn(Heard),
) {
    let mut wait = FIRST_WAIT;
    loop {
        let Ok(socket) = UnixStream::connect(&path).await else {
            sleep(wait).await;
            wait = (wait * 2).min(LONG_WAIT);
            continue;
        };
        wait = FIRST_WAIT;
        // What was asked of an earlier connection is not asked of this one.
        while asked.try_recv().is_ok() {}
        up.send_replace(true);
        hear(Heard::Up);
        serve(socket, &mut asked, &hear).await;
        up.send_replace(false);
        hear(Heard::Down);
        // A launcher that takes the connection and drops it at once does not keep this side busy.
        sleep(FIRST_WAIT).await;
    }
}

/// Uses one connection until it breaks. Who waits then for an answer hears that none comes.
async fn serve(socket: UnixStream, asked: &mut mpsc::Receiver<Request>, hear: &impl Fn(Heard)) {
    let (mut sender, receiver) = channel::<wire::SandboxToLauncher, _>(socket);
    let (answers, mut answered) = mpsc::channel(16);
    let mut reading = JoinSet::new();
    reading.spawn(read(receiver, answers));
    let mut waiting = HashMap::new();
    let mut last = 0;
    loop {
        tokio::select! {
            request = asked.recv() => {
                let Some(Request { request, answer }) = request else {
                    return;
                };
                last += 1;
                waiting.insert(last, answer);
                let message = wire::SandboxToLauncher {
                    id: last,
                    request: Some(request),
                };
                if sender.send(&message).await.is_err() {
                    return;
                }
            }
            message = answered.recv() => {
                let Some(wire::LauncherToSandbox { id, message: Some(message) }) = message else {
                    return;
                };
                // Before whoever waits for the answer goes on, so that states are seen in the order
                // they came.
                match &message {
                    Answer::BoxState(state) => hear(Heard::State(Box::new(state.clone()))),
                    Answer::BoxListing(listing) => {
                        for state in &listing.boxes {
                            hear(Heard::State(Box::new(state.clone())));
                        }
                    }
                    _ => {}
                }
                if let Some(answer) = waiting.remove(&id) {
                    // Who asked may be gone.
                    let _ = answer.send(message);
                }
            }
        }
    }
}

/// Reads in a task of its own, so that no message is cut by a request that comes.
async fn read(
    mut receiver: Receiver<wire::LauncherToSandbox>,
    answers: mpsc::Sender<wire::LauncherToSandbox>,
) {
    while let Ok(Some(message)) = receiver.receive().await {
        if answers.send(message).await.is_err() {
            return;
        }
    }
}
