//! The server of the fake model. It speaks the wire form of the brain's provider, as `conversation`
//! reads and writes it.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio_rustls::TlsAcceptor;

use crate::conversation::{Conversation, events};
use crate::model::{Call, Outcome};
use crate::needs::Missing;
use crate::server::Server;

/// The task whose first request gets an answer that breaks off after the API has counted what it
/// used, once in a run, so that a brain writes down what a lost answer cost.
const CUT_ONCE: u32 = 3;

/// How long it thinks before it tries a tool again whose server is away. A real one takes its time
/// too, and one that answers at once would fill its window until a server that ends often is back.
const TOOL_IS_AWAY: Duration = Duration::from_secs(5);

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
    learned: BTreeSet<String>,
    failed: usize,
    cut: BTreeSet<u32>,
    trace: Vec<String>,
}

/// The fake model of one run. Dropping it ends it.
#[derive(Debug)]
pub struct FakeModel {
    server: Server,
    state: Arc<Mutex<State>>,
    failing: watch::Sender<Option<ApiFailure>>,
}

impl FakeModel {
    /// Starts a server of its own.
    pub fn start() -> Result<FakeModel, Missing> {
        let state = Arc::new(Mutex::new(State::default()));
        let (failing, fails) = watch::channel(None);
        let shared = Arc::clone(&state);
        let server = Server::start(move |socket, tls| {
            serve(socket, tls, Arc::clone(&shared), fails.clone())
        })?;
        Ok(FakeModel {
            server,
            state,
            failing,
        })
    }

    /// The host and port the brain is to reach.
    pub fn address(&self) -> &str {
        self.server.address()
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

    /// The last message of each request and what it was answered.
    pub fn trace(&self) -> Vec<String> {
        lock(&self.state).trace.clone()
    }

    /// The calls that no request said the end of.
    pub fn open(&self) -> Vec<String> {
        let state = lock(&self.state);
        let open = state.asked.iter().filter(|one| {
            one.call != Call::Wait && matches!(one.outcome, None | Some(Outcome::StillRunning))
        });
        open.map(|one| format!("{one:?}")).collect()
    }

    /// What the requests said of actions that had ended uncertain.
    pub fn learned(&self) -> Vec<String> {
        lock(&self.state).learned.iter().cloned().collect()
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

async fn serve(
    socket: UnixStream,
    tls: TlsAcceptor,
    state: Arc<Mutex<State>>,
    fails: watch::Receiver<Option<ApiFailure>>,
) {
    let Ok(socket) = tls.accept(socket).await else {
        return;
    };
    let service = service_fn(|request| answer(request, &state, fails.clone()));
    // A brain that is killed leaves its connection, so how one ends says nothing.
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(socket), service)
        .await;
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
    let talk = Conversation::read(&request);
    if talk.tool_is_away() {
        tokio::time::sleep(TOOL_IS_AWAY).await;
    }
    let events = lock(state).answer(&request, &talk, failure.is_some());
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
    fn answer(&mut self, request: &Value, talk: &Conversation, fail: bool) -> Vec<Value> {
        self.take(talk);
        let last = request["messages"].as_array().and_then(|all| all.last());
        self.trace.push(format!(
            "asked {} with {}",
            last.map(Value::to_string).unwrap_or_default(),
            self.answers + 1
        ));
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
        self.trace.push(format!("answered {id}: {answer:?}"));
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
        self.learned.extend(talk.learned.iter().cloned());
        for told in &talk.told {
            let found = match &told.id {
                Some(id) => self.asked.iter_mut().find(|one| one.id == *id),
                None => self
                    .asked
                    .iter_mut()
                    .rev()
                    .find(|one| one.call == told.call),
            };
            // A request for a summary holds only the older part of the conversation, where a command
            // whose end was told since still runs.
            if let Some(one) = found
                && (told.outcome != Outcome::StillRunning || one.outcome.is_none())
            {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_end_stays_told_when_a_summary_is_asked_of_what_came_before_it() {
        let call = Call::Run {
            command: crate::script::Task { number: 4 }.command(),
            wait_seconds: 2,
        };
        let mut state = State::default();
        state.asked.push(Asked {
            id: "call-1".to_owned(),
            call: call.clone(),
            outcome: None,
        });
        let mut hears = |outcome: Outcome, asks_for_summary| {
            let told = crate::conversation::Told {
                id: Some("call-1".to_owned()),
                call: call.clone(),
                outcome,
            };
            let mut talk = Conversation::default();
            talk.told.push(told);
            talk.asks_for_summary = asks_for_summary;
            state.take(&talk);
            state.asked[0].outcome.clone()
        };
        let end = Outcome::Ended("it was not started after all".to_owned());

        assert_eq!(
            hears(Outcome::StillRunning, false),
            Some(Outcome::StillRunning)
        );
        assert_eq!(hears(end.clone(), false), Some(end.clone()));
        assert_eq!(hears(Outcome::StillRunning, true), Some(end));
    }
}
