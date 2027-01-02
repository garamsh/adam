//! A tool server of the Model Context Protocol, version 2025-11-25, over Streamable HTTP, with the tools that the
//! suite `tools` calls: `echo` gives back its arguments as text, `count` adds a line to the file `counter` in the
//! folder that the path of the address names and answers with the number of lines, `fail` answers with an error,
//! and `slow` answers after `ms` milliseconds.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

/// Serves until the process ends, and returns where.
pub fn serve() -> io::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let address = listener.local_addr()?;
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            // A connection that breaks is seen by who made it.
            thread::spawn(move || answer(stream));
        }
    });
    Ok(address)
}

fn call(folder: &str, params: &Value) -> io::Result<Option<(String, bool)>> {
    let arguments = &params["arguments"];
    Ok(Some(match params["name"].as_str() {
        Some("echo") => (arguments.to_string(), false),
        Some("count") => {
            let counter = Path::new(folder).join("counter");
            let mut file = OpenOptions::new()
                .append(true)
                .create(true)
                .open(&counter)?;
            file.write_all(b"call\n")?;
            let calls = fs::read_to_string(counter)?.lines().count();
            (calls.to_string(), false)
        }
        Some("fail") => ("it does not work".to_owned(), true),
        Some("slow") => {
            let ms = arguments["ms"].as_u64().unwrap_or_default();
            thread::sleep(Duration::from_millis(ms));
            ("slept".to_owned(), false)
        }
        _ => return Ok(None),
    }))
}

/// The result of a method, or `None` for one that the server does not have.
fn result(folder: &str, method: &str, params: &Value) -> io::Result<Option<Value>> {
    Ok(match method {
        "initialize" => Some(json!({
            "protocolVersion": "2025-11-25",
            "capabilities": {"tools": {}},
            "serverInfo": {"name": "suite", "version": "1"},
        })),
        "tools/list" => {
            let object = json!({"type": "object"});
            let tools = ["echo", "count", "fail", "slow"];
            let tools = tools.map(|name| json!({"name": name, "inputSchema": object}));
            Some(json!({"tools": tools}))
        }
        "tools/call" => call(folder, params)?.map(|(text, is_error)| {
            json!({"content": [{"type": "text", "text": text}], "isError": is_error})
        }),
        _ => None,
    })
}

/// Answers one request.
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
