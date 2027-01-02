//! What a suite puts and reads files of a check with, when the computer is not this machine: it
//! takes a `sh` script on standard input, runs it on the computer and gives back what it printed and
//! its exit status. It calls the node API's `exec` itself, apart from the plugin under test.
//!
//! `folder-shell`, as `--folder-shell` calls it, with `ADAM_TEST_MICA_URL`, `ADAM_TEST_MICA_COMPUTER` as
//! `namespace/name`, `ADAM_TEST_MICA_TOKEN_FILE` and, where the node's certificate has an authority
//! of its own, `ADAM_TEST_MICA_CA_FILE`.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::process::ExitCode;

use adam_mica_link::api::{Endpoint, Exec, ExecEvent, NodeApi};

fn variable(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("{name} is needed"))
}

async fn run() -> Result<i32, Box<dyn Error>> {
    let computer = variable("ADAM_TEST_MICA_COMPUTER")?;
    let (namespace, name) = computer
        .split_once('/')
        .ok_or("ADAM_TEST_MICA_COMPUTER is not namespace/name")?;
    let token = std::fs::read_to_string(variable("ADAM_TEST_MICA_TOKEN_FILE")?)?;
    let ca_pem = variable("ADAM_TEST_MICA_CA_FILE")
        .ok()
        .map(std::fs::read)
        .transpose()?;
    let api = NodeApi::new(&Endpoint {
        url: variable("ADAM_TEST_MICA_URL")?,
        namespace: namespace.to_owned(),
        name: name.to_owned(),
        token: token.trim().to_owned(),
        token_file: None,
        ca_pem,
        gateway: None,
        gateway_puts_token: false,
    })?;
    let mut script = String::new();
    std::io::stdin().read_to_string(&mut script)?;
    // Passed on as it comes: a suite reads files larger than the connection takes of one answer.
    let mut stream = api.exec(&Exec::script(&script, [])).await?;
    loop {
        match stream.next().await? {
            ExecEvent::Stdout(data) => std::io::stdout().write_all(&data)?,
            ExecEvent::Stderr(data) => std::io::stderr().write_all(&data)?,
            ExecEvent::Exit(exit) => return Ok(exit.code),
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(code) => ExitCode::from(u8::try_from(code).unwrap_or(125)),
        Err(error) => {
            eprintln!("folder-shell: {error}");
            ExitCode::from(125)
        }
    }
}
