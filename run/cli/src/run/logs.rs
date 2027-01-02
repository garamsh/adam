//! The logs of the core and of the launcher (`docs/architecture/plugins.md`, "Logs").

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

/// Opens a log for appending, so that emptying it does not leave a hole.
pub fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
}

/// Copies a log that has passed `limit` to the same name with `.1` and empties it.
pub fn trim(path: &Path, limit: u64) -> io::Result<()> {
    if fs::metadata(path)?.len() <= limit {
        return Ok(());
    }
    let mut aside = path.as_os_str().to_owned();
    aside.push(".1");
    let copied = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(aside)
        .and_then(|mut to| io::copy(&mut File::open(path)?, &mut to));
    // Emptied also when the copy failed: on a full disk the log must not go on growing.
    let emptied = OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_len(0));
    copied.and(emptied)
}

/// The last line written to a log since it had the length `from`, or nothing when none was or the
/// log cannot be read.
pub fn last_line(path: &Path, from: u64) -> String {
    const MOST: u64 = 4096;
    let read = || -> io::Result<Vec<u8>> {
        let mut log = File::open(path)?;
        let size = log.metadata()?.len();
        // A log that was moved aside begins anew.
        let from = if size < from { 0 } else { from };
        log.seek(SeekFrom::Start(from.max(size.saturating_sub(MOST))))?;
        let mut text = Vec::new();
        log.take(MOST).read_to_end(&mut text)?;
        Ok(text)
    };
    let text = read().unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    text.trim().rsplit('\n').next().unwrap_or("").to_owned()
}
