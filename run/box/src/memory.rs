//! Watches whether the kernel ended a process of a box for want of memory. The count of them goes with
//! the last process, so it is read all along.

use std::fs::File;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::thread::JoinHandle;

use rustix::event::{PollFd, PollFlags, poll};
use rustix::io::Errno;
use rustix::process::Pid;

use crate::SLICE;

/// The watch over the control group of one box.
pub(crate) struct Watch {
    /// Dropped to end the watch.
    stop: OwnedFd,
    /// What it found.
    found: JoinHandle<bool>,
}

impl Watch {
    /// The watch over the group of the box whose supervisor is this process. `None` when the box has
    /// no control group of its own.
    pub(crate) fn of(supervisor: Pid) -> Option<Self> {
        let group =
            std::fs::read_to_string(format!("/proc/{}/cgroup", supervisor.as_raw_nonzero()));
        let group = group.ok()?;
        let name = group.trim().strip_prefix("0::")?;
        if !name.contains(&format!("/{SLICE}/")) {
            return None;
        }
        let events = Path::new("/sys/fs/cgroup")
            .join(name.trim_start_matches('/'))
            .join("memory.events");
        let events = File::open(events).ok()?;
        let (stopped, stop) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).ok()?;
        let found = std::thread::Builder::new()
            .name("box-memory".to_owned())
            .spawn(move || await_kill(&events, &stopped))
            .ok()?;
        Some(Self { stop, found })
    }

    /// Ends the watch and reports whether a process was ended.
    pub(crate) fn end(self) -> bool {
        drop(self.stop);
        // The watch does not panic; if it did, nothing was seen.
        self.found.join().unwrap_or(false)
    }
}

/// Whether the text of `memory.events` counts a process that was ended.
fn counts_a_kill(events: &str) -> bool {
    events.lines().any(|line| {
        line.trim()
            .strip_prefix("oom_kill ")
            .is_some_and(|count| count != "0")
    })
}

/// True once `events` counts a process that was ended, and false when the other end of `stopped` is
/// closed or the box is gone before.
fn await_kill(events: &File, stopped: &OwnedFd) -> bool {
    let mut content = [0; 4096];
    let mut last = false;
    loop {
        let Ok(read) = rustix::io::pread(events, &mut content, 0) else {
            return false;
        };
        if counts_a_kill(&String::from_utf8_lossy(&content[..read])) {
            return true;
        }
        if last {
            return false;
        }
        // The kernel says when the content changed since it was read.
        let mut wait = [
            PollFd::new(events, PollFlags::PRI),
            PollFd::new(stopped, PollFlags::IN),
        ];
        match poll(&mut wait, None) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(_) => return false,
        }
        last = !wait[1].revents().is_empty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_count_of_ended_processes_counts() {
        assert!(counts_a_kill("low 0\noom 2\noom_kill 1\n"));
        for events in ["oom_kill 0\n", "oom 3\noom_group_kill 1\n", ""] {
            assert!(!counts_a_kill(events), "{events}");
        }
    }
}
