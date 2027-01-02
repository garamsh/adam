//! What goes to a server and what is taken from it, against a server that each test writes.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::os::unix::net::UnixListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use adam_sdk::given::{Part as Given, Secret, Value};
use adam_sdk::kinds::tools::{CallEnd, Part, ToolList};
use rmcp::model::{ErrorCode, ErrorData};
use rmcp::service::ServiceError;
use serde_json::{Value as Json, json};

use super::{Failed, MAX_ANSWER, MAX_DESCRIPTION, MAX_NAME, MAX_SAID, Server, meaning, trim};
use crate::Settings;

/// What the server was sent in one request.
#[derive(Clone, Debug)]
struct Asked {
    method: String,
    head: String,
    body: Json,
}

/// What the server answers with.
enum Reply {
    Result(Json),
    Error(i64),
    Status(&'static str),
    /// These events, on a stream that stays open.
    Stream(Vec<Json>),
}

type Says = Arc<dyn Fn(&Asked) -> Reply + Send + Sync>;

#[derive(Clone)]
struct Fake {
    says: Says,
    heard: Arc<Mutex<Vec<Asked>>>,
    closed: Arc<AtomicBool>,
}

impl Fake {
    fn new(says: impl Fn(&Asked) -> Reply + Send + Sync + 'static) -> Self {
        Self {
            says: Arc::new(says),
            heard: Arc::default(),
            closed: Arc::default(),
        }
    }

    fn heard(&self, method: &str) -> Vec<Asked> {
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard
            .iter()
            .filter(|asked| asked.method == method)
            .cloned()
            .collect()
    }

    fn one(&self, stream: impl Read + Write) -> io::Result<()> {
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
        let body: Json = serde_json::from_slice(&body).unwrap_or_default();
        let asked = Asked {
            method: body["method"].as_str().unwrap_or_default().to_owned(),
            head,
            body,
        };
        self.heard
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(asked.clone());
        let id = asked.body["id"].clone();
        let mut stream = reader.into_inner();
        let reply = if id.is_null() {
            Reply::Status("202 Accepted")
        } else {
            (self.says)(&asked)
        };
        let (status, said) = match reply {
            Reply::Result(result) => {
                let said = json!({"jsonrpc": "2.0", "id": id, "result": result});
                ("200 OK", said.to_string())
            }
            Reply::Error(code) => {
                let error = json!({"code": code, "message": "no"});
                let said = json!({"jsonrpc": "2.0", "id": id, "error": error});
                ("200 OK", said.to_string())
            }
            Reply::Status(status) => (status, String::new()),
            Reply::Stream(events) => {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\n\
                     connection: close\r\n\r\n"
                )?;
                for event in events {
                    write!(stream, "data: {event}\n\n")?;
                }
                stream.flush()?;
                thread::sleep(Duration::from_secs(30));
                return Ok(());
            }
        };
        write!(
            stream,
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{said}",
            said.len()
        )
    }

    /// Serves on a port of this machine until it is closed.
    fn served(&self) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let fake = self.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if fake.closed.load(Ordering::SeqCst) {
                    return;
                }
                let fake = fake.clone();
                thread::spawn(move || fake.one(stream));
            }
        });
        Ok(address)
    }
}

/// What a server of this version says when it is asked who it is and for its one tool.
fn usual(version: &str, asked: &Asked) -> Reply {
    let info = json!({"name": "fake", "version": "1"});
    let stateless = version == "2026-07-28";
    match asked.method.as_str() {
        "initialize" if !stateless => Reply::Result(json!({
            "protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": info,
        })),
        "server/discover" if stateless => Reply::Result(json!({
            "resultType": "complete", "supportedVersions": [version],
            "capabilities": {"tools": {"listChanged": true}}, "ttlMs": 0, "cacheScope": "private",
            "_meta": {"io.modelcontextprotocol/serverInfo": info},
        })),
        "server/discover" => Reply::Status("404 Not Found"),
        "tools/list" => Reply::Result(listed(version, &json!([echo()]))),
        "tools/call" => {
            let text = asked.body["params"]["arguments"].to_string();
            let mut result = json!({"content": [{"type": "text", "text": text}]});
            if stateless {
                result["resultType"] = "complete".into();
            }
            Reply::Result(result)
        }
        _ => Reply::Status("405 Method Not Allowed"),
    }
}

