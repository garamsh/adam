//! The folders of the tests, gone when a test ends.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

/// A folder of one test on a disk, gone when the test ends, however it ends. What a test left
/// running in it is killed first, since it would write into the folder while it is removed.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new() -> std::io::Result<Self> {
        let folder = tempfile::TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
        Ok(Self(folder.keep().canonicalize()?))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let running = in_folder(&self.0);
            for process in &running {
                let kill = std::process::Command::new("kill")
                    .args(["-s", "KILL", process])
                    .stderr(Stdio::null())
                    .status();
                drop(kill);
            }
            if running.is_empty() {
                open_folders(&self.0);
                if std::fs::remove_dir_all(&self.0).is_ok() || !self.0.exists() {
                    return;
                }
            }
            if Instant::now() > until {
                // Not a panic: the test may be failing already.
                eprintln!("left behind: {}", self.0.display());
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// The processes that work in the folder or are told its name.
fn in_folder(folder: &Path) -> Vec<String> {
    let name = folder.as_os_str().as_encoded_bytes();
    let own = std::process::id().to_string();
    let processes = std::fs::read_dir("/proc").into_iter().flatten();
    processes
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|process| process.bytes().all(|b| b.is_ascii_digit()) && *process != own)
        .filter(|process| {
            let of = Path::new("/proc").join(process);
            std::fs::read_link(of.join("cwd")).is_ok_and(|cwd| cwd.starts_with(folder))
                || std::fs::read(of.join("cmdline"))
                    .is_ok_and(|line| line.windows(name.len()).any(|part| part == name))
        })
        .collect()
}

/// Gives back the right to remove what a test closed.
fn open_folders(folder: &Path) {
    let open = std::fs::Permissions::from_mode(0o700);
    let _ = std::fs::set_permissions(folder, open);
    let entries = std::fs::read_dir(folder).into_iter().flatten();
    for entry in entries.filter_map(Result::ok) {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open_folders(&entry.path());
        }
    }
}
