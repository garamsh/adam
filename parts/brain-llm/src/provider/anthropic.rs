//! Anthropic's Messages API. The key is in the header of a request and nowhere else, no redirect is
//! followed with it, and what the API says in words is never repeated.

mod events;

use std::future::Future;
use std::pin::pin;
use std::time::{Duration, SystemTime};

use adam_sdk::brain::Cause;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1;
use hyper::header::{self, HeaderMap, HeaderValue};
use hyper::{Request as HttpRequest, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tokio::time::timeout;

use self::events::{ApiError, Lines, Message, Step};
use super::address::Address;
use super::door::{Dial, DialError};
use super::{Block, Failure, FailureKind, Provider, Reply, Request, Turn, Usage};

const VERSION: &str = "2026-10-21";
const SILENCE: Duration = Duration::from_secs(5 * 60);
const MAX_ANSWER: usize = 32 * 1024 * 1024;
const MAX_ERROR: usize = 64 * 1024;

/// The key cannot stand in a header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the key of the model's API holds characters that no key has")]
pub struct BadKey;

/// Anthropic's Messages API, behind a [`Dial`].
pub struct Anthropic<D> {
    door: D,
    address: Address,
    authorization: HeaderValue,
}

impl<D: Dial> Anthropic<D> {
    /// The API at `address`, asked with `key`.
    ///
    /// # Errors
    ///
    /// When the key cannot stand in a header.
    pub fn new(door: D, address: Address, key: &str) -> Result<Self, BadKey> {
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| BadKey)?;
        authorization.set_sensitive(true);
        Ok(Self {
            door,
            address,
            authorization,
        })
    }

    /// Sends one request and hands its response and the connection it lives on to `read`.
    async fn exchange<T>(
        &self,
        call: &str,
        body: Vec<u8>,
        read: impl AsyncFnOnce(Response<Incoming>) -> Result<T, Failure>,
    ) -> Result<T, Failure> {
        let connection = quiet(self.door.dial(self.address.host(), self.address.port()))
            .await?
            .map_err(|error| match error {
                DialError::Unreachable => unreachable(),
                DialError::Blocked => Failure {
                    kind: FailureKind::Blocked,
                    cause: Cause::Other,
                    reason: "the box's gateway blocked the model's address: look at the hosts and private_hosts of the brain's box".to_owned(),
                },
            })?;
        let (mut sender, connection) = quiet(http1::handshake(TokioIo::new(connection)))
            .await?
            .map_err(|_| unreachable())?;
        let request = HttpRequest::post(self.address.path(call))
            .header(header::HOST, self.address.authority())
            .header(header::AUTHORIZATION, self.authorization.clone())
            .header("anthropic-version", VERSION)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Full::new(Bytes::from(body)))
            .map_err(|_| unreachable())?;
        let answer = async {
            let response = quiet(sender.send_request(request))
                .await?
                .map_err(|_| unreachable())?;
            read(response).await
        };
        // The connection is driven here, so that no task has to be started.
        let mut connection = pin!(connection);
        let mut answer = pin!(answer);
        let mut open = true;
        loop {
            tokio::select! {
                biased;
                result = &mut answer => return result,
                _ = &mut connection, if open => open = false,
            }
        }
    }

    async fn stream(&self, body: Vec<u8>, used: &mut Usage) -> Result<Streamed, Failure> {
        self.exchange("/v1/messages", body, async |response| {
            let (head, mut body) = response.into_parts();
            if head.status != StatusCode::OK {
                let error = error_of(&mut body).await?;
                return Ok(Streamed::Refused(head.status, head.headers, error));
            }
            let (mut lines, mut message, mut taken) = (Lines::default(), Message::default(), 0);
            while let Some(bytes) = next(&mut body).await? {
                taken += bytes.len();
                if taken > MAX_ANSWER {
                    return Err(unreadable("the answer is too large"));
                }
                for data in lines.push(&bytes) {
                    match message.take(&data, used) {
                        Ok(Step::More) => {}
                        Ok(Step::Whole) => {
                            return message.reply().map(Streamed::Whole).ok_or_else(|| {
                                unreadable("the answer ended for a reason that is not known")
                            });
                        }
                        Ok(Step::Failed(error)) => {
                            return Ok(Streamed::Refused(head.status, head.headers, error));
                        }
                        Err(_) => return Err(unreadable("the stream cannot be read")),
                    }
                }
            }
            Err(broke_off())
        })
        .await
    }

    /// Whether a refused request is too long, by a count of its tokens. The words of an error are
    /// not matched.
    async fn too_long(&self, request: &Request, body: Vec<u8>) -> bool {
        let counted = self
            .exchange("/v1/messages/count_tokens", body, async |response| {
                let status = response.status();
                let mut body = response.into_body();
                let bytes = whole(&mut body).await?;
                let count = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|value| value["input_tokens"].as_u64());
                Ok((status, count))
            })
            .await;
        match counted {
            // A request too long to be counted is too long to be answered.
            Ok((StatusCode::PAYLOAD_TOO_LARGE, _)) => true,
            Ok((StatusCode::OK, Some(count))) => {
                let room = request.window.saturating_sub(request.max_tokens);
                request.window > 0 && count > u64::from(room)
            }
            _ => false,
        }
    }
}