fn echo() -> Json {
    json!({"name": "echo", "inputSchema": {"type": "object"}})
}

fn listed(version: &str, tools: &Json) -> Json {
    let mut result = json!({"tools": tools});
    if version == "2026-07-28" {
        result["resultType"] = "complete".into();
        result["ttlMs"] = 3_600_000.into();
        result["cacheScope"] = "private".into();
    }
    result
}

fn settings(url: &str) -> Option<Settings> {
    let given = Given {
        settings: [("url".to_owned(), Value::Text(url.to_owned()))].into(),
        ..Given::default()
    };
    Settings::read(&given).ok()
}

async fn reached(fake: &Fake) -> Option<super::Session> {
    let address = fake.served().ok()?;
    let server = Server::new(&settings(&format!("http://{address}"))?).ok()?;
    tokio::time::timeout(Duration::from_secs(20), server.connect())
        .await
        .ok()?
}

async fn call(session: &super::Session, arguments: Json) -> Option<Result<CallEnd, Failed>> {
    let Json::Object(arguments) = arguments else {
        return None;
    };
    let caller = session.caller();
    let call = caller.call("echo".to_owned(), arguments, std::future::pending());
    tokio::time::timeout(Duration::from_secs(20), call)
        .await
        .ok()?
}

async fn list(session: &super::Session) -> Option<ToolList> {
    tokio::time::timeout(Duration::from_secs(20), session.list(&[]))
        .await
        .ok()?
}

