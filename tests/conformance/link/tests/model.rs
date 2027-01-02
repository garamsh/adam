//! The fake model as a program: what it calls for the lines of a text.

use std::error::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};

const PROGRAM: &str = env!("CARGO_BIN_EXE_adam-conformance-link");

#[test]
fn each_line_of_a_text_is_one_call_and_other_lines_are_none() -> Result<(), Box<dyn Error>> {
    let mut served = Command::new(PROGRAM)
        .args(["fake", "model", "--model-key", "made-up"])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut address = String::new();
    BufReader::new(served.stdout.take().ok_or("no output")?).read_line(&mut address)?;

    let text = "Do this.\nrun ls\ncall edit {\"path\":\"a\"}\ncall wait not-arguments";
    let body = serde_json::json!({"messages": [{"role": "user", "content": text}]}).to_string();
    let mut socket = TcpStream::connect(address.trim())?;
    write!(
        socket,
        "POST /v1/messages HTTP/1.1\r\nx-api-key: made-up\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )?;
    let mut answer = String::new();
    socket.read_to_string(&mut answer)?;
    served.kill()?;
    served.wait()?;

    let calls: Vec<serde_json::Value> = answer
        .lines()
        .filter_map(|line| serde_json::from_str(line.strip_prefix("data: ")?).ok())
        .collect();
    let made: Vec<(&str, &str)> = calls
        .iter()
        .filter_map(|event| {
            let name = event["content_block"]["name"].as_str();
            let input = event["delta"]["partial_json"].as_str();
            name.map(|name| ("tool", name))
                .or_else(|| input.map(|input| ("input", input)))
        })
        .collect();
    assert_eq!(
        made,
        [
            ("tool", "run"),
            ("input", r#"{"command":"ls"}"#),
            ("tool", "edit"),
            ("input", r#"{"path":"a"}"#),
        ]
    );
    Ok(())
}
