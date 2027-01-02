//! The small disk of the row "disk full", and the only way this crate fills one.

use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

use rustix::fs::{Mode, OFlags};

/// The size of the disk the body's folder is on. The launcher keeps the programs of the plugins there.
pub const SIZE: u64 = 512 << 20;

const TMPFS_MAGIC: u64 = 0x0102_1994;

/// The name of the file that fills the disk.
const FILLER: &str = "filler";

/// Whether a file system is the small disk that was mounted for a body: a tmpfs of at most `SIZE`
/// that is another file system than the one of the folder around it.
fn is_small(kind: u64, bytes: u64, device: u64, around: u64) -> bool {
    kind == TMPFS_MAGIC && bytes > 0 && bytes <= SIZE && device != around
}

/// A folder that was seen to be on the small disk. It holds the folder open, so what it fills is
/// what it looked at, also if the path means something else by then.
#[derive(Debug)]
pub struct SmallDisk(File);

impl SmallDisk {
    /// Takes `folder`, which `around` is on the outside of. Refused for any other file system.
    pub fn open(folder: &Path, around: &Path) -> io::Result<SmallDisk> {
        let flags = OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC;
        let folder_fd = File::from(rustix::fs::open(folder, flags, Mode::empty())?);
        let of = rustix::fs::fstatfs(&folder_fd)?;
        let block = u64::try_from(of.f_bsize).unwrap_or(u64::MAX);
        let bytes = of.f_blocks.saturating_mul(block);
        let device = rustix::fs::fstat(&folder_fd)?.st_dev;
        let outside = rustix::fs::stat(around)?.st_dev;
        let kind = u64::try_from(of.f_type).unwrap_or(0);
        if !is_small(kind, bytes, device, outside) {
            return Err(io::Error::other(format!(
                "{} is not the small disk, so nothing is filled",
                folder.display()
            )));
        }
        Ok(SmallDisk(folder_fd))
    }

    /// Writes until no room is left.
    pub fn fill(&self) -> io::Result<()> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let file = rustix::fs::openat(&self.0, FILLER, flags, Mode::RUSR | Mode::WUSR)?;
        fill_to_the_end(&mut File::from(file), SIZE)
    }

    /// Takes what filled it away.
    pub fn free(&self) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(
            &self.0,
            FILLER,
            rustix::fs::AtFlags::empty(),
        )?)
    }
}

/// Writes until the disk is full. It gives up after `most` bytes, which a disk of that size does not
/// take.
fn fill_to_the_end(into: &mut impl Write, most: u64) -> io::Result<()> {
    let zeros = vec![0; 1 << 16];
    let mut written = 0;
    while written <= most {
        match into.write(&zeros) {
            Ok(0) => return Ok(()),
            Ok(count) => written += count as u64,
            Err(error) if error.kind() == io::ErrorKind::StorageFull => return Ok(()),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::other("the disk took more than its size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_small_tmpfs_of_its_own_is_taken() {
        assert!(is_small(TMPFS_MAGIC, SIZE, 2, 1));
        assert!(!is_small(TMPFS_MAGIC, SIZE + 1, 2, 1), "a large one");
        assert!(!is_small(TMPFS_MAGIC, SIZE, 1, 1), "the one around it");
        assert!(!is_small(0xef53, SIZE, 2, 1), "no tmpfs");
    }

    #[test]
    fn a_folder_of_the_host_is_refused() {
        let folder = std::env::temp_dir();

        assert!(SmallDisk::open(&folder, &folder).is_err());
    }

    #[test]
    fn filling_gives_up_on_a_disk_that_never_fills() {
        let mut endless = io::sink();

        assert!(fill_to_the_end(&mut endless, 1 << 20).is_err());
    }
}
