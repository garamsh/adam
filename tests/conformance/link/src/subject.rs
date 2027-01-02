//! The program under test. It gets the two streams of its way as a plugin of today gets its sockets: on
//! descriptor 3 the one for its words, on 4 the urgent one. `--dir <folder>` is where it may keep what has to
//! outlive it.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use command_fds::{CommandFdExt, FdMapping};
use rustix::net::sockopt::set_socket_send_buffer_size;

use crate::way::Way;

/// What to start.
#[derive(Clone, Debug)]
pub struct Subject {
    /// The executable.
    pub program: PathBuf,
    /// Its arguments, before `--dir`.
    pub arguments: Vec<String>,
}

/// A started one. It is killed when this is dropped.
pub struct Running(pub(crate) Child);

impl Subject {
    /// Starts it, and gives the other end of its way.
    pub fn start(&self, folder: &Path) -> io::Result<(Running, Way)> {
        let (sure, its_sure) = UnixStream::pair()?;
        let (urgent, its_urgent) = UnixStream::pair()?;
        // As little as the system allows, so that a program whose words are not read soon has to wait.
        set_socket_send_buffer_size(&its_sure, 1).map_err(io::Error::from)?;
        let child = Command::new(&self.program)
            .args(&self.arguments)
            .arg("--dir")
            .arg(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .fd_mappings(vec![
                FdMapping {
                    parent_fd: OwnedFd::from(its_sure),
                    child_fd: 3,
                },
                FdMapping {
                    parent_fd: OwnedFd::from(its_urgent),
                    child_fd: 4,
                },
            ])
            .map_err(io::Error::other)?
            .spawn()?;
        Ok((Running(child), Way::new(sure, urgent)?))
    }
}

impl Running {
    /// Waits this long for it to end by itself.
    pub(crate) fn ends(&mut self, within: Duration) -> bool {
        let until = Instant::now() + within;
        while Instant::now() < until {
            if !matches!(self.0.try_wait(), Ok(None)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // Both fail only when it has ended already.
        let _ended = self.0.kill();
        let _status = self.0.wait();
    }
}
