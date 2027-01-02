//! The logs of the plugins, which are kept within a limit.

use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use adam_box::stop;

/// The size after which a log is begun anew.
const MOST: u64 = 16 << 20;

/// Begins each plugin's log anew that is too long, and keeps the end of it beside it.
pub(crate) fn trim(folder: &Path) -> io::Result<()> {
    let mut failed = None;
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        let plugin = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_suffix(".log"));
        // The core's and the launcher's are kept by whoever opened them. No plugin has these names.
        if plugin.is_none_or(|plugin| plugin == "core" || plugin == "launcher") {
            continue;
        }
        if let Err(error) = trim_one(&path) {
            failed = Some(io::Error::new(
                error.kind(),
                format!("{}: {error}", path.display()),
            ));
        }
    }
    failed.map_or(Ok(()), Err)
}

fn trim_one(path: &Path) -> io::Result<()> {
    let mut log = OpenOptions::new().read(true).write(true).open(path)?;
    let length = log.metadata()?.len();
    if length <= MOST {
        return Ok(());
    }
    stop::at("log.before");
    let mut beside = path.as_os_str().to_owned();
    beside.push(".1");
    let kept = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(beside)
        .and_then(|mut old| {
            // Never more than the limit: the plugin has the file open and may have made it as long
            // as it likes.
            log.seek(SeekFrom::Start(length - MOST))?;
            io::copy(&mut (&mut log).take(MOST), &mut old)
        });
    // A log that could not be kept is emptied all the same, since what it has to hold is the limit.
    let emptied = log.set_len(0);
    stop::at("log.after");
    kept.and(emptied)
}
