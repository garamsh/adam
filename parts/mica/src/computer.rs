//! One computer the connection reaches.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::watch;

use sha2::{Digest as _, Sha256};

use crate::api::{ApiError, Endpoint, Exec, Finished, NodeApi};
use crate::command::{self, Known};
use crate::guest::{self, clip};
use crate::stop::{self, Write};

/// What the spec says of a computer.
#[derive(Clone)]
pub struct Settings {
    /// Its node API.
    pub endpoint: Endpoint,
    /// Absolute path where commands start and relative paths start from. `None`: where an `exec`
    /// starts.
    pub folder: Option<String>,
    /// Absolute path on a disk of the computer that stays over a restart, for the connection's
    /// memory of past actions. `None`: `.adam` in the folder.
    pub state: Option<String>,
}

/// Why a computer cannot be registered.
#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The node API failed.
    #[error(transparent)]
    Api(#[from] ApiError),
    /// The computer lacks something the connection needs.
    #[error("the computer cannot be used: {0}")]
    Unfit(String),
}

/// A computer that was checked and can take actions.
#[derive(Clone)]
pub struct Computer {
    pub(crate) api: NodeApi,
    pub(crate) state: String,
    pub(crate) owner: String,
    user: String,
    folder: String,
    /// The folder that file actions stay in: the one the spec says, `None` for all of the computer.
    within: Option<String>,
    shell: String,
    mark: String,
    /// The core's mark under which a command may start, as it is written down; empty for any.
    core_mark: Arc<Mutex<String>>,
    /// What this connection knows of each sending, beyond the files, which a command can remove.
    pub(crate) known: Arc<Mutex<HashMap<String, Known>>>,
    /// The sendings whose `start` is not answered yet. It closes with the answer.
    pub(crate) starting: Arc<Mutex<HashMap<String, watch::Receiver<()>>>>,
}

impl Computer {
    /// Checks the computer and reads or makes the mark of its memory.
    pub async fn connect(settings: &Settings) -> Result<Self, ConnectError> {
        let api = NodeApi::new(&settings.endpoint)?;
        let arguments = [
            settings.state.clone().unwrap_or_default(),
            fresh_mark(&settings.endpoint),
            settings.folder.clone().unwrap_or_default(),
        ];
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/check.sh")
        );
        let check = Exec::script(script, arguments);
        let finished = stop::at(Write::Mark, api.run(&check)).await?;
        if finished.exit.code != 0 {
            let said = String::from_utf8_lossy(&finished.stderr);
            return Err(ConnectError::Unfit(clip(said.trim())));
        }
        let found = guest::check(&String::from_utf8_lossy(&finished.stdout))?;
        Ok(Self {
            api,
            state: found.state,
            owner: found.owner,
            user: found.user,
            folder: found.folder,
            within: settings.folder.clone(),
            shell: found.shell,
            mark: found.mark,
            core_mark: Arc::default(),
            known: Arc::default(),
            starting: Arc::default(),
        })
    }

    /// Runs a short script of the connection's own and gives what it printed.
    pub(crate) async fn script(
        &self,
        script: &str,
        arguments: &[&str],
    ) -> Result<String, ApiError> {
        let exec = exec_of(script, arguments);
        said(self.api.run(&exec).await?)
    }

    /// As [`Computer::script`], for a stop: it does not wait behind other work.
    pub(crate) async fn urgent(
        &self,
        script: &str,
        arguments: &[&str],
    ) -> Result<String, ApiError> {
        let exec = exec_of(script, arguments);
        said(self.api.run_urgent(&exec).await?)
    }

    /// Makes the smallest call there is, to see whether the computer answers.
    pub async fn probe(&self) -> Result<(), ApiError> {
        self.script(":", &[]).await?;
        Ok(())
    }

    /// The random mark kept on the computer's disk, the second part of its identity.
    pub fn mark(&self) -> &str {
        &self.mark
    }

    /// The core's mark of what this computer remembers, where one is written down.
    pub async fn core_mark(&self) -> Result<Option<Vec<u8>>, command::Error> {
        let said = self.core_mark_script("").await?;
        let mark = unhex(&said);
        if mark.is_some() {
            self.expect(said);
        }
        Ok(mark)
    }

    /// Writes the core's mark down beside what it is the mark of.
    pub async fn keep_core_mark(&self, mark: &[u8]) -> Result<(), command::Error> {
        let written: String = mark.iter().map(|b| format!("{b:02x}")).collect();
        let said = self.core_mark_script(&written).await?;
        if said != written {
            return Err(ApiError::Broken("the core's mark was not written down".into()).into());
        }
        self.expect(written);
        Ok(())
    }

    fn expect(&self, mark: String) {
        *self.expected() = mark;
    }

    /// The core's mark that a `start` of this connection is for.
    pub(crate) fn expected(&self) -> MutexGuard<'_, String> {
        self.core_mark
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    async fn core_mark_script(&self, mark: &str) -> Result<String, command::Error> {
        let script = concat!(
            include_str!("scripts/files.sh"),
            include_str!("scripts/mark.sh"),
            include_str!("scripts/core-mark.sh")
        );
        let said = self
            .script(script, &[&self.state, self.mark(), mark])
            .await?;
        match said.trim() {
            "changed" => Err(command::Error::Changed),
            said => Ok(said.to_owned()),
        }
    }

    /// The user commands run as: its name, or its number when it has none.
    pub fn user(&self) -> &str {
        &self.user
    }

    /// The shell that runs scripts.
    pub fn shell(&self) -> &str {
        &self.shell
    }

    /// Where a command starts and a relative path starts from.
    pub fn folder(&self) -> &str {
        &self.folder
    }

    /// The folder that file actions stay in. It keeps no command in: those reach all that their
    /// user reaches.
    pub(crate) fn within(&self) -> Option<&str> {
        self.within.as_deref()
    }
}

/// The bytes of a mark as it is written down, or nothing of what is none.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let pairs = text.as_bytes().chunks(2);
    let bytes: Option<Vec<u8>> = pairs
        .map(|pair| {
            let pair = std::str::from_utf8(pair).ok().filter(|p| p.len() == 2)?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect();
    bytes.filter(|bytes| !bytes.is_empty())
}

fn exec_of(script: &str, arguments: &[&str]) -> Exec {
    Exec::script(script, arguments.iter().map(|a| (*a).to_owned()))
}

fn said(finished: Finished) -> Result<String, ApiError> {
    if finished.exit.code != 0 {
        let said = String::from_utf8_lossy(&finished.stderr);
        return Err(ApiError::Broken(format!(
            "a script failed: {}",
            clip(said.trim())
        )));
    }
    Ok(String::from_utf8_lossy(&finished.stdout).into_owned())
}

/// Unlike the mark of any other computer or connection; only the first one written is kept.
fn fresh_mark(endpoint: &Endpoint) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let seed = format!(
        "{}/{} {} {:p}",
        endpoint.namespace,
        endpoint.name,
        now.as_nanos(),
        endpoint
    );
    let digest = Sha256::digest(seed.as_bytes());
    digest.iter().take(16).map(|b| format!("{b:02x}")).collect()
}
