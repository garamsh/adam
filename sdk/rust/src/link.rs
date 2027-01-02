//! What a part and the core speak over. A part is handed a [`Link`] and gives it to
//! [`connection`](crate::connection) or to [`brain`](crate::brain).

use std::io;
use std::os::unix::net::UnixStream;

/// A part's way to the core.
#[derive(Debug)]
pub struct Link {
    /// The socket of ordinary words.
    pub(crate) main: UnixStream,
    /// The socket of urgent words.
    pub(crate) urgent: UnixStream,
}

impl Link {
    /// Over the two sockets of a part that is started with a `Start`, in the Link contract: for
    /// [`connection`](crate::connection) and for [`brain`](crate::brain). One part is one of the
    /// two over one pair of sockets.
    ///
    /// # Errors
    ///
    /// When a socket cannot be used.
    pub fn words(main: UnixStream, urgent: UnixStream) -> io::Result<Self> {
        main.set_nonblocking(true)?;
        urgent.set_nonblocking(true)?;
        Ok(Self { main, urgent })
    }
}
