//! What a suite puts and reads files of a check with, when the computer is not this machine: it
//! takes a `sh` script on standard input, runs it in a folder of the computer and gives back what it
//! printed and its exit status. It calls the node API's `exec` itself, apart from the plugin under
//! test.
//!
//! `folder-shell <folder>`, with `ADAM_TEST_MICA_URL`, `ADAM_TEST_MICA_COMPUTER` as
//! `namespace/name`, `ADAM_TEST_MICA_TOKEN_FILE` and, where the node's certificate has an authority
//! of its own, `ADAM_TEST_MICA_CA_FILE`.

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::process::ExitCode;

use adam_mica::api::{Endpoint, Exec, NodeApi};

fn variable(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("{name} is needed"))
}

async fn run() -> Result<i32, Box<dyn Error>> {
    let folder = std::env::args()
        .nth(1)
        .ok_or("the folder on the computer is needed")?;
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
    })?;
    let mut script = String::new();
    std::io::stdin().read_to_string(&mut script)?;
    let script = format!("mkdir -p -- \"$1\" && cd -- \"$1\" || exit 125\n{script}");
    let finished = api.run(&Exec::script(&script, [folder])).await?;
    std::io::stdout().write_all(&finished.stdout)?;
    std::io::stderr().write_all(&finished.stderr)?;
    Ok(finished.exit.code)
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
