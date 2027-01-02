//! What a part and the core speak over. A part is handed a [`Link`] and does not see which it is,
//! nor which of the two contracts goes over it: the Link contract, or the one that is spoken today.

use std::io;
use std::os::unix::net::UnixStream;

pub use adam_sdk_old::link::CoreEnd;

use crate::session::SessionError;

/// A part's way to the core.
#[derive(Debug)]
pub struct Link(pub(crate) Way);

#[derive(Debug)]
pub(crate) enum Way {
    /// `adam.plugin.v1beta1`.
    Present(Box<adam_sdk_old::link::Link>),
    /// `adam.link.v1alpha1`, over the socket of ordinary words and the one of urgent words.
    Words(UnixStream, UnixStream),
}

impl Link {
    /// Over the two sockets of a plugin, in the contract of today. Called inside a runtime.
    ///
    /// # Errors
    ///
    /// When a socket cannot be used.
    pub fn unix(main: UnixStream, halt: UnixStream) -> io::Result<Self> {
        let link = adam_sdk_old::link::Link::unix(main, halt)?;
        Ok(Self(Way::Present(Box::new(link))))
    }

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
        Ok(Self(Way::Words(main, urgent)))
    }

    /// Inside one program, in the contract of today: the part's end and the core's.
    pub fn in_program() -> (Self, CoreEnd) {
        let (link, core) = adam_sdk_old::link::Link::in_program();
        (Self(Way::Present(Box::new(link))), core)
    }

    pub(crate) fn present(self) -> Result<adam_sdk_old::link::Link, SessionError> {
        match self.0 {
            Way::Present(link) => Ok(*link),
            Way::Words(..) => Err(SessionError::Misuse(
                "this side of the SDK does not speak the Link contract yet",
            )),
        }
    }
}
