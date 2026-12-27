//! The connection behind a gateway: a Unix socket that is told the node's address in the request.

#[path = "support/fake.rs"]
#[expect(
    dead_code,
    reason = "this file serves the fake itself, so what starts it is unused"
)]
mod fake;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use adam_contract::files::v1alpha1 as kind;
use adam_contract::files::v1alpha1::write::From as Before;
use adam_mica::api::Endpoint;
use adam_mica::{Computer, Settings};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use sha2::{Digest as _, Sha256};

/// Serves the fake node API as a gateway would be spoken to, and keeps each request line.
fn gateway(socket: &Path, folder: PathBuf) -> std::io::Result<Arc<Mutex<Vec<String>>>> {
    let listener = tokio::net::UnixListener::bind(socket)?;
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, seen) = (folder.clone(), Arc::clone(&seen));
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
                    fake::serve(folder.clone(), request)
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
    let folder = tempfile::tempdir()?;
    let socket = folder.path().join("gateway");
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
