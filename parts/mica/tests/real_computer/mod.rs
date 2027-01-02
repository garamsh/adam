//! A real computer, named by the environment. What is missing fails the test.

use std::env;
use std::error::Error;

use adam_mica_link::api::{Endpoint, Exec, NodeApi};
use adam_mica_link::{Computer, Settings};

fn needed(name: &str) -> Result<String, String> {
    env::var(name).map_err(|_| format!("the live tests need {name}"))
}

/// A computer no bot uses, with a folder of this test's own.
pub struct Live {
    pub computer: Computer,
    pub api: NodeApi,
    pub folder: String,
}

/// `name` makes the folder unlike that of another test.
pub async fn connect(name: &str) -> Result<Live, Box<dyn Error>> {
    let url = needed("ADAM_TEST_MICA_URL")?;
    let computer = needed("ADAM_TEST_MICA_COMPUTER")?;
    let (namespace, sandbox) = computer
        .split_once('/')
        .ok_or("ADAM_TEST_MICA_COMPUTER is <namespace>/<name>")?;
    let token = std::fs::read_to_string(needed("ADAM_TEST_MICA_TOKEN_FILE")?)?;
    // Only a node API whose authority the system does not know needs it.
    let ca_pem = match env::var("ADAM_TEST_MICA_CA_FILE") {
        Ok(file) => Some(std::fs::read(file)?),
        Err(_) => None,
    };
    let endpoint = Endpoint {
        url,
        namespace: namespace.into(),
        name: sandbox.into(),
        token: token.trim().into(),
        token_file: None,
        ca_pem,
        gateway: None,
        gateway_puts_token: false,
    };
    let api = NodeApi::new(&endpoint)?;
    // Whoever runs the tests may say where, to remove it after a test that failed.
    let root = env::var("ADAM_TEST_MICA_ROOT").unwrap_or_else(|_| "/workspace".into());
    let folder = format!("{root}/.adam-test-{name}-{}", std::process::id());
    let state = format!("{folder}/.adam");
    let computer = Computer::connect(&Settings {
        endpoint,
        folder: None,
        state: Some(state),
    })
    .await?;
    Ok(Live {
        computer,
        api,
        folder,
    })
}

impl Live {
    /// Runs a script in the test's folder, which it makes, and gives its output.
    pub async fn sh(&self, script: &str) -> Result<String, Box<dyn Error>> {
        let script = format!("mkdir -p {0} && cd {0} && {script}", self.folder);
        let finished = self.api.run(&Exec::script(&script, [])).await?;
        if finished.exit.code != 0 {
            return Err(String::from_utf8_lossy(&finished.stderr)
                .into_owned()
                .into());
        }
        Ok(String::from_utf8_lossy(&finished.stdout).into_owned())
    }

    /// Removes the test's folder.
    pub async fn end(self) -> Result<(), Box<dyn Error>> {
        let script = format!("rm -rf {}", self.folder);
        self.api.run(&Exec::script(&script, [])).await?;
        Ok(())
    }
}
