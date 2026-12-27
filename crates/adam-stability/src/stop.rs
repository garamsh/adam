//! The stop points of the test builds. A program built with them stops itself with `SIGSTOP` when
//! it comes for the given time to the point that the line `<point> <time>` of its file
//! `<body folder>/stop/<name>/stop-at` names. The file is read at each point, so it may be written
//! while the program runs. A plugin sees its folder read-only at `/run/adam/stop/`. A supervisor
//! gets a copy in the folder of its marks, which no command sees. It is the first process of its
//! box, where a `SIGSTOP` of its own does nothing: it writes the point into `stopped-at` there and
//! waits until that `stop-at` is removed. Each program keeps the names of its points,
//! `<doing>.before` and `<doing>.after`, in a file of its own. A build without `stop-points`
//! (Rust) or `stoppoints` (Go) holds no such code.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::needs::Missing;

/// A program that has stop points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// The core.
    Core,
    /// The launcher, and the supervisor of a command with it.
    Launcher,
    /// The LLM brain.
    Brain,
}

/// The programs that have stop points.
pub const PROGRAMS: [Program; 3] = [Program::Core, Program::Launcher, Program::Brain];

impl Program {
    /// Where the program keeps the list of its points, in the repository.
    pub fn list_file(self) -> &'static str {
        match self {
            Program::Core => "crates/adam-core/stop-points",
            Program::Launcher => "internal/launcher/stop-points",
            Program::Brain => "internal/brain/stop-points",
        }
    }

    /// The names its `stop-at` files are under: the launcher's points are its own and those of its
    /// supervisor, and a plugin has the name the spec gives it.
    pub fn names(self) -> &'static [&'static str] {
        match self {
            Program::Core => &["core"],
            Program::Launcher => &["launcher", "supervisor"],
            Program::Brain => &[BRAIN],
        }
    }

    /// The names of its points.
    pub fn points(self, root: &Path) -> Result<Vec<String>, Missing> {
        let list = root.join(self.list_file());
        let text = fs::read_to_string(&list).map_err(|_| {
            Missing(vec![format!(
                "the list of stop points {}",
                self.list_file()
            )])
        })?;
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }
}

/// The name the spec of the tests gives the brain.
pub const BRAIN: &str = "llm";

/// The `stop-at` file of the program of that name, for the body in `body`.
pub fn file(body: &Path, name: &str) -> PathBuf {
    body.join("stop").join(name).join("stop-at")
}

/// Asks the program of that name to stop itself when it comes to `point` for the `nth` time, from 1.
pub fn arm(body: &Path, name: &str, point: &str, nth: u32) -> io::Result<()> {
    let file = file(body, name);
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(file, format!("{point} {nth}\n"))
}

/// Takes the request back.
pub fn disarm(body: &Path, name: &str) -> io::Result<()> {
    fs::remove_file(file(body, name))
}

/// How the names of the supervisor's points begin, in the launcher's list.
pub const SUPERVISOR_POINT: &str = "supervisor-";

/// The folders of marks whose supervisor waits at a point, for the body in `body`:
/// `launcher/boxes/<repeat key>/<number>`.
pub fn held_supervisors(body: &Path) -> Vec<PathBuf> {
    let folders = |folder: &Path| -> Vec<PathBuf> {
        let entries = fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect()
    };
    folders(&body.join("launcher/boxes"))
        .iter()
        .flat_map(|key| folders(key))
        .filter(|marks| marks.join("stopped-at").exists() && marks.join("stop-at").exists())
        .collect()
}

/// Lets the supervisor that waits in the folder of marks go on.
pub fn release(marks: &Path) -> io::Result<()> {
    fs::remove_file(marks.join("stop-at"))
}

/// Whether the process is stopped, as `SIGSTOP` leaves it.
pub fn is_stopped(pid: i32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| Some(stat.rsplit_once(')')?.1.split_whitespace().next()? == "T"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use rustix::process::Pid;

    use super::*;
    use crate::fault::{Fault, put};

    #[test]
    fn a_supervisor_is_held_until_its_stop_at_is_removed() -> io::Result<()> {
        let body = std::env::temp_dir().join(format!("adam-held-{}", std::process::id()));
        let marks = body.join("launcher/boxes/key/1");
        fs::create_dir_all(&marks)?;
        fs::write(marks.join("stop-at"), "supervisor-start.before 1\n")?;
        assert!(
            held_supervisors(&body).is_empty(),
            "it has not come to the point"
        );

        fs::write(marks.join("stopped-at"), "supervisor-start.before")?;
        assert_eq!(held_supervisors(&body), std::slice::from_ref(&marks));

        release(&marks)?;
        assert!(held_supervisors(&body).is_empty());
        fs::remove_dir_all(&body)
    }

    #[test]
    fn a_stopped_process_is_told_from_one_that_runs() -> io::Result<()> {
        let mut child = Command::new("sleep").arg("30").spawn()?;
        let pid = child.id().cast_signed();
        assert!(!is_stopped(pid));

        put(Fault::Stop, Pid::from_raw(pid).unwrap())?;
        let mut stopped = false;
        for _ in 0..500 {
            stopped = is_stopped(pid);
            if stopped {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        child.kill()?;
        child.wait()?;

        assert!(stopped);
        Ok(())
    }
}
