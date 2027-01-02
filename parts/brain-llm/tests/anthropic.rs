//! The Anthropic client against a fake of the API, without a network.

#![expect(clippy::unwrap_used, reason = "a fake fails its test by a panic")]

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adam_brain_llm::provider::address::Address;
use adam_brain_llm::provider::anthropic::Anthropic;
use adam_brain_llm::provider::door::{Dial, DialError};
use adam_brain_llm::provider::{
    Block, Call, Failure, FailureKind, Provider, Reply, Request, Stop, Tool, Turn, Usage,
};
use adam_sdk::brain::Cause;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

const KEY: &str = "sk-made-up-key";

/// What the fake does with one connection.
enum Answer {
    /// Writes this and closes.
    Write(String),
    /// Writes this and then says nothing more.
    Stall(String),
    Blocked,
}

#[derive(Clone, Default)]
struct Fake {
    answers: Arc<Mutex<VecDeque<Answer>>>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Dial for Fake {
    type Connection = DuplexStream;

    async fn dial(&self, _: &str, _: u16) -> Result<DuplexStream, DialError> {
        let answer = self.answers.lock().unwrap().pop_front();
        let (answer, stall) = match answer {
            Some(Answer::Write(answer)) => (answer, false),
            Some(Answer::Stall(answer)) => (answer, true),
            Some(Answer::Blocked) => return Err(DialError::Blocked),
            None => return Err(DialError::Unreachable),
        };
        let (near, mut far) = tokio::io::duplex(1 << 20);
        let seen = self.seen.clone();
        tokio::spawn(async move {
            let mut read = Vec::new();
            while !whole(&read) {
                if far.read_buf(&mut read).await.unwrap() == 0 {
                    return;
                }
            }
            seen.lock().unwrap().push(String::from_utf8(read).unwrap());
            far.write_all(answer.as_bytes()).await.unwrap();
            if stall {
                std::future::pending::<()>().await;
            }
        });
        Ok(near)
    }
}

fn whole(read: &[u8]) -> bool {
    let text = String::from_utf8_lossy(read);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length: "))
        .map_or(0, |n| n.parse().unwrap());
    body.len() >= length
}

fn response(status: u16, headers: &str, body: &str) -> String {
    format!("HTTP/1.1 {status} Fake\r\n{headers}connection: close\r\n\r\n{body}")
}

/// An error whose words hold the key, as a careless API might write.
fn error(status: u16, headers: &str, kind: &str) -> Answer {
    let body = json!({"type": "error", "error": {"type": kind, "message": format!("bad {KEY}")}});
    Answer::Write(response(status, headers, &body.to_string()))
}

fn sse(events: &[Value]) -> String {
    events
        .iter()
        .map(|event| {
            let name = event["type"].as_str().unwrap();
            format!("event: {name}\ndata: {event}\n\n")
        })
        .collect()
}

fn started() -> Value {
    json!({"type": "message_start", "message": {"content": [], "usage":
        {"input_tokens": 10, "cache_read_input_tokens": 4, "output_tokens": 1}}})
}

fn block(index: usize, start: Value, deltas: &[Value]) -> Vec<Value> {
    let mut events =
        vec![json!({"type": "content_block_start", "index": index, "content_block": start})];
    events.extend(
        deltas
            .iter()
            .map(|delta| json!({"type": "content_block_delta", "index": index, "delta": delta})),
    );
    events.push(json!({"type": "content_block_stop", "index": index}));
    events
}

fn ended(stop: &str) -> [Value; 2] {
    [
        json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 7}}),
        json!({"type": "message_stop"}),
    ]
}

fn streamed(events: &[Value]) -> Answer {
    Answer::Write(response(200, "", &sse(events)))
}

fn request() -> Request {
    Request {
        model: "claude-made-up".to_owned(),
        system: "Be brief.".to_owned(),
        tools: vec![Tool {
            name: "run".to_owned(),
            description: "Runs a command.".to_owned(),
            schema: r#"{"type":"object"}"#.to_owned(),
        }],
        turns: vec![Turn::Brain(vec![Block::Text("hello".to_owned())])],
        max_tokens: 100,
        window: 1000,
    }
}

