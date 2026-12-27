//! The connection behind a gateway: a Unix socket that is told the node's address in the request.

#[expect(
    dead_code,
    reason = "this file serves the fake itself, so what starts it is unused"
)]
mod fake_node;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use adam_contract::command::v1alpha1 as command;
use adam_contract::files::v1alpha1 as kind;
use adam_contract::files::v1alpha1::write::From as Before;
use adam_mica::api::{ApiError, Endpoint};
use adam_mica::command::{Error, Event, Sending};
use adam_mica::{Computer, ConnectError, Settings};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::task::AbortHandle;

/// Serves the fake node API as a gateway would be spoken to, and keeps each request line.
fn gateway(socket: &Path, folder: PathBuf) -> std::io::Result<Arc<Mutex<Vec<String>>>> {
    let listener = tokio::net::UnixListener::bind(socket)?;
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let execs = fake_node::Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, seen) = (folder.clone(), Arc::clone(&seen));
            let execs = execs.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request: hyper::Request<_>| {
                    let host = request.headers().get("host");
                    let line = format!(
                        "{}://{} host={}",
                        request.uri().scheme_str().unwrap_or_default(),
                        request.uri().authority().map_or("", |a| a.as_str()),
                        host.and_then(|h| h.to_str().ok()).unwrap_or_default(),
                    );
                    if let Ok(mut seen) = seen.lock() {
                        seen.push(line);
                    }
                    fake_node::serve(folder.clone(), execs.clone(), request)
                });
                let http = hyper::server::conn::http1::Builder::new();
                let _ = http.serve_connection(TokioIo::new(stream), service).await;
            });
        }
    });
    Ok(asked)
}

fn settings(url: &str, socket: &Path, state: &Path) -> Settings {
    Settings {
        endpoint: Endpoint {
            url: url.to_owned(),
            namespace: "test".into(),
            name: "computer".into(),
            token: "placeholder".into(),
            token_file: None,
            ca_pem: None,
            gateway: Some(socket.to_owned()),
        },
        folder: None,
        state: Some(state.to_string_lossy().into_owned()),
    }
}

#[tokio::test]
async fn every_call_goes_to_the_gateway_with_the_whole_address()
-> Result<(), Box<dyn std::error::Error>> {
    // On a disk: the state folder may not be in memory. The socket's path has to be short.
    let folder = tempfile::TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
    let short = tempfile::tempdir()?;
    let socket = short.path().join("gateway");
    let asked = gateway(&socket, folder.path().to_owned())?;
    let state = folder.path().join("state");

    // The port of `https` is not that of `http`, so it has to be said.
    let computer = Computer::connect(&settings("https://node.invalid", &socket, &state)).await?;
    let content = b"through the gateway".to_vec();
    let path = "note".to_owned();
    let write = kind::Write {
        path: path.clone(),
        from: Some(Before::Absent(true)),
        to: Sha256::digest(&content).to_vec().into(),
        content: content.clone().into(),
    };
    computer.write("a", &write).await?;
    let read = kind::Read {
        path,
        ..kind::Read::default()
    };
    assert_eq!(computer.read(&read).await?.content, content);
    let list = kind::List {
        path: folder.path().to_string_lossy().into_owned(),
    };
    assert!(!computer.list(&list).await?.entries.is_empty());

    let asked = asked.lock().map_err(|_| "poisoned")?.clone();
    assert!(!asked.is_empty());
    for line in asked {
        assert_eq!(line, "http://node.invalid:443 host=node.invalid:443");
    }
    Ok(())
}

#[tokio::test]
async fn a_url_that_is_not_https_is_refused_behind_a_gateway()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let socket = folder.path().join("gateway");
    let asked = gateway(&socket, folder.path().to_owned())?;
    let state = folder.path().join("state");

    let connected = Computer::connect(&settings("http://node.invalid", &socket, &state)).await;
    assert!(connected.is_err());
    assert!(asked.lock().map_err(|_| "poisoned")?.is_empty());
    Ok(())
}

