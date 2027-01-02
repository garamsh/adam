//! The folder of one body (`docs/architecture/plugins.md`, "The body's folder").

use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use rustix::fs::{FlockOperation, flock};

use crate::Failure;

/// The most bytes the path of a Unix socket has on Linux and macOS alike.
const MAX_SOCKET_PATH: usize = 103;

pub struct Folder {
    pub name: String,
    pub path: PathBuf,
}

impl Folder {
    /// Names the folder of a body and makes nothing.
    pub fn of(home: &Path, state_home: &Path, name: &str) -> Result<Self, Failure> {
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if name.is_empty() || !name.bytes().all(plain) {
            return Err(Failure::new(format!(
                "{name:?} is not the name of a body: want `[a-z0-9-]`"
            )));
        }
        let state = if state_home.is_absolute() {
            state_home.to_owned()
        } else {
            home.join(".local").join("state")
        };
        let folder = Self {
            name: name.to_owned(),
            path: state.join("adam").join(name),
        };
        let longest = folder.launcher_socket().as_os_str().len();
        if longest > MAX_SOCKET_PATH {
            return Err(Failure::new(format!(
                "the folder {} is too long: the path of a socket in it has {longest} bytes, and at most {MAX_SOCKET_PATH} work; set XDG_STATE_HOME to a shorter folder",
                folder.path.display()
            )));
        }
        Ok(folder)
    }

    pub fn body_socket(&self) -> PathBuf {
        self.path.join("body.sock")
    }

    pub fn launcher_socket(&self) -> PathBuf {
        self.path.join("launcher.sock")
    }

    /// Where `adam stop` asks.
    pub fn stop_socket(&self) -> PathBuf {
        self.path.join("cli.sock")
    }

    pub fn run_lock(&self) -> PathBuf {
        self.path.join("cli").join("run.lock")
    }

    /// The log of the core or of the launcher.
    pub fn log(&self, name: &str) -> PathBuf {
        self.path.join("logs").join(format!("{name}.log"))
    }

    pub fn cursor(&self) -> PathBuf {
        self.path.join("cli").join("cursor")
    }

    pub fn cursor_lock(&self) -> PathBuf {
        self.path.join("cli").join("cursor.lock")
    }

    /// Whether an `adam run` holds this body.
    pub fn running(&self) -> Result<bool, Failure> {
        let path = self.run_lock();
        match std::fs::metadata(&path) {
            Err(why) if why.kind() == ErrorKind::NotFound => Ok(false),
            // The lock is let go as the file is closed.
            _ => Ok(lock(&path, FlockOperation::NonBlockingLockShared)?.is_none()),
        }
    }
}

/// Takes the lock of a file, which lasts until the file is closed or the process ends. Nothing when
/// another process holds it.
pub fn lock(path: &Path, how: FlockOperation) -> Result<Option<File>, Failure> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(|why| Failure::new(format!("open a lock: {why}")))?;
    match flock(&file, how) {
        Ok(()) => Ok(Some(file)),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(why) => Err(Failure::new(format!("lock {}: {why}", path.display()))),
    }
}

/// Whether a program accepts a connection on a socket.
pub fn answers(socket: &Path) -> bool {
    UnixStream::connect(socket).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_body_without_a_state_home_is_in_the_home_folder() -> Result<(), Failure> {
        for state_home in ["", "state"] {
            let folder = Folder::of(Path::new("/home/a"), Path::new(state_home), "demo")?;
            assert_eq!(
                folder.path,
                Path::new("/home/a/.local/state/adam/demo"),
                "{state_home:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_folder_too_long_for_a_socket_is_refused() {
        let home = Path::new("/home/a");

        let refused = Folder::of(home, Path::new(""), &"n".repeat(100));

        let why = refused.err().map(|why| why.to_string()).unwrap_or_default();
        assert!(
            why.contains("set XDG_STATE_HOME to a shorter folder"),
            "{why}"
        );
        assert!(Folder::of(home, Path::new(""), "n").is_ok());
    }
}