async fn ask(
    answers: Vec<Answer>,
    request: &Request,
) -> (Result<Reply, Failure>, Usage, Vec<String>) {
    let fake = Fake::default();
    fake.answers.lock().unwrap().extend(answers);
    let address = Address::parse("https://model.test/relay").unwrap();
    let model = Anthropic::new(fake.clone(), address, KEY).unwrap();
    let mut used = Usage::default();
    let result = model.answer(request, &mut used).await;
    if let Err(failure) = &result {
        assert!(!format!("{failure} {failure:?}").contains(KEY));
    }
    let seen = fake.seen.lock().unwrap().clone();
    (result, used, seen)
}

fn sent(request: &str) -> Value {
    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap()
}

#[tokio::test]
async fn an_answer_with_words_and_a_call_is_put_together_and_sent_back_unchanged() {
    let mut events = vec![started(), json!({"type": "ping"})];
    events.extend(block(
        0,
        json!({"type": "thinking", "thinking": "", "signature": ""}),
        &[
            json!({"type": "thinking_delta", "thinking": "hm"}),
            json!({"type": "signature_delta", "signature": "sig"}),
        ],
    ));
    events.extend(block(
        1,
        json!({"type": "text", "text": ""}),
        &[
            json!({"type": "text_delta", "text": "I will "}),
            json!({"type": "text_delta", "text": "look."}),
        ],
    ));
    events.extend(block(
        2,
        json!({"type": "tool_use", "id": "t1", "name": "run", "input": {}}),
        &[
            json!({"type": "input_json_delta", "partial_json": "{\"command\":"}),
            json!({"type": "input_json_delta", "partial_json": "\"ls\",\"n\":123456789012345678901}"}),
        ],
    ));
    events.extend(ended("tool_use"));
    let (result, used, seen) = ask(vec![streamed(&events)], &request()).await;
    let reply = result.unwrap();
    assert_eq!(reply.stop, Stop::Done);
    assert_eq!(reply.text, "I will look.");
    assert_eq!(
        reply.calls,
        [Call {
            id: "t1".to_owned(),
            name: "run".to_owned(),
            input: r#"{"command":"ls","n":123456789012345678901}"#.to_owned(),
        }]
    );
    assert!(reply.raw.contains(r#""signature":"sig""#));
    assert!(reply.raw.contains(r#""n":123456789012345678901}"#));
    assert_eq!((used.input, used.cache_read, used.output), (10, 4, 7));
    let head = seen[0].split_once("\r\n\r\n").unwrap().0;
    assert!(head.starts_with("POST /relay/v1/messages HTTP/1.1"));
    assert!(head.contains(&format!("authorization: Bearer {KEY}")));
    assert!(head.contains("anthropic-version: 2026-10-21"));
    assert!(!sent(&seen[0]).to_string().contains(KEY));
    assert_eq!(sent(&seen[0])["tools"][0]["input_schema"]["type"], "object");

    let mut next = request();
    next.turns.push(Turn::Model {
        raw: Some(reply.raw.clone()),
        text: reply.text,
        calls: reply.calls,
    });
    next.turns.push(Turn::Brain(vec![Block::Result {
        call: "t1".to_owned(),
        text: String::new(),
        failed: true,
    }]));
    let (_, _, first) = ask(vec![error(400, "", "invalid_request_error")], &next).await;
    let (_, _, again) = ask(vec![error(400, "", "invalid_request_error")], &next).await;
    assert_eq!(first[0], again[0]);
    assert!(first[0].contains(&reply.raw));
    assert_eq!(
        sent(&first[0])["messages"][2]["content"][0]["content"],
        "(nothing)"
    );
}

#[tokio::test]
async fn a_cut_off_and_a_refused_answer_are_told_apart() {
    for (reason, stop) in [("max_tokens", Stop::CutOff), ("refusal", Stop::Refused)] {
        let mut events = vec![started()];
        events.extend(ended(reason));
        let (result, ..) = ask(vec![streamed(&events)], &request()).await;
        assert_eq!(result.unwrap().stop, stop);
    }
    let mut events = vec![started()];
    events.extend(ended("something_new"));
    let (result, used, _) = ask(vec![streamed(&events)], &request()).await;
    assert_eq!(result.unwrap_err().kind, FailureKind::Unreadable);
    assert_eq!(used.output, 7);
}

#[tokio::test]
async fn errors_are_told_apart_by_what_the_brain_does_next() {
    let again = FailureKind::Retry { after: None };
    let later = |secs| FailureKind::Retry {
        after: Some(Duration::from_secs(secs)),
    };
    for (answer, kind, cause) in [
        (error(408, "", "x"), again, Cause::Other),
        (error(409, "", "conflict_error"), again, Cause::Other),
        (
            error(429, "retry-after: 7\r\n", "rate_limit_error"),
            later(7),
            Cause::UsageLimit,
        ),
        (error(500, "", "api_error"), again, Cause::Other),
        (
            error(529, "retry-after-ms: 2000\r\n", "overloaded_error"),
            later(2),
            Cause::Other,
        ),
        (
            error(400, "x-should-retry: true\r\n", "x"),
            again,
            Cause::Other,
        ),
        (
            error(500, "x-should-retry: false\r\n", "api_error"),
            FailureKind::Rejected,
            Cause::Other,
        ),
        (
            error(401, "", "authentication_error"),
            FailureKind::KeyRefused,
            Cause::KeyRefused,
        ),
        (
            error(403, "", "x"),
            FailureKind::KeyRefused,
            Cause::KeyRefused,
        ),
        (
            error(403, "", "invalid_request_error"),
            FailureKind::Rejected,
            Cause::Other,
        ),
        (
            error(402, "", "billing_error"),
            FailureKind::Rejected,
            Cause::BalanceEmpty,
        ),
        (
            error(404, "", "not_found_error"),
            FailureKind::Rejected,
            Cause::Other,
        ),
        (
            error(413, "", "request_too_large"),
            FailureKind::TooLong,
            Cause::Other,
        ),
        (
            Answer::Write(response(302, "location: https://elsewhere.test/\r\n", "")),
            again,
            Cause::Other,
        ),
        (Answer::Blocked, FailureKind::Blocked, Cause::Other),
    ] {
        let (result, _, seen) = ask(vec![answer], &request()).await;
        let failure = result.unwrap_err();
        assert_eq!((failure.kind, failure.cause), (kind, cause), "{failure}");
        assert!(seen.len() <= 1, "{failure}");
    }
}

#[tokio::test]
async fn a_spend_limit_is_not_asked_again() {
    let body = json!({"type": "error", "error": {"type": "rate_limit_error",
        "details": {"error_code": "enforced_spend_limit_reached"}}});
    let answer = Answer::Write(response(429, "", &body.to_string()));
    let (result, ..) = ask(vec![answer], &request()).await;
    let failure = result.unwrap_err();
    assert_eq!(
        (failure.kind, failure.cause),
        (FailureKind::Rejected, Cause::UsageLimit)
    );
}

#[tokio::test]
async fn a_refused_request_is_too_long_only_when_its_count_says_so() {
    for (count, kind) in [(901, FailureKind::TooLong), (900, FailureKind::Rejected)] {
        let counted = Answer::Write(response(
            200,
            "",
            &json!({"input_tokens": count}).to_string(),
        ));
        let refused = error(400, "", "invalid_request_error");
        let (result, _, seen) = ask(vec![refused, counted], &request()).await;
        assert_eq!(result.unwrap_err().kind, kind);
        assert!(seen[1].starts_with("POST /relay/v1/messages/count_tokens "));
        assert!(sent(&seen[1]).get("max_tokens").is_none());
    }
}

#[tokio::test]
async fn a_stream_that_breaks_or_errs_is_asked_again_and_its_use_is_kept() {
    let (result, used, _) = ask(vec![streamed(&[started()])], &request()).await;
    let failure = result.unwrap_err();
    assert_eq!(failure.kind, FailureKind::Retry { after: None });
    assert_eq!(failure.reason, "the stream broke off");
    assert_eq!(used.input, 10);
    let inside = json!({"type": "error", "error": {"type": "overloaded_error", "message": KEY}});
    let (result, ..) = ask(vec![streamed(&[started(), inside])], &request()).await;
    assert_eq!(result.unwrap_err().kind, FailureKind::Retry { after: None });
    let (result, ..) = ask(
        vec![Answer::Write(response(200, "", "data: {\n\n"))],
        &request(),
    )
    .await;
    assert_eq!(result.unwrap_err().kind, FailureKind::Unreadable);
}

#[tokio::test(start_paused = true)]
async fn a_silent_stream_is_given_up_after_five_minutes() {
    let begun = tokio::time::Instant::now();
    let stalled = Answer::Stall(response(200, "", &sse(&[started()])));
    let (result, used, _) = ask(vec![stalled], &request()).await;
    assert_eq!(
        result.unwrap_err().reason,
        "the stream was silent for too long"
    );
    assert_eq!(begun.elapsed().as_secs(), 300);
    assert_eq!(used.input, 10);
}