/// A node whose own address must get nothing: whatever is asked, the gateway is asked.
async fn node_that_counts() -> std::io::Result<(String, Arc<AtomicUsize>)> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("https://{}", listener.local_addr()?);
    let called = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&called);
    tokio::spawn(async move {
        while listener.accept().await.is_ok() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    Ok((url, called))
}

#[tokio::test]
async fn without_the_gateway_nothing_goes_to_the_node() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let (url, called) = node_that_counts().await?;
    let state = folder.path().join("state");
    let missing = folder.path().join("missing");
    // A socket whose listener is gone.
    let closed = folder.path().join("closed");
    drop(std::os::unix::net::UnixListener::bind(&closed)?);

    for socket in [missing, closed] {
        let connected = Computer::connect(&settings(&url, &socket, &state)).await;
        assert!(
            matches!(connected, Err(ConnectError::Api(ApiError::Unreachable(_)))),
            "{socket:?}"
        );
    }
    assert_eq!(called.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test]
async fn a_refusal_in_plain_text_keeps_its_status() -> Result<(), Box<dyn std::error::Error>> {
    for status in [403, 429, 502, 503] {
        let folder = tempfile::tempdir()?;
        let socket = folder.path().join("gateway");
        let listener = tokio::net::UnixListener::bind(&socket)?;
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0; 4096];
                if stream.read(&mut request).await.is_ok() {
                    let answer = format!(
                        "HTTP/1.1 {status} No\r\nContent-Type: text/plain\r\n\
                         Content-Length: 8\r\nConnection: close\r\n\r\nrefused\n"
                    );
                    let _ = stream.write_all(answer.as_bytes()).await;
                }
            }
        });

        let state = folder.path().join("state");
        let connected = Computer::connect(&settings("https://node.invalid", &socket, &state)).await;

        assert!(
            matches!(
                connected,
                Err(ConnectError::Api(ApiError::Problem { status: said, ref detail, .. }))
                    if said == status && detail == "refused"
            ),
            "{status}"
        );
    }
    Ok(())
}

/// The fake behind a gateway whose connections can all be cut.
fn cuttable(socket: &Path, folder: PathBuf) -> std::io::Result<Arc<Mutex<Vec<AbortHandle>>>> {
    let listener = tokio::net::UnixListener::bind(socket)?;
    let open = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&open);
    let execs = fake_node::Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, execs) = (folder.clone(), execs.clone());
            let task = tokio::spawn(async move {
                let service = service_fn(move |request| {
                    fake_node::serve(folder.clone(), execs.clone(), request)
                });
                let http = hyper::server::conn::http1::Builder::new();
                let _ = http.serve_connection(TokioIo::new(stream), service).await;
            });
            if let Ok(mut kept) = kept.lock() {
                kept.push(task.abort_handle());
            }
        }
    });
    Ok(open)
}

#[tokio::test]
async fn a_follow_through_the_gateway_goes_on_after_a_cut() -> Result<(), Box<dyn std::error::Error>>
{
    // On a disk: the state folder may not be in memory.
    let folder = tempfile::TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
    let socket = tempfile::tempdir()?;
    let socket = socket.path().join("gateway");
    let open = cuttable(&socket, folder.path().to_owned())?;
    let state = folder.path().join("state");
    let computer = Computer::connect(&settings("https://node.invalid", &socket, &state)).await?;
    let sending = Sending {
        key: "a",
        number: 1,
    };
    let start = command::Start {
        script: "echo one; until [ -e go ]; do sleep 0.1; done; echo two".into(),
        ..command::Start::default()
    };
    computer.start(sending, &start).await?;
    let mut follow = computer.follow(sending, 0).await?;
    let behind = loop {
        if let Event::Output { offset, data } = follow.next().await? {
            break offset + data.len() as u64;
        }
    };

    for connection in open.lock().map_err(|_| "poisoned")?.drain(..) {
        connection.abort();
    }
    let cut = loop {
        if let Err(error) = follow.next().await {
            break error;
        }
    };
    assert!(matches!(cut, Error::Api(ApiError::Unreachable(_))), "{cut}");

    std::fs::write(folder.path().join("go"), "")?;
    let mut follow = computer.follow(sending, behind).await?;
    let mut rest = Vec::new();
    loop {
        match follow.next().await? {
            Event::Output { data, .. } => rest.extend_from_slice(&data),
            Event::Ended(_) => break,
            _ => {}
        }
    }
    assert_eq!(rest, b"two\n");
    Ok(())
}
