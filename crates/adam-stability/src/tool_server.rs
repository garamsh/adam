//! The fake tool server. It speaks the Streamable HTTP of the specification before the newest one, and
//! has one tool, which runs the command of a task in the folder of the computer. A call goes on when
//! its caller is gone, as at a server that does not notice.

use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::header::{CONTENT_TYPE, HeaderValue};
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio_rustls::TlsAcceptor;

use crate::needs::Missing;
use crate::script::Task;
use crate::server::Server;

/// The text of a call whose command ran to its end.
pub const DONE: &str = "added";

/// The tool server of one run. Dropping it ends it.
#[derive(Debug)]
pub struct ToolServer(Server);

impl ToolServer {
    /// Starts one whose commands run in `folder`.
    pub fn start(folder: &Path) -> Result<ToolServer, Missing> {
        let folder: Arc<Path> = folder.into();
        let server = Server::start(move |socket, tls| serve(socket, tls, Arc::clone(&folder)))?;
        Ok(ToolServer(server))
    }

    /// The host and port to reach it at.
    pub fn address(&self) -> &str {
        self.0.address()
    }
}

async fn serve(socket: UnixStream, tls: TlsAcceptor, folder: Arc<Path>) {
    let Ok(socket) = tls.accept(socket).await else {
        return;
    };
    let service = service_fn(|request| answer(request, &folder));
    // A connection plugin that is killed leaves this one, so how it ends says nothing.
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(socket), service)
        .await;
}

async fn answer(
    request: Request<Incoming>,
    folder: &Path,
) -> Result<Response<Full<Bytes>>, Infallible> {
    if request.method() != hyper::Method::POST {
        // It offers no stream of its own and keeps no session.
        return Ok(respond(StatusCode::METHOD_NOT_ALLOWED, None));
    }
    let Ok(body) = request.into_body().collect().await else {
        return Ok(respond(StatusCode::BAD_REQUEST, None));
    };
    let message: Value = serde_json::from_slice(&body.to_bytes()).unwrap_or_default();
    if message["id"].is_null() {
        return Ok(respond(StatusCode::ACCEPTED, None));
    }
    let mut said = json!({"jsonrpc": "2.0", "id": message["id"]});
    match result(&message, folder).await {
        Some(result) => said["result"] = result,
        None => said["error"] = json!({"code": -32601, "message": "method not found"}),
    }
    Ok(respond(StatusCode::OK, Some(&said)))
}

/// The result of a request, or nothing for a method that the server does not know.
async fn result(message: &Value, folder: &Path) -> Option<Value> {
    Some(match message["method"].as_str()? {
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "lines", "version": "1"},
        }),
        "ping" => json!({}),
        "tools/list" => json!({"tools": [{
            "name": "add_line",
            "description": "Runs the command of a task.",
            "inputSchema": {
                "type": "object",
                "properties": {"task": {"type": "integer"}},
                "required": ["task"],
            },
        }]}),
        "tools/call" => {
            let number = message["params"]["arguments"]["task"].as_u64();
            let number = number.and_then(|number| u32::try_from(number).ok());
            let ran = add_line(number, folder.to_owned()).await;
            let text = match &ran {
                Ok(()) => DONE.to_owned(),
                Err(error) => error.to_string(),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": ran.is_err()})
        }
        _ => return None,
    })
}

async fn add_line(number: Option<u32>, folder: PathBuf) -> io::Result<()> {
    let number = number.ok_or_else(|| io::Error::other("no task is named"))?;
    let status = Command::new("sh")
        .args(["-c", &Task { number }.command()])
        .current_dir(folder)
        .stdin(Stdio::null())
        .status()
        .await?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("the command: {status}")))
    }
}

fn respond(status: StatusCode, message: Option<&Value>) -> Response<Full<Bytes>> {
    let body = message.map_or_else(Bytes::new, |message| Bytes::from(message.to_string()));
    let mut response = Response::new(Full::new(body));
    *response.status_mut() = status;
    if message.is_some() {
        let json = HeaderValue::from_static("application/json");
        response.headers_mut().insert(CONTENT_TYPE, json);
    }
    response
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::script::NUMBERS_FILE;

    async fn call(task: &Value, folder: &Path) -> Value {
        let params = json!({"name": "add_line", "arguments": {"task": task}});
        let message = json!({"id": 1, "method": "tools/call", "params": params});
        result(&message, folder).await.unwrap_or_default()
    }

    #[tokio::test]
    async fn a_call_runs_the_command_of_its_task_once() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!("adam-lines-{}", std::process::id()));
        fs::create_dir_all(&folder)?;

        let done = call(&json!(7), &folder).await;
        let refused = call(&json!("seven"), &folder).await;

        assert_eq!(done["content"][0]["text"], DONE);
        assert_eq!(refused["isError"], true);
        assert_eq!(fs::read_to_string(folder.join(NUMBERS_FILE))?, "7\n");
        fs::remove_dir_all(&folder)
    }

    #[tokio::test]
    async fn a_method_it_does_not_know_has_no_result() {
        let asked = json!({"id": 1, "method": "server/discover"});

        assert_eq!(result(&asked, Path::new("/")).await, None);
    }
}
