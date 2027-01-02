//! The suite `tools` of adam-conformance, against the built program and a small tool server.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// The result of a method, or `None` for one that the server does not have. The four tools are the
/// ones that the suite asks of a server; `counter` is in the folder that the path names.
fn result(folder: &str, method: &str, params: &Value) -> io::Result<Option<Value>> {
    let object = json!({"type": "object"});
    Ok(Some(match method {
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "fake", "version": "1"},
        }),
        "tools/list" => {
            let tools = ["echo", "count", "fail", "slow"];
            let tools = tools.map(|name| json!({"name": name, "inputSchema": object}));
            json!({"tools": tools})
        }
        "tools/call" => {
            let arguments = &params["arguments"];
            let (text, is_error) = match params["name"].as_str() {
                Some("echo") => (arguments.to_string(), false),
                Some("count") => {
                    let counter = Path::new(folder).join("counter");
                    let mut file = OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open(&counter)?;
                    file.write_all(b"call\n")?;
                    (
                        fs::read_to_string(counter)?.lines().count().to_string(),
                        false,
                    )
                }
                Some("fail") => ("it does not work".to_owned(), true),
                Some("slow") => {
                    let ms = arguments["ms"].as_u64().unwrap_or_default();
                    thread::sleep(Duration::from_millis(ms));
                    ("slept".to_owned(), false)
                }
                _ => return Ok(None),
            };
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }
        _ => return Ok(None),
    }))
}

/// Answers one request of Streamable HTTP, as a server of the version 2025-11-25 does.
fn answer(mut stream: TcpStream) -> io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut words = first.split(' ');
    let (verb, folder) = (
        words.next().unwrap_or_default(),
        words.next().unwrap_or_default(),
    );
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line == "\r\n" {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            length = value.trim().parse().unwrap_or_default();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let request: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (status, body) = if verb != "POST" {
        ("405 Method Not Allowed", String::new())
    } else if request["id"].is_null() {
        ("202 Accepted", String::new())
    } else {
        let method = request["method"].as_str().unwrap_or_default();
        let mut said = json!({"jsonrpc": "2.0", "id": request["id"]});
        match result(folder, method, &request["params"])? {
            Some(result) => said["result"] = result,
            None => said["error"] = json!({"code": -32601, "message": "no such method"}),
        }
        ("200 OK", said.to_string())
    };
    write!(
        stream,
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\
         connection: close\r\n\r\n{body}",
        body.len()
    )
}

#[test]
fn the_part_passes_the_suite_tools() -> io::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A connection that breaks is seen by the part.
            thread::spawn(move || answer(stream));
        }
    });

    let program = Path::new(env!("CARGO_BIN_EXE_adam-tools"));
    // The suites start their fakes from their own program, so it is run and not linked. Cargo
    // builds no program of another package for a test.
    let mut build = Command::new(env!("CARGO"));
    build.args(["build", "--locked", "-p", "adam-conformance"]);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    assert!(build.status()?.success());
    let ran = Command::new(program.with_file_name("adam-conformance"))
        .args(["suite", "tools", "--setting"])
        // Each check has its own folder, which the path of the address names to the server.
        .arg(format!("url=http://{address}{{folder}}"))
        .arg("--")
        .arg(program)
        .output()?;
    assert!(
        ran.status.success(),
        "{}{}",
        String::from_utf8_lossy(&ran.stdout),
        String::from_utf8_lossy(&ran.stderr)
    );
    Ok(())
}