enum Streamed {
    Whole(Reply),
    Refused(StatusCode, HeaderMap, ApiError),
}

impl<D: Dial> Provider for Anthropic<D> {
    async fn answer(&self, request: &Request, used: &mut Usage) -> Result<Reply, Failure> {
        let cannot = |_| Failure {
            kind: FailureKind::Rejected,
            cause: Cause::Other,
            reason: "the log holds an answer that cannot be sent back".to_owned(),
        };
        let body = body_of(request, false).map_err(cannot)?;
        match self.stream(body, used).await? {
            Streamed::Whole(reply) => Ok(reply),
            Streamed::Refused(status, headers, error) => {
                let mut failure = failure_of(status, &headers, &error);
                if status == StatusCode::BAD_REQUEST && failure.kind == FailureKind::Rejected {
                    let count = body_of(request, true).map_err(cannot)?;
                    if self.too_long(request, count).await {
                        failure.kind = FailureKind::TooLong;
                    }
                }
                Err(failure)
            }
        }
    }
}

#[derive(Serialize)]
struct Body<'a> {
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_control: Option<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    system: Vec<Value>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    tools: Vec<ToolBody<'a>>,
    messages: Vec<Box<RawValue>>,
}

#[derive(Serialize)]
struct ToolBody<'a> {
    name: &'a str,
    description: &'a str,
    input_schema: Box<RawValue>,
}

/// The bytes of a request. The same request gives the same bytes.
fn body_of(request: &Request, count: bool) -> Result<Vec<u8>, serde_json::Error> {
    let cached = json!({"type": "ephemeral"});
    let system = (!request.system.is_empty())
        .then(|| json!({"type": "text", "text": request.system, "cache_control": cached}));
    let tools = request.tools.iter().map(|tool| {
        Ok(ToolBody {
            name: &tool.name,
            description: &tool.description,
            input_schema: RawValue::from_string(tool.schema.clone())?,
        })
    });
    serde_json::to_vec(&Body {
        model: &request.model,
        max_tokens: (!count).then_some(request.max_tokens),
        stream: (!count).then_some(true),
        cache_control: (!count).then(|| cached.clone()),
        system: system.into_iter().collect(),
        tools: tools.collect::<Result<_, serde_json::Error>>()?,
        messages: request
            .turns
            .iter()
            .map(message_of)
            .collect::<Result<_, _>>()?,
    })
}

fn message_of(turn: &Turn) -> Result<Box<RawValue>, serde_json::Error> {
    let message = match turn {
        Turn::Model { raw: Some(raw), .. } => return RawValue::from_string(raw.clone()),
        Turn::Model { text, calls, .. } => {
            let mut content = Vec::new();
            if !text.trim().is_empty() {
                content.push(json!({"type": "text", "text": text}));
            }
            for call in calls {
                let input: Value = serde_json::from_str(&call.input).unwrap_or_else(|_| json!({}));
                content.push(
                    json!({"type": "tool_use", "id": call.id, "name": call.name, "input": input}),
                );
            }
            json!({"role": "assistant", "content": content})
        }
        Turn::Brain(blocks) => {
            let said = |text: &str| {
                if text.trim().is_empty() {
                    "(nothing)".to_owned()
                } else {
                    text.to_owned()
                }
            };
            let content: Vec<_> = blocks
                .iter()
                .map(|block| match block {
                    Block::Text(text) => json!({"type": "text", "text": said(text)}),
                    Block::Result { call, text, failed } => json!({
                        "type": "tool_result",
                        "tool_use_id": call,
                        "content": said(text),
                        "is_error": failed,
                    }),
                })
                .collect();
            json!({"role": "user", "content": content})
        }
    };
    serde_json::value::to_raw_value(&message)
}

