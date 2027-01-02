//! A call over the gateway's Unix socket. The request line holds the whole address, which is how an
//! HTTP proxy is told where to carry a request.

use std::path::Path;

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::header::{HOST, HeaderValue};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;

use super::ApiError;

/// Sends one request on a connection of its own, which ends when the answer's body is dropped.
pub(super) async fn send(
    socket: &Path,
    request: reqwest::Request,
) -> Result<reqwest::Response, ApiError> {
    let unreachable =
        |error: &dyn std::fmt::Display| ApiError::Unreachable(format!("the gateway: {error}"));
    let url = request.url();
    let host = url.host_str().unwrap_or_default();
    // `port` is `None` for the default of `http`, and the gateway has to see the node's.
    let port = url.port_or_known_default().unwrap_or(80);
    let authority = HeaderValue::from_str(&format!("{host}:{port}"))
        .map_err(|_| ApiError::Broken("a host that is none".into()))?;
    let mut outgoing = hyper::Request::builder()
        .method(request.method().clone())
        .uri(url.as_str());
    if let Some(headers) = outgoing.headers_mut() {
        headers.clone_from(request.headers());
        headers.insert(HOST, authority);
    }
    let body = request.body().and_then(reqwest::Body::as_bytes);
    let outgoing = outgoing
        .body(Full::new(
            body.map(Bytes::copy_from_slice).unwrap_or_default(),
        ))
        .map_err(|error| ApiError::Broken(error.to_string()))?;
    let stream = UnixStream::connect(socket)
        .await
        .map_err(|error| unreachable(&error))?;
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|error| unreachable(&error))?;
    // What the connection fails with, the request and the body say too.
    tokio::spawn(connection);
    let response = sender
        .send_request(outgoing)
        .await
        .map_err(|error| unreachable(&error))?;
    Ok(response.map(reqwest::Body::wrap).into())
}
