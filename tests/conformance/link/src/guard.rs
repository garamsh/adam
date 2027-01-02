//! A process that outlives this one and ends the process groups that it was told of, however this
//! one ends: also by a signal that nothing can catch.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead as _, Write as _};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group, test_kill_process_group};

/// The longest that it waits for what it killed to be gone.
const GONE_WITHIN: Duration = Duration::from_secs(5);

/// Where the guard is told of groups. It ends them all when the last of these is gone, or this
/// process is.
#[derive(Clone)]
pub struct Guard(Arc<Mutex<ChildStdin>>);

impl Guard {
    /// Starts `program body-guard`, which holds `held` open until it has ended all.
    ///
    /// # Errors
    ///
    /// When it cannot be started.
    pub fn start(program: &Path, held: File) -> io::Result<Self> {
        let mut guard = Command::new(program)
            .arg("body-guard")
            .stdin(Stdio::piped())
            .stdout(held)
            // A signal to the group of this process is not for it.
            .process_group(0)
            .spawn()?;
        let told = guard.stdin.take().ok_or(io::ErrorKind::BrokenPipe)?;
        Ok(Self(Arc::new(Mutex::new(told))))
    }

    /// A group that is to be ended with this process.
    pub fn started(&self, group: Pid) {
        self.tell('+', group);
    }

    /// A group that is over.
    pub fn ended(&self, group: Pid) {
        self.tell('-', group);
    }

    fn tell(&self, what: char, group: Pid) {
        let mut to = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Err(why) = writeln!(to, "{what}{}", group.as_raw_nonzero()) {
            eprintln!("the guard is gone: {why}");
        }
    }
}

/// The guard itself: reads what it is told until nobody can tell it more, then ends the groups.
pub fn keep_watch() {
    let mut groups = BTreeSet::new();
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let (what, number) = line.split_at(line.len().min(1));
        let Some(group) = number.parse().ok().and_then(Pid::from_raw) else {
            continue;
        };
        match what {
            "+" => groups.insert(group.as_raw_nonzero()),
            _ => groups.remove(&group.as_raw_nonzero()),
        };
    }
    let groups = groups.iter().filter_map(|group| Pid::from_raw(group.get()));
    let groups: Vec<Pid> = groups.collect();
    for group in &groups {
        // It may have ended already.
        let _gone = kill_process_group(*group, Signal::KILL);
    }
    let since = Instant::now();
    let runs = |group: &Pid| test_kill_process_group(*group).is_ok();
    while groups.iter().any(runs) && since.elapsed() < GONE_WITHIN {
        thread::sleep(Duration::from_millis(10));
    }
}