/// What to do about a refusal. A status of success is an error inside a stream, whose type says what
/// it is.
fn failure_of(status: StatusCode, headers: &HeaderMap, error: &ApiError) -> Failure {
    let code = status.as_u16();
    let kind = error.kind.as_str();
    // Only a word of the shape of a type is repeated, never a sentence of the provider's.
    let shown = if kind.len() <= 40 && kind.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') {
        kind
    } else {
        ""
    };
    let spent_out = error
        .details
        .as_ref()
        .and_then(|details| details.error_code.as_deref())
        .is_some_and(|code| code.ends_with("spend_limit_reached"));
    let key_refused = match kind {
        "authentication_error" | "permission_error" => true,
        "invalid_request_error" | "billing_error" | "rate_limit_error" => code == 401,
        _ => code == 401 || code == 403,
    };
    let cause = if key_refused {
        Cause::KeyRefused
    } else if code == 402 || kind == "billing_error" {
        Cause::BalanceEmpty
    } else if code == 429 || kind == "rate_limit_error" || spent_out {
        Cause::UsageLimit
    } else {
        Cause::Other
    };
    let mut again = if status.is_success() {
        matches!(
            kind,
            "overloaded_error" | "api_error" | "rate_limit_error" | "timeout_error"
        )
    } else {
        // A redirect is not followed: the key goes to the address it is meant for.
        status.is_redirection() || matches!(code, 408 | 409 | 429) || code >= 500
    };
    again &= !spent_out;
    match header_text(headers, "x-should-retry") {
        Some("true") => again = true,
        Some("false") => again = false,
        _ => {}
    }
    let mut reason = format!("status {code} {shown}").trim_end().to_owned();
    let kind = if again {
        FailureKind::Retry {
            after: retry_after(headers),
        }
    } else if key_refused {
        reason = format!("the key was refused (status {code})");
        FailureKind::KeyRefused
    } else if status == StatusCode::PAYLOAD_TOO_LARGE {
        FailureKind::TooLong
    } else {
        FailureKind::Rejected
    };
    Failure {
        kind,
        cause,
        reason,
    }
}

fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let number = |name, unit: f64| {
        header_text(headers, name)
            .and_then(|value| value.parse::<f64>().ok())
            .and_then(|value| Duration::try_from_secs_f64(value * unit).ok())
            .filter(|wait| !wait.is_zero())
    };
    number("retry-after-ms", 0.001)
        .or_else(|| number("retry-after", 1.0))
        .or_else(|| {
            let at = httpdate::parse_http_date(header_text(headers, "retry-after")?).ok()?;
            at.duration_since(SystemTime::now()).ok()
        })
}

/// Gives up on what brings nothing for too long.
async fn quiet<F: Future>(future: F) -> Result<F::Output, Failure> {
    timeout(SILENCE, future).await.map_err(|_| Failure {
        kind: FailureKind::Retry { after: None },
        cause: Cause::Other,
        reason: "the stream was silent for too long".to_owned(),
    })
}

/// The next bytes of a body, or nothing at its end.
async fn next(body: &mut Incoming) -> Result<Option<Bytes>, Failure> {
    loop {
        match quiet(body.frame()).await? {
            None => return Ok(None),
            Some(Err(_)) => return Err(broke_off()),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data() {
                    return Ok(Some(data));
                }
            }
        }
    }
}

/// A short body, cut where it grows too long.
async fn whole(body: &mut Incoming) -> Result<Vec<u8>, Failure> {
    let mut all = Vec::new();
    while let Some(bytes) = next(body).await? {
        all.extend_from_slice(&bytes);
        if all.len() > MAX_ERROR {
            break;
        }
    }
    Ok(all)
}

/// The error of a refusal. A body that cannot be read leaves the status to say what it is.
async fn error_of(body: &mut Incoming) -> Result<ApiError, Failure> {
    #[derive(serde::Deserialize)]
    struct Wrapped {
        error: ApiError,
    }
    let bytes = whole(body).await.unwrap_or_default();
    Ok(serde_json::from_slice::<Wrapped>(&bytes)
        .map(|wrapped| wrapped.error)
        .unwrap_or_default())
}

fn unreachable() -> Failure {
    Failure {
        kind: FailureKind::Retry { after: None },
        cause: Cause::Other,
        reason: "the API cannot be reached".to_owned(),
    }
}

fn broke_off() -> Failure {
    Failure {
        kind: FailureKind::Retry { after: None },
        cause: Cause::Other,
        reason: "the stream broke off".to_owned(),
    }
}

fn unreadable(reason: &str) -> Failure {
    Failure {
        kind: FailureKind::Unreadable,
        cause: Cause::Other,
        reason: reason.to_owned(),
    }
}
