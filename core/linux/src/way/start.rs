//! Starts the program of a part with its way. It gets four open files and no environment: 3 is the socket for
//! words in their order, 4 the one for `Stop` and `Stopped`, 5 a file with its start information and 6 one with
//! the key of a model's API, empty where it has none. All four are always there, so that a part never takes
//! another file of its own for its key.

use std::fs::File;
use std::io::{self, Seek as _, Write as _};
use std::os::fd::OwnedFd;
use std::process::{Child, Command};

use adam_core_decide::{LinkId, Part};
use command_fds::{CommandFdExt as _, FdMapping};
use rustix::fs::{MemfdFlags, memfd_create};

use super::Remote;

/// Starts `command` as this part. `command` is what runs it, in its box where it has one.
///
/// # Errors
///
/// When the sockets or files cannot be made, or the program cannot be started.
pub fn start(
    remote: &Remote,
    part: Part,
    mut command: Command,
    info: &[u8],
    key: &[u8],
) -> io::Result<(LinkId, Child)> {
    let info = held("start", info)?;
    let key = held("key", key)?;
    let (link, ends) = remote.sockets(part)?;
    let files: [OwnedFd; 4] = [ends.sure.into(), ends.urgent.into(), info, key];
    let mappings = (3..)
        .zip(files)
        .map(|(child_fd, parent_fd)| FdMapping {
            parent_fd,
            child_fd,
        })
        .collect();
    command
        .env_clear()
        .fd_mappings(mappings)
        .map_err(io::Error::other)?;
    // The core's ends of the sockets see them closed where the program does not start.
    let child = command.spawn()?;
    Ok((link, child))
}

/// A file that holds `bytes` and has no name, to be read to its end.
fn held(name: &str, bytes: &[u8]) -> io::Result<OwnedFd> {
    let mut file = File::from(memfd_create(name, MemfdFlags::CLOEXEC)?);
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file.into())
}
