//! The programs that run outside every box. What could change what their names lead to could leave
//! every box.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::{Path, PathBuf};

use adam_box::Program;

/// A program whose name is not known.
#[derive(Debug, thiserror::Error)]
#[error("{doing} {of}: {source}")]
pub struct UnknownProgram {
    /// What is not known.
    doing: &'static str,
    /// Whose program it is.
    of: String,
    source: io::Error,
    /// The program's file alone, when that much is known.
    pub found: Option<Program>,
}

/// Finds the program that a process runs: its file, and the name by which it was started. When it
/// fails for want of the name, the error has the file.
pub fn program_of(who: &str, pid: u32) -> Result<Program, UnknownProgram> {
    let unknown = |doing, source, found| UnknownProgram {
        doing,
        of: who.to_owned(),
        source,
        found,
    };
    let file = fs::read_link(format!("/proc/{pid}/exe"))
        .map_err(|error| unknown("cannot read which program is run by", error, None))?;
    // The kernel adds this when the file was replaced since. The next start takes what is at the
    // place.
    let file = file.into_os_string().into_vec();
    let file = PathBuf::from(OsString::from_vec(
        file.strip_suffix(b" (deleted)").unwrap_or(&file).to_vec(),
    ));
    let program = |names| Program {
        of: who.to_owned(),
        names,
    };
    match started_as(pid, &file) {
        Ok(name) => Ok(program(vec![file, name])),
        Err(error) => Err(unknown(
            "does not know by which name was started",
            error,
            Some(program(vec![file])),
        )),
    }
}

/// The path by which a process was started. A process can say anything of its name, so what it says
/// counts only when it leads to the file that runs.
fn started_as(pid: u32, file: &Path) -> io::Result<PathBuf> {
    let root = PathBuf::from(format!("/proc/{pid}"));
    let arguments = fs::read(root.join("cmdline"))?;
    let said = arguments.split(|b| *b == 0).next().unwrap_or_default();
    let folder = fs::read_link(root.join("cwd"))?;
    let candidates: Vec<PathBuf> = if said.contains(&b'/') {
        vec![PathBuf::from(OsStr::from_bytes(said))]
    } else {
        let environment = fs::read(root.join("environ"))?;
        environment
            .split(|b| *b == 0)
            .filter_map(|entry| entry.strip_prefix(b"PATH="))
            .flat_map(|path| std::env::split_paths(OsStr::from_bytes(path)))
            .map(|place| place.join(OsStr::from_bytes(said)))
            .collect()
    };
    candidates
        .into_iter()
        // Joining an absolute name leaves it as it is.
        .map(|name| folder.join(name))
        .find(|name| fs::canonicalize(name).is_ok_and(|real| real == file))
        .ok_or_else(|| io::Error::other("its name does not lead to the file that runs"))
}
