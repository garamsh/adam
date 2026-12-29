//! What every check needs around the program under test: a folder of its own, programs that end with
//! the check, and a clock.

use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use adam_contract::core::v1alpha1::Program;
use command_fds::{CommandFdExt, FdMapping};
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;
use tokio::process::{Child, Command};

use crate::boxes::{now_ms, random_text};
use crate::suite::Failure;
use crate::suite::mail::SOON;

/// A folder that goes with the check.
#[derive(Debug)]
pub struct TempFolder(PathBuf);

impl TempFolder {
    /// Makes one.
    pub fn new() -> io::Result<Self> {
        let path = std::env::temp_dir().join(format!("adam-{}", random_text(8)));
        fs::create_dir_all(path.join("bodies"))?;
        // A launcher takes no body's folder that others can open.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(path.join("bodies/b"))?;
        fs::create_dir(path.join("work"))?;
        Ok(Self(path.canonicalize()?))
    }

    /// The body's folder.
    pub fn body(&self) -> PathBuf {
        self.0.join("bodies/b")
    }

    /// The folder that the agent works in.
    pub fn work(&self) -> PathBuf {
        self.0.join("work")
    }

    /// The folder itself.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The SHA-256 of a file.
pub fn digest_of(path: &Path) -> io::Result<Vec<u8>> {
    Ok(Sha256::digest(fs::read(path)?).to_vec())
}

/// The program that this process runs.
pub fn this_program(arguments: &[&str]) -> io::Result<Program> {
    let path = std::env::current_exe()?;
    Ok(Program {
        digest: digest_of(&path)?.into(),
        path: path.to_string_lossy().into_owned(),
        arguments: arguments.iter().map(|&word| word.to_owned()).collect(),
    })
}

/// Starts a program that ends with the check.
pub fn spawn(
    program: &Path,
    arguments: &[String],
    log: &Path,
    descriptors: Vec<FdMapping>,
) -> io::Result<Child> {
    let log = fs::File::options().create(true).append(true).open(log)?;
    let mut command = std::process::Command::new(program);
    command
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .fd_mappings(descriptors)
        .map_err(io::Error::other)?;
    Command::from(command).kill_on_drop(true).spawn()
}

/// Connects to a socket as soon as somebody listens there.
pub async fn connect(path: &Path) -> Result<UnixStream, Failure> {
    let tried = tokio::time::timeout(SOON, async {
        loop {
            if let Ok(socket) = UnixStream::connect(path).await {
                return socket;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    tried
        .await
        .map_err(|_| Failure(format!("nobody listens on {}", path.display())))
}

/// The body's clock of the played core.
pub fn now_ns() -> i64 {
    i64::try_from(now_ms())
        .unwrap_or(0)
        .saturating_mul(1_000_000)
}
