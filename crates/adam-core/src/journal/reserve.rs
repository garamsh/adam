//! The room set aside on the disk: a file whose blocks are taken.

use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::PathBuf;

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

    /// Takes the room again where it was given up.
    pub(super) fn ensure(&mut self) -> Result<(), JournalError> {
        if self.held() {
            return Ok(());
        }
        let taken = self.fill();
        if taken.is_err() {
            // A part of it would only hold back what the core has to write.
            self.release()?;
        }
        Ok(taken?)
    }

    pub(super) fn release(&mut self) -> Result<(), JournalError> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    /// Writes the bytes out, since a file that is only long takes no room.
    fn fill(&self) -> io::Result<()> {
        let mut file = File::create(&self.path)?;
        let zeros = [0_u8; 64 * 1024];
        let mut left = self.bytes;
        while left > 0 {
            let part = usize::try_from(left).map_or(zeros.len(), |left| left.min(zeros.len()));
            file.write_all(&zeros[..part])?;
            left -= part as u64;
        }
        file.sync_all()
    }
}