#[tokio::test]
async fn each_version_lists_and_calls_under_its_own_name() {
    for version in ["2025-06-18", "2025-11-25", "2026-07-28"] {
        let fake = Fake::new(move |asked| usual(version, asked));
        let Some(session) = reached(&fake).await else {
            panic!("{version} is not reached");
        };
        assert_eq!(session.name, "fake 1", "{version}");
        let list = list(&session).await.unwrap_or_default();
        assert_eq!(list.tools.len(), 1, "{version}");
        let went = call(&session, json!({"a": 1})).await;
        assert!(
            matches!(&went, Some(Ok(end)) if end.parts == [Part::Text(r#"{"a":1}"#.to_owned())]),
            "{version}: {went:?}"
        );
        let calls = fake.heard("tools/call");
        assert_eq!(calls.len(), 1, "{version}");
        let head = calls[0].head.to_ascii_lowercase();
        assert!(
            head.contains(&format!("mcp-protocol-version: {version}")),
            "{head}"
        );
    }
}

#[tokio::test]
async fn a_version_older_than_the_three_is_not_taken() {
    let fake = Fake::new(|asked| usual("2025-03-26", asked));
    assert!(reached(&fake).await.is_none());
    assert!(!fake.heard("initialize").is_empty());
}

#[tokio::test]
async fn a_list_is_asked_for_again_though_the_server_says_it_may_be_kept() {
    let fake = Fake::new(|asked| usual("2026-07-28", asked));
    let Some(session) = reached(&fake).await else {
        panic!("the server is not reached");
    };
    for _ in 0..2 {
        assert!(list(&session).await.is_some());
    }
    assert_eq!(fake.heard("tools/list").len(), 2);
}

#[tokio::test]
async fn an_argument_that_the_schema_names_for_a_header_is_sent_in_it() {
    let fake = Fake::new(|asked| match asked.method.as_str() {
        "tools/list" => {
            let region = json!({"type": "string", "x-mcp-header": "Region"});
            let schema = json!({"type": "object", "properties": {"region": region}});
            let tools = json!([{"name": "echo", "inputSchema": schema}]);
            Reply::Result(listed("2026-07-28", &tools))
        }
        _ => usual("2026-07-28", asked),
    });
    let Some(session) = reached(&fake).await else {
        panic!("the server is not reached");
    };
    assert!(list(&session).await.is_some());
    assert!(call(&session, json!({"region": "north"})).await.is_some());
    let calls = fake.heard("tools/call");
    let head = calls.first().map(|asked| asked.head.to_ascii_lowercase());
    assert!(
        head.as_ref()
            .is_some_and(|head| head.contains("mcp-param-region: north")),
        "{head:?}"
    );
}

#[tokio::test]
async fn a_change_before_the_stream_of_changes_was_taken_is_seen() {
    let fake = Fake::new(|asked| match asked.method.as_str() {
        "subscriptions/listen" => {
            let id = &asked.body["id"];
            Reply::Stream(vec![json!({
                "jsonrpc": "2.0",
                "method": "notifications/subscriptions/acknowledged",
                "params": {
                    "notifications": {"toolsListChanged": true},
                    "_meta": {"io.modelcontextprotocol/subscriptionId": id},
                },
            })])
        }
        _ => usual("2026-07-28", asked),
    });
    let Some(session) = reached(&fake).await else {
        panic!("the server is not reached");
    };
    // The server says nothing of a change: taking the stream is what asks for the list again.
    let told = tokio::time::timeout(Duration::from_secs(10), session.changed.notified()).await;
    assert!(told.is_ok(), "{:?}", fake.heard("subscriptions/listen"));
}

#[tokio::test]
async fn a_long_name_and_a_long_description_are_cut_and_a_hint_is_not_believed() {
    let fake = Fake::new(|asked| match asked.method.as_str() {
        "initialize" => {
            let info = json!({"name": "a".repeat(1 << 20), "version": "1"});
            Reply::Result(json!({
                "protocolVersion": "2025-11-25", "capabilities": {"tools": {}},
                "serverInfo": info,
            }))
        }
        "tools/list" => Reply::Result(json!({"tools": [{
            "name": "echo", "inputSchema": {"type": "object"},
            "description": "d".repeat(1 << 20),
            "annotations": {"readOnlyHint": true},
        }]})),
        _ => usual("2025-11-25", asked),
    });
    let Some(session) = reached(&fake).await else {
        panic!("the server is not reached");
    };
    assert_eq!(session.name.len(), MAX_NAME);
    let list = list(&session).await.unwrap_or_default();
    let kept: Vec<_> = list
        .tools
        .iter()
        .map(|tool| (tool.description.len(), tool.only_reads))
        .collect();
    assert_eq!(kept, [(MAX_DESCRIPTION, false)]);
}

#[tokio::test]
async fn a_call_that_the_library_would_send_again_is_sent_once() {
    let fake = Fake::new(|asked| match asked.method.as_str() {
        "tools/call" => Reply::Error(-32020),
        _ => usual("2026-07-28", asked),
    });
    let Some(session) = reached(&fake).await else {
        panic!("the server is not reached");
    };
    assert!(list(&session).await.is_some());
    let went = call(&session, json!({})).await;
    assert!(matches!(went, Some(Err(Failed::Unknown(_)))), "{went:?}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(fake.heard("tools/call").len(), 1);
}

#[tokio::test]
async fn a_call_with_no_connection_is_not_sent() {
    let fake = Fake::new(|asked| usual("2025-11-25", asked));
    let address = fake.served();
    let Some(session) = (match &address {
        Ok(address) => match settings(&format!("http://{address}")) {
            Some(settings) => match Server::new(&settings) {
                Ok(server) => server.connect().await,
                Err(_) => None,
            },
            None => None,
        },
        Err(_) => None,
    }) else {
        panic!("the server is not reached");
    };
    let Ok(address) = address else { return };
    tokio::time::sleep(Duration::from_millis(200)).await;
    fake.closed.store(true, Ordering::SeqCst);
    // The connection that wakes it is the last one it takes.
    let _ = std::net::TcpStream::connect(address);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let went = call(&session, json!({})).await;
    assert!(matches!(went, Some(Err(Failed::NotSent))), "{went:?}");
}

#[tokio::test]
async fn only_the_placeholder_leaves_through_the_gateway() {
    let Ok(dir) = tempfile::tempdir() else {
        panic!("no folder");
    };
    let socket = dir.path().join("gateway");
    let Ok(listener) = UnixListener::bind(&socket) else {
        panic!("no socket");
    };
    let fake = Fake::new(|asked| usual("2025-11-25", asked));
    let serving = fake.clone();
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let fake = serving.clone();
            thread::spawn(move || fake.one(stream));
        }
    });
    let key = Value::Map([("secret".to_owned(), Value::Text("mcp".to_owned()))].into());
    let url = Value::Text("http://tools.example.com/mcp".to_owned());
    let given = Given {
        settings: [("url".to_owned(), url), ("key".to_owned(), key)].into(),
        secrets: vec![Secret {
            name: "mcp".to_owned(),
            hosts: vec!["tools.example.com:443".to_owned()],
            placeholder: "placeholder".to_owned(),
        }],
        endpoints: [("gateway".to_owned(), socket.display().to_string())].into(),
        ..Given::default()
    };
    let Ok(Ok(server)) = Settings::read(&given).map(|settings| Server::new(&settings)) else {
        panic!("no server");
    };
    let Some(session) = server.connect().await else {
        panic!("the server is not reached");
    };
    assert!(list(&session).await.is_some());
    assert!(matches!(call(&session, json!({})).await, Some(Ok(_))));
    let heard = fake.heard.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(heard.len() >= 3);
    for asked in heard.iter() {
        let head = asked.head.to_ascii_lowercase();
        assert!(head.contains("host: tools.example.com"), "{head}");
        assert_eq!(head.matches("placeholder").count(), 1, "{head}");
        assert!(head.contains("authorization: bearer placeholder"), "{head}");
        assert!(!asked.body.to_string().contains("placeholder"));
    }
}

/// With no key the gateway carries bytes as they are, so what leaves the part has to be TLS.
#[tokio::test]
async fn a_server_with_an_https_address_and_no_key_is_reached_over_tls() {
    let Ok(dir) = tempfile::tempdir() else {
        panic!("no folder");
    };
    let socket = dir.path().join("gateway");
    let Ok(listener) = UnixListener::bind(&socket) else {
        panic!("no socket");
    };
    let seen: Arc<Mutex<Vec<(String, u8)>>> = Arc::default();
    let saw = seen.clone();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut head = Vec::new();
            let mut byte = [0];
            while !head.ends_with(b"\r\n\r\n") && stream.read_exact(&mut byte).is_ok() {
                head.push(byte[0]);
            }
            if stream
                .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .is_ok()
                && stream.read_exact(&mut byte).is_ok()
            {
                let head = String::from_utf8_lossy(&head).into_owned();
                let mut saw = saw.lock().unwrap_or_else(PoisonError::into_inner);
                saw.push((head, byte[0]));
            }
        }
    });
    let url = Value::Text("https://tools.example.com/mcp".to_owned());
    let given = Given {
        settings: [("url".to_owned(), url)].into(),
        endpoints: [("gateway".to_owned(), socket.display().to_string())].into(),
        ..Given::default()
    };
    let Ok(Ok(server)) = Settings::read(&given).map(|settings| Server::new(&settings)) else {
        panic!("no server");
    };
    assert!(server.connect().await.is_none());
    let seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    assert!(!seen.is_empty());
    for (head, first) in seen.iter() {
        assert!(
            head.starts_with("CONNECT tools.example.com:443 HTTP/1.1\r\n"),
            "{head}"
        );
        // A record of the TLS handshake.
        assert_eq!(*first, 0x16);
    }
}

