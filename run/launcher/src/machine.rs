//! What the launchers of all bodies on a machine know of each other: whether a brain that holds a
//! key runs, and whether a unit acts here outside a box. The two cannot be at once.
//!
//! Each is a lock that many may hold, and none is held by a launcher, which may be gone while they
//! count: that of a brain is held by its box, that of a unit by the core that has it.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::{FlockOperation, flock};
use rustix::io::Errno;

use crate::disk::{DiskError, failed};

const KEYS: &str = "keys";
const OUTSIDE: &str = "outside";

/// Why a lock was not given.
#[derive(Debug, thiserror::Error)]
pub enum MachineError {
    /// A unit wants to act outside a box while a brain holds a key here.
    #[error("a brain that holds a key runs on this machine, and the unit acts on it outside a box")]
    KeyHere,
    /// A brain with a key is to start while a unit acts here outside a box.
    #[error("the brain holds a key, and a unit acts on this machine outside a box")]
    OutsideHere,
    /// The disk or the kernel refused.
    #[error("what bodies share: {0}")]
    Disk(#[from] DiskError),
}

/// A lock that others may hold too. It is held for as long as this file, or a copy of it that a
/// process was given, is open.
#[derive(Debug)]
pub struct Held(File);

impl AsFd for Held {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

impl From<Held> for OwnedFd {
    fn from(held: Held) -> Self {
        held.0.into()
    }
}

/// Keeps two launchers from looking at the same time, until it is dropped.
pub(crate) struct Guard(File);

impl Drop for Guard {
    fn drop(&mut self) {
        // Closing alone leaves the lock held while a process that is being started has the file too.
        // It fails only for a file that is not open.
        let _ = flock(&self.0, FlockOperation::Unlock);
    }
}

/// How long another launcher is waited for, which holds the guard while it looks and writes. The
/// launcher has one thread, so nothing else is done meanwhile.
const GUARD_WITHIN: Duration = Duration::from_secs(5);
/// How often the guard is asked for meanwhile.
const ASK_EVERY: Duration = Duration::from_millis(5);

/// The folder of what the bodies of a machine share.
#[derive(Clone, Debug)]
pub struct Machine {
    folder: PathBuf,
}

impl Machine {
    /// The folder that the launchers of all bodies of this user name.
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The lock of a brain that holds a key, for its box to hold.
    pub fn brain_with_key(&self) -> Result<Held, MachineError> {
        self.hold(KEYS, OUTSIDE, MachineError::OutsideHere)
    }

    /// The lock of a unit that acts outside a box, for the core that has it to hold.
    pub fn unit_outside(&self) -> Result<Held, MachineError> {
        self.hold(OUTSIDE, KEYS, MachineError::KeyHere)
    }

    /// Takes one lock when nobody has the other.
    fn hold(&self, own: &str, other: &str, refused: MachineError) -> Result<Held, MachineError> {
        let _guard = self.guard()?;
        let looked = self.open(other)?;
        match lock(&looked, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(Errno::WOULDBLOCK) => return Err(refused),
            Err(error) => return Err(self.refused("lock", other, error).into()),
        }
        // At once, and not by closing alone.
        lock(&looked, FlockOperation::Unlock)
            .map_err(|error| self.refused("unlock", other, error))?;
        let own_file = self.open(own)?;
        lock(&own_file, FlockOperation::LockShared)
            .map_err(|error| self.refused("lock", own, error))?;
        Ok(Held(own_file))
    }

    pub(crate) fn guard(&self) -> Result<Guard, DiskError> {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.folder)
            .map_err(failed("make", &self.folder))?;
        let file = self.open("guard")?;
        let until = Instant::now() + GUARD_WITHIN;
        loop {
            match lock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(Guard(file)),
                Err(Errno::WOULDBLOCK) if Instant::now() < until => {
                    std::thread::sleep(ASK_EVERY);
                }
                Err(error) => return Err(self.refused("lock", "guard", error)),
            }
        }
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn open(&self, name: &str) -> Result<File, DiskError> {
        let path = self.folder.join(name);
        OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(failed("open", &path))
    }

    pub(crate) fn refused(
        &self,
        doing: &'static str,
        name: &str,
        error: impl Into<io::Error>,
    ) -> DiskError {
        failed(doing, &self.folder.join(name))(error)
    }
}

pub(crate) fn lock(file: &File, how: FlockOperation) -> Result<(), Errno> {
    loop {
        match flock(file, how) {
            Err(Errno::INTR) => {}
            done => return done,
        }
    }
}
