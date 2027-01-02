//! What every check needs around the program under test: a folder of its own, the frames of its
//! sockets and a clock.

use std::fs;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_contract::core::v1beta1::Program;
use adam_launcher::frames;
use prost::Message;
use sha2::{Digest, Sha256};
use tokio::net::UnixStream;

use crate::Failure;
use crate::mail::SOON;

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

/// Random characters `[a-z0-9]`.
pub fn random_text(length: usize) -> String {
    let mut bytes = vec![0; length];
    rustix::rand::getrandom(bytes.as_mut_slice(), rustix::rand::GetRandomFlags::empty())
        .expect("the system gives random bytes");
    bytes
        .iter()
        .map(|byte| char::from(b"abcdefghijklmnopqrstuvwxyz012345"[usize::from(byte % 32)]))
        .collect()
}

/// The program that this process runs.
pub fn this_program(arguments: &[&str]) -> io::Result<Program> {
    let path = std::env::current_exe()?;
    Ok(Program {
        digest: Sha256::digest(fs::read(&path)?).to_vec().into(),
        path: path.to_string_lossy().into_owned(),
        arguments: arguments.iter().map(|&word| word.to_owned()).collect(),
    })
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

/// Sends a message as one frame, and the open files with its first byte.
pub async fn send<M: Message>(
    socket: &UnixStream,
    message: &M,
    files: &[OwnedFd],
) -> io::Result<()> {
    let length = u32::try_from(message.encoded_len()).map_err(io::Error::other)?;
    let mut frame = length.to_be_bytes().to_vec();
    message.encode(&mut frame).map_err(io::Error::other)?;
    frames::write(socket, &frame, files).await
}

/// The next message and the open files that came with it, or `None` when the other side has ended. It
/// may not be dropped before it ends.
pub async fn receive<M: Message + Default>(
    socket: &UnixStream,
) -> io::Result<Option<(M, Vec<OwnedFd>)>> {
    let Some((body, files)) = frames::read(socket).await? else {
        return Ok(None);
    };
    let message = M::decode(body.as_slice()).map_err(io::Error::other)?;
    Ok(Some((message, files)))
}
