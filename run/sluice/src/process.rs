//! A sluice that runs: started by this launcher, or by one before it.

use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;

use rustix::io::Errno;
use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use tokio::io::unix::AsyncFd;
use tokio::net::UnixStream;
use tokio::time::timeout;

use crate::{END_WITHIN, SluiceError, io_at, sys};

/// The descriptor of a process, which is readable once the process has ended.
pub(crate) type Ending = Arc<AsyncFd<OwnedFd>>;

fn ending(pid: Pid) -> io::Result<Ending> {
    let pidfd = pidfd_open(pid, PidfdFlags::NONBLOCK)?;
    Ok(Arc::new(sys::readable(pidfd)?))
}

/// Returns when the process has ended.
pub(crate) async fn ended(process: &AsyncFd<OwnedFd>) {
    // Nothing is read from it, so it stays readable for whoever asks next.
    if process.readable().await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// A sluice that this launcher started.
#[derive(Debug)]
pub(crate) struct Process {
    child: Child,
    pub ending: Ending,
}

impl Process {
    /// Starts sluice with no environment; what it says goes to `log`.
    pub(crate) fn start(
        program: &Path,
        folder: &Path,
        instance: &str,
        log: std::fs::File,
    ) -> io::Result<Self> {
        let mut command = Command::new(program);
        command
            .arg("--control")
            .arg(folder.join("control.sock"))
            .arg("--state")
            .arg(folder.join("state"))
            .arg("--keys")
            .arg(folder.join("keys"))
            .args(["--create-key", "--replace", "--instance", instance])
            .env_clear()
            .current_dir(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log);
        sys::new_session(&mut command);
        let mut child = command.spawn()?;
        let pid = Pid::from_child(&child);
        match ending(pid) {
            Ok(ending) => Ok(Self { child, ending }),
            Err(error) => {
                // One that cannot be watched is not kept.
                child.kill()?;
                child.wait()?;
                Err(error)
            }
        }
    }

    /// How it ended, once it has.
    pub(crate) fn ended(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    /// Ends it and returns when it is gone.
    pub(crate) async fn stop(mut self) -> Result<(), SluiceError> {
        if self.ended().is_some() {
            return Ok(());
        }
        end(&self.ending).await?;
        self.child.wait().map_err(io_at("end sluice"))?;
        Ok(())
    }
}

/// Asks a process to end, then kills it, and returns when it is gone.
async fn end(process: &AsyncFd<OwnedFd>) -> Result<(), SluiceError> {
    for signal in [Signal::TERM, Signal::KILL] {
        match pidfd_send_signal(process.get_ref(), signal) {
            Ok(()) => {}
            Err(Errno::SRCH) => return Ok(()),
            Err(error) => return Err(io_at("end sluice")(error.into())),
        }
        if timeout(END_WITHIN, ended(process)).await.is_ok() {
            return Ok(());
        }
    }
    Err(SluiceError::Unending)
}

/// Ends the process that listens on a socket, and returns when it is gone.
pub(crate) async fn end_listener(socket: &Path) -> Result<(), SluiceError> {
    let stream = match UnixStream::connect(socket).await {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(());
        }
        Err(error) => return Err(io_at("end sluice")(error)),
    };
    let peer = stream.peer_cred().map_err(io_at("end sluice"))?;
    let Some(pid) = peer.pid().and_then(Pid::from_raw) else {
        return Err(io_at("end sluice")(io::Error::other(
            "who listens is not known",
        )));
    };
    // The connection stands, so it is the number of the one that listened a moment ago.
    let process = match ending(pid) {
        Ok(process) => process,
        Err(error) if error.raw_os_error() == Some(Errno::SRCH.raw_os_error()) => return Ok(()),
        Err(error) => return Err(io_at("end sluice")(error)),
    };
    // Its end waits for this connection.
    drop(stream);
    end(&process).await
}
