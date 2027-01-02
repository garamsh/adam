//! The launcher's own copies of the programs of plugins, where nobody changes one between the look
//! at its digest and its start.

use std::collections::HashSet;
use std::fs::{File, Permissions};
use std::io::{self, ErrorKind, Seek as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};

use adam_box::stop;
use sha2::{Digest as _, Sha256};

use crate::disk::{DiskError, failed, hex, new_file};

/// Why a program was not given.
#[derive(Debug, thiserror::Error)]
pub enum ProgramError {
    /// The path is not one that names a program.
    #[error("{} is not a clean absolute path of a program", .0.display())]
    Path(PathBuf),
    /// Nothing says what the program is to be.
    #[error("the program has no digest, and the launcher starts nothing without one")]
    NoDigest,
    /// The program is not the one that is to be started.
    #[error("{} has another digest than the one it is to be started by", .0.display())]
    AnotherDigest(PathBuf),
    /// The disk or the kernel refused.
    #[error(transparent)]
    Disk(#[from] DiskError),
}

/// The folder of the stored programs of one body.
#[derive(Clone, Debug)]
pub struct Programs {
    folder: PathBuf,
}

impl Programs {
    /// The store in a folder that exists.
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    /// The program at `path` that has the SHA-256 `digest`, from the store.
    ///
    /// Linux starts no program that is open for writing, and a process that is being started holds
    /// every file until it runs its own program. Nothing of this process may start one meanwhile,
    /// which holds on the launcher's one thread.
    pub fn open(&self, path: &Path, digest: &[u8]) -> Result<File, ProgramError> {
        if !is_clean(path) {
            return Err(ProgramError::Path(path.to_owned()));
        }
        if digest.len() != Sha256::output_size() {
            return Err(ProgramError::NoDigest);
        }
        let stored = self.folder.join(hex(digest));
        match verified(&stored, digest) {
            Ok(Some(file)) => return Ok(file),
            // A stored program that was changed is made again.
            Ok(None) => std::fs::remove_file(&stored).map_err(failed("remove", &stored))?,
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => std::fs::remove_file(&stored).map_err(failed("remove", &stored))?,
        }
        stop::at("program.before");
        self.store(path, &stored, digest)?;
        stop::at("program.after");
        verified(&stored, digest)
            .map_err(failed("read", &stored))?
            .ok_or_else(|| ProgramError::AnotherDigest(stored.clone()))
    }

    fn store(&self, path: &Path, stored: &Path, digest: &[u8]) -> Result<(), ProgramError> {
        let mut from = File::open(path).map_err(failed("open", path))?;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.folder)
            .map_err(failed("make", &self.folder))?;
        let (to, new) = new_file(&self.folder).map_err(failed("make a file in", &self.folder))?;
        let mut both = Hashing {
            to,
            hash: Sha256::new(),
        };
        let copied = io::copy(&mut from, &mut both)
            .and_then(|_| both.to.set_permissions(Permissions::from_mode(0o500)))
            .map_err(failed("copy the program", path))
            .map_err(ProgramError::from);
        let Hashing { to, hash } = both;
        drop(to);
        let stored = copied.and_then(|()| {
            if hash.finalize().as_slice() != digest {
                return Err(ProgramError::AnotherDigest(path.to_owned()));
            }
            Ok(std::fs::rename(&new, stored).map_err(failed("keep", stored))?)
        });
        if stored.is_err() {
            // The first error says more.
            let _ = std::fs::remove_file(&new);
        }
        stored
    }

    /// Removes the stored programs that no plugin of the body was started with last. `used` has their
    /// digests.
    pub fn drop_all_but(&self, used: &[&[u8]]) -> Result<(), DiskError> {
        let used: HashSet<String> = used.iter().map(|digest| hex(digest)).collect();
        for entry in std::fs::read_dir(&self.folder).map_err(failed("list", &self.folder))? {
            let entry = entry.map_err(failed("list", &self.folder))?;
            if !entry.file_name().to_str().is_some_and(|n| used.contains(n)) {
                std::fs::remove_file(entry.path()).map_err(failed("remove", &entry.path()))?;
            }
        }
        Ok(())
    }
}

/// Writes to a file and takes the digest of what it writes.
struct Hashing {
    to: File,
    hash: Sha256,
}

impl io::Write for Hashing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.to.write(bytes)?;
        self.hash.update(bytes.get(..written).unwrap_or_default());
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

/// The file, when its content has the digest.
fn verified(path: &Path, digest: &[u8]) -> io::Result<Option<File>> {
    let file = File::open(path)?;
    let mut hashing = Hashing {
        to: File::options().write(true).open("/dev/null")?,
        hash: Sha256::new(),
    };
    io::copy(&mut &file, &mut hashing)?;
    (&file).rewind()?;
    Ok((hashing.hash.finalize().as_slice() == digest).then_some(file))
}

/// Whether a path is absolute and says each step once.
fn is_clean(path: &Path) -> bool {
    path.as_os_str()
        .as_bytes()
        .strip_prefix(b"/")
        .is_some_and(|rest| {
            rest.split(|byte| *byte == b'/')
                .all(|step| !matches!(step, b"" | b"." | b".."))
        })
}
