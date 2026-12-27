//! The faults a test puts into a running body: `kill -9` and `SIGSTOP` on the processes of one
//! program of that body.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use rustix::process::{Pid, Signal, kill_process};

/// What is done to a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// `kill -9`.
    Kill,
    /// `SIGSTOP`: it hangs until somebody ends it.
    Stop,
}

/// The processes whose program has the file name `program` and that have `argument` among their
/// arguments. The argument is the body's folder for the core and the launcher, so that no process
/// of another body is meant.
pub fn processes(program: &str, argument: &OsStr) -> io::Result<Vec<Pid>> {
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse().ok()) else {
            continue;
        };
        // A process may end while it is looked at, and then it is not one to fault.
        let Ok(line) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let mut arguments = line.split(|byte| *byte == 0);
        let first = arguments.next().unwrap_or_default();
        let is_program =
            Path::new(&*String::from_utf8_lossy(first)).file_name() == Some(OsStr::new(program));
        if is_program
            && arguments.any(|one| one == argument.as_encoded_bytes())
            && let Some(pid) = Pid::from_raw(pid)
        {
            found.push(pid);
        }
    }
    Ok(found)
}

/// The processes below `root`, at any depth, whose program has the file name `program`, or all of
/// them without one. A plugin is told nothing of its body, so it is found below the body's
/// launcher.
pub fn below(root: Pid, program: Option<&str>) -> io::Result<Vec<Pid>> {
    let mut parents = std::collections::BTreeMap::new();
    let mut named = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(|name| name.parse::<i32>().ok()) else {
            continue;
        };
        let (Ok(stat), Ok(line)) = (
            fs::read_to_string(entry.path().join("stat")),
            fs::read(entry.path().join("cmdline")),
        ) else {
            continue;
        };
        // The parent is the second field after the name, which is in brackets and may hold spaces.
        let parent = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1))
            .and_then(|field| field.parse::<i32>().ok());
        if let Some(parent) = parent {
            parents.insert(pid, parent);
        }
        let first = line.split(|byte| *byte == 0).next().unwrap_or_default();
        let file = String::from_utf8_lossy(first);
        if program.is_none_or(|one| Path::new(&*file).file_name() == Some(OsStr::new(one))) {
            named.push(pid);
        }
    }
    let root = root.as_raw_nonzero().get();
    Ok(named
        .into_iter()
        .filter(|pid| {
            std::iter::successors(parents.get(pid), |one| parents.get(*one))
                .take(parents.len())
                .any(|one| *one == root)
        })
        .filter_map(Pid::from_raw)
        .collect())
}

/// Puts `fault` into the process. One that is gone already is no error: it had ended by itself.
pub fn put(fault: Fault, pid: Pid) -> io::Result<()> {
    let signal = match fault {
        Fault::Kill => Signal::KILL,
        Fault::Stop => Signal::STOP,
    };
    match kill_process(pid, signal) {
        Err(error) if error != rustix::io::Errno::SRCH => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;

    use super::*;

    #[test]
    fn only_what_is_below_a_process_is_found_below_it() -> io::Result<()> {
        let mut shell = Command::new("sh").args(["-c", "sleep 30 & wait"]).spawn()?;
        let mut other = Command::new("sleep").arg("30").spawn()?;
        let root = Pid::from_raw(shell.id().cast_signed()).unwrap();

        let mut found = Vec::new();
        for _ in 0..500 {
            found = below(root, Some("sleep"))?;
            if !found.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for pid in &found {
            put(Fault::Kill, *pid)?;
        }
        other.kill()?;
        other.wait()?;
        shell.wait()?;

        assert_eq!(found.len(), 1);
        assert_ne!(found[0].as_raw_nonzero().get(), other.id().cast_signed());
        Ok(())
    }

    #[test]
    fn the_process_of_one_body_is_found_and_killed() -> io::Result<()> {
        // `sleep` takes the sum of its arguments, so these two differ only in what names them.
        let marker = format!("0.{}", std::process::id());
        let mut meant = Command::new("sleep").args(["30", &marker]).spawn()?;
        let mut other = Command::new("sleep").arg("30").spawn()?;

        // A process that was just started may not show its arguments yet.
        let mut found = Vec::new();
        for _ in 0..500 {
            found = processes("sleep", OsStr::new(&marker))?;
            if !found.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        for pid in &found {
            put(Fault::Kill, *pid)?;
        }
        let pids: Vec<_> = found.iter().map(|pid| pid.as_raw_nonzero().get()).collect();
        other.kill()?;
        other.wait()?;

        assert_eq!(pids, [meant.id().cast_signed()]);
        assert_eq!(meant.wait()?.signal(), Some(9));
        Ok(())
    }
}
