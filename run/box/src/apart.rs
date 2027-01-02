//! Starts programs from a thread that has left the person's session keyring for an empty one, which is
//! what they and all they start then have. The keyring belongs to a thread, so there is one for all
//! starts.

use std::io;
use std::sync::mpsc;

use crate::sys;

type Work = Box<dyn FnOnce() + Send>;

#[derive(Debug)]
pub(crate) struct Apart {
    work: mpsc::Sender<Work>,
}

impl Apart {
    pub(crate) fn new() -> io::Result<Self> {
        let (work, queue) = mpsc::channel::<Work>();
        let (ready, is_ready) = mpsc::channel();
        std::thread::Builder::new()
            .name("box-start".to_owned())
            .spawn(move || {
                let left = match sys::join_new_session_keyring() {
                    // A kernel without keyrings, or a container that forbids them, has nothing to
                    // leave.
                    Err(error)
                        if matches!(error.raw_os_error(), Some(libc::ENOSYS | libc::EPERM)) =>
                    {
                        Ok(())
                    }
                    left => left,
                };
                let stayed = left.is_err();
                if ready.send(left).is_err() || stayed {
                    return;
                }
                queue.into_iter().for_each(|work| work());
            })?;
        is_ready.recv().map_err(io::Error::other)??;
        Ok(Self { work })
    }

    /// Runs `start` on the thread and returns what it returns.
    pub(crate) fn run<T: Send + 'static>(
        &self,
        start: impl FnOnce() -> T + Send + 'static,
    ) -> io::Result<T> {
        let (done, result) = mpsc::channel();
        self.work
            .send(Box::new(move || {
                let _ = done.send(start());
            }))
            .map_err(|_| io::Error::other("the thread that starts boxes has ended"))?;
        result.recv().map_err(io::Error::other)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn programs_start_from_a_thread_with_a_keyring_of_its_own() -> io::Result<()> {
        let apart = Apart::new()?;
        let own = keyctl_session()?;
        let of_the_thread = apart.run(keyctl_session)??;
        assert_ne!(own, of_the_thread);
        Ok(())
    }

    /// The serial number of the session keyring of the calling thread.
    #[expect(unsafe_code, reason = "no dependency has a safe keyctl")]
    fn keyctl_session() -> io::Result<libc::c_long> {
        const GET_KEYRING_ID: libc::c_long = 0;
        const SESSION: libc::c_long = -3;
        // SAFETY: the call takes numbers only.
        let id = unsafe { libc::syscall(libc::SYS_keyctl, GET_KEYRING_ID, SESSION, 0) };
        if id == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(id)
    }
}
