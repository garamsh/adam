//! What is mounted in the container, as this process sees it.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{StatVfsMountFlags, statvfs};

/// The places in a folder, and not the folder itself, at which something is mounted.
pub(crate) fn below(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")?;
    let mut places = Vec::new();
    for line in mounts.lines() {
        let Some(place) = line.split_whitespace().nth(4) else {
            return Err(io::Error::other(format!(
                "a mount that cannot be read: {line:?}"
            )));
        };
        let place = PathBuf::from(unescaped(place));
        if place != folder && place.starts_with(folder) {
            places.push(place);
        }
    }
    Ok(places)
}

/// Undoes how the kernel writes a path in a list of mounts.
fn unescaped(place: &str) -> String {
    let mut text = place.to_owned();
    // The backslash goes last, so that what it stood before is not read again.
    for (written, byte) in [(r"\040", " "), (r"\011", "\t"), (r"\012", "\n")] {
        text = text.replace(written, byte);
    }
    text.replace(r"\134", r"\")
}

/// Fails when a folder, or what is mounted in it and is not in `but`, is not mounted read-only.
/// Landlock keeps a plugin from the content of files and not from their modes and times, which the
/// owner may change.
pub(crate) fn read_only(folder: &Path, but: &[PathBuf]) -> Result<(), String> {
    let mut places = below(folder).map_err(|error| error.to_string())?;
    places.retain(|place| !but.iter().any(|b| place.starts_with(b)));
    places.push(folder.to_owned());
    for place in places {
        let is = statvfs(&place).map_err(|error| format!("{}: {error}", place.display()))?;
        if !is.f_flag.contains(StatVfsMountFlags::RDONLY) {
            return Err(format!(
                "{} is to be read only, and it is mounted for writing",
                place.display()
            ));
        }
    }
    Ok(())
}
