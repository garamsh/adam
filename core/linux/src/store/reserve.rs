//! Room set aside on the disk: a file whose blocks are taken.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use rustix::fs::{FallocateFlags, fallocate};
use rustix::io::Errno;

use super::stop;

pub(super) struct Reserve {
    path: PathBuf,
    bytes: u64,
}

impl Reserve {
    pub(super) fn new(path: PathBuf, bytes: u64) -> Self {
        Self { path, bytes }
    }

    pub(super) fn held(&self) -> bool {
        fs::metadata(&self.path).is_ok_and(|file| file.len() == self.bytes)
    }

    /// Takes the room, where it is not held. Where there is not enough, nothing is left of it.
    pub(super) fn take(&self) -> io::Result<()> {
        if self.held() {
            return Ok(());
        }
        let taken = self.fill();
        if taken.is_err() {
            // A part of it would only hold back what has to be written.
            self.release()?;
        }
        taken
    }

    /// Gives the room up. Says whether there was any.
    pub(super) fn release(&self) -> io::Result<bool> {
        stop::at("reserve-release.before");
        let removed = fs::remove_file(&self.path);
        stop::at("reserve-release.after");
        match removed {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Has the filesystem set the blocks aside, which fails at once where there are too few. A file that is only
    /// long takes no room, and one of zeros takes little where files are compressed, so where blocks cannot be set
    /// aside, random bytes are written.
    fn fill(&self) -> io::Result<()> {
        stop::at("reserve.before");
        let mut file = File::create(&self.path)?;
        match fallocate(&file, FallocateFlags::empty(), 0, self.bytes) {
            Ok(()) => {}
            Err(Errno::OPNOTSUPP | Errno::NOSYS) => {
                let mut part = [0_u8; 16 * 1024];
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
        file.sync_all()?;
        stop::at("reserve.after");
        Ok(())
    }
}

/// Whether a small write in the folder fails for want of room.
pub(super) fn no_room(folder: &Path) -> bool {
    let probe = folder.join("probe");
    stop::at("probe.before");
    let written = File::create(&probe).and_then(|mut file| {
        file.write_all(&[1; 16 * 1024])?;
        file.sync_all()
    });
    stop::at("probe.after");
    // A probe that stays is overwritten by the next one.
    let _ = fs::remove_file(probe);
    written.is_err_and(|error| {
        matches!(
            error.kind(),
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
        )
    })
}
