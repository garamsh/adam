//! The room set aside on the disk: files whose blocks are taken.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use rustix::fs::{FallocateFlags, fallocate};
use rustix::io::Errno;

use super::JournalError;

pub(super) struct Reserve {
    path: PathBuf,
    bytes: u64,
}

impl Reserve {
    pub(super) fn new(path: PathBuf, bytes: u64) -> Self {
        Self { path, bytes }
    }

    pub(super) fn held(&self) -> bool {
        self.bytes == 0 || fs::metadata(&self.path).is_ok_and(|file| file.len() == self.bytes)
    }

    pub(super) fn has_file(&self) -> bool {
        self.path.exists()
    }

    /// Takes the room. Where there is not enough, nothing is left of it.
    pub(super) fn take(&self) -> Result<(), JournalError> {
        let taken = self.fill();
        if taken.is_err() {
            // A part of it would only hold back what the core has to write.
            self.release()?;
        }
        Ok(taken?)
    }

    pub(super) fn release(&self) -> Result<(), JournalError> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Has the filesystem set the blocks aside, which fails at once where there are too few. A file
    /// that is only long takes no room, and one of zeros takes little where files are compressed, so
    /// where blocks cannot be set aside, random bytes are written.
    fn fill(&self) -> io::Result<()> {
        let mut file = File::create(&self.path)?;
        match fallocate(&file, FallocateFlags::empty(), 0, self.bytes) {
            Ok(()) => {}
            Err(Errno::OPNOTSUPP | Errno::NOSYS) => {
                let mut part = [0_u8; 64 * 1024];
                let mut left = self.bytes;
                while left > 0 {
                    getrandom::fill(&mut part).map_err(io::Error::other)?;
                    let now = usize::try_from(left).map_or(part.len(), |left| left.min(part.len()));
                    file.write_all(&part[..now])?;
                    left -= now as u64;
                }
            }
            Err(error) => return Err(error.into()),
        }
        file.sync_all()
    }
}

/// Whether a small write in the folder fails for want of room.
pub(super) fn no_room(folder: &Path) -> bool {
    let probe = folder.join("probe");
    let written = File::create(&probe).and_then(|mut file| {
        file.write_all(&[1; 64 * 1024])?;
        file.sync_all()
    });
    // Nothing is made of a probe that stays: the next one overwrites it.
    let _ = fs::remove_file(probe);
    written.is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        )
    })
}
