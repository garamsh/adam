//! The lock that keeps every brain with a key off a machine while a unit acts there outside a box.

use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

use rustix::fs::{FlockOperation, flock};

/// The lock, as a core has it for a unit. It is given up at once when this is dropped, also while a
/// process that is being started has a copy of the file.
#[derive(Debug)]
pub struct Outside(OwnedFd);

impl Outside {
    /// The one that came with the launcher's answer.
    pub fn received(files: Vec<OwnedFd>) -> Option<Self> {
        files.into_iter().next().map(Self)
    }
}

impl Drop for Outside {
    fn drop(&mut self) {
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

/// The lock at `path` for one more unit, as a launcher lends it. The launcher only closes its own.
pub fn lend(path: &Path) -> io::Result<OwnedFd> {
    let file = open(path)?;
    flock(&file, FlockOperation::NonBlockingLockShared)?;
    Ok(file)
}

/// Whether no unit has the lock at `path`.
pub fn is_free(path: &Path) -> io::Result<bool> {
    match flock(open(path)?, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(true),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

/// The file, without the lock.
pub fn open(path: &Path) -> io::Result<OwnedFd> {
    let mut options = File::options();
    options.create(true).truncate(false).write(true);
    Ok(options.open(path)?.into())
}