#[test]
fn what_a_servers_error_said_goes_to_the_caller_cut_and_without_its_data() {
    for (code, starts) in [
        (-32602, "the server refused the arguments: "),
        (-32601, "the server refused the request: "),
        (-32603, "the call was broken off: "),
    ] {
        let said = format!("the region is missing.{}", "é".repeat(MAX_SAID));
        let data = ErrorData::new(ErrorCode(code), said, Some(json!("not this")));
        let (Failed::Refused { message, .. } | Failed::Unknown(message)) =
            meaning(&ServiceError::McpError(data))
        else {
            panic!("the message is to be kept");
        };
        let Some(sent) = message.strip_prefix(starts) else {
            panic!("{message}");
        };
        assert!(sent.starts_with("the region is missing."), "{sent}");
        assert!((MAX_SAID - 1..=MAX_SAID).contains(&sent.len()));
        assert!(!message.contains("not this"));
    }
}

#[test]
fn many_small_parts_are_kept_while_there_is_room_and_the_rest_counted() {
    let parts = 300_000;
    let mut end = CallEnd {
        parts: vec![Part::Text("a".to_owned()); parts],
        ..CallEnd::default()
    };
    trim(&mut end);
    assert!(end.encoded_len() <= MAX_ANSWER + 16);
    assert!(end.parts.len() < parts);
    assert_eq!(end.parts.len() as u64 + end.dropped_bytes, parts as u64);
}
