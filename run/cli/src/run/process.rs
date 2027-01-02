//! One of the two programs of a body: started, watched and started again.

use std::future::pending;
use std::io;
use std::os::unix::process::ExitStatusExt as _;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

#[cfg(target_os = "linux")]
use rustix::process::set_parent_process_death_signal;
use rustix::process::{Pid, Signal, kill_process};
use tokio::process::{Child, Command};
use tokio::time::{Instant, timeout};

use super::logs;
use crate::Timing;

pub struct Process {
    pub name: &'static str,
    /// The file that the program writes to.
    pub log: PathBuf,
    /// How long the log was when the program started.
    pub logged: u64,
    child: Option<Child>,
    /// When an ended program is to be started again.
    pub restart: Option<Instant>,
    pub started: Instant,
    delay: Duration,
}

impl Process {
    pub fn new(name: &'static str, log: PathBuf) -> Self {
        Self {
            name,
            log,
            logged: 0,
            child: None,
            restart: None,
            started: Instant::now(),
            delay: Duration::ZERO,
        }
    }

    pub fn running(&self) -> bool {
        self.child.is_some()
    }

    /// Starts the program in a process group of its own, so that a signal of the terminal reaches
    /// only the command line, which ends them in order.
    pub fn start(&mut self, mut command: Command) -> io::Result<()> {
        let log = logs::open(&self.log)?;
        self.logged = log.metadata()?.len();
        command
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .process_group(0);
        #[cfg(target_os = "linux")]
        end_with_this_process(&mut command);
        self.child = Some(command.spawn()?);
        self.started = Instant::now();
        self.restart = None;
        Ok(())
    }

    /// The end of the running program. Never, while none runs.
    pub async fn wait(&mut self) -> io::Result<ExitStatus> {
        match &mut self.child {
            Some(child) => child.wait().await,
            None => pending().await,
        }
    }

    /// Notes that the program is gone and sets the time of the next start.
    pub fn ended(&mut self, timing: &Timing) {
        self.delay = if self.delay.is_zero() || self.started.elapsed() >= timing.steady {
            timing.min_delay
        } else {
            timing.max_delay.min(2 * self.delay)
        };
        self.child = None;
        self.restart = Some(Instant::now() + self.delay);
    }

    pub fn kill(&mut self) {
        if let Some(child) = &mut self.child {
            // It may have ended already; its end arrives from `wait` either way.
            let _ = child.start_kill();
        }
    }

    /// Asks the program to end and ends it when it has not within `wait`.
    pub async fn stop(&mut self, wait: Duration) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let pid = child.id().and_then(|id| Pid::from_raw(id.cast_signed()));
        if let Some(pid) = pid {
            // It may have ended already.
            let _ = kill_process(pid, Signal::TERM);
        }
        if timeout(wait, child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }
}

/// Has the kernel send the program `SIGTERM` when the command line dies without ending it, so that
/// the next `adam run` finds the body free. The kernel does so when the thread that started the
/// program ends: the command line starts them on its only one.
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "a child is set up before it runs only this way")]
fn end_with_this_process(command: &mut Command) {
    // SAFETY: the closure makes one system call, which allocates nothing and takes no lock, so it
    // may run between fork and exec.
    unsafe {
        command.pre_exec(|| Ok(set_parent_process_death_signal(Some(Signal::TERM))?));
    }
}

/// How a program ended, in a few words.
pub fn ending(status: io::Result<ExitStatus>) -> String {
    let status = match status {
        Ok(status) => status,
        Err(why) => return why.to_string(),
    };
    match (status.code(), status.signal()) {
        (Some(code), _) => format!("exit status {code}"),
        (None, Some(signal)) => match signal {
            1 => "signal: hangup".to_owned(),
            2 => "signal: interrupt".to_owned(),
            6 => "signal: aborted".to_owned(),
            9 => "signal: killed".to_owned(),
            11 => "signal: segmentation fault".to_owned(),
            15 => "signal: terminated".to_owned(),
            other => format!("signal: {other}"),
        },
        (None, None) => status.to_string(),
    }
}
