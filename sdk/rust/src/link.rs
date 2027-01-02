//! What a part and the core speak over: two Unix sockets, or channels inside one program. A part is
//! handed a [`Link`] and does not see which it is.

use std::collections::VecDeque;
use std::io;
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;

use adam_contract::plugin::v1beta1::{
    CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore, core_to_plugin, halt_to_core,
    halt_to_plugin, plugin_to_core,
};
use prost::Message;
use tokio::net::UnixStream;
use tokio::sync::mpsc::{self, error::TryRecvError};

use crate::channel::{self, ChannelError, Ready};
use crate::frame;

/// Most messages that a channel inside one program holds.
const HELD: usize = 64;

type Carried<M> = (M, Option<OwnedFd>);

#[derive(Debug)]
pub(crate) enum Tx<M> {
    Socket(channel::Sender<M>),
    Memory(mpsc::Sender<Carried<M>>),
}

impl<M: Message + Clone> Tx<M> {
    pub(crate) async fn send(&mut self, message: &M) -> Result<(), ChannelError> {
        match self {
            Self::Socket(socket) => socket.send(message).await,
            Self::Memory(to) => put(to, message, None).await,
        }
    }

    pub(crate) async fn send_with(
        &mut self,
        message: &M,
        file: BorrowedFd<'_>,
    ) -> Result<(), ChannelError> {
        match self {
            Self::Socket(socket) => socket.send_with(message, file).await,
            Self::Memory(to) => put(to, message, Some(file.try_clone_to_owned()?)).await,
        }
    }
}

async fn put<M: Message + Clone>(
    to: &mpsc::Sender<Carried<M>>,
    message: &M,
    file: Option<OwnedFd>,
) -> Result<(), ChannelError> {
    // The same limit as over a socket, so that a part that works here works there.
    frame::check_length(message)?;
    let sent = to.send((message.clone(), file)).await;
    sent.map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe).into())
}

#[derive(Debug)]
pub(crate) enum Rx<M> {
    Socket(channel::Receiver<M>),
    Memory {
        from: mpsc::Receiver<Carried<M>>,
        files: VecDeque<OwnedFd>,
    },
}

impl<M: Message + Default> Rx<M> {
    pub(crate) fn receive_ready(&mut self) -> Result<Ready<M>, ChannelError> {
        match self {
            Self::Socket(socket) => socket.receive_ready(),
            Self::Memory { from, files } => Ok(match from.try_recv() {
                Ok((message, file)) => {
                    files.extend(file);
                    Ready::Message(message)
                }
                Err(TryRecvError::Empty) => Ready::Nothing,
                Err(TryRecvError::Disconnected) => Ready::Ended,
            }),
        }
    }

    /// A call that is dropped before it ends loses nothing.
    pub(crate) async fn receive(&mut self) -> Result<Option<M>, ChannelError> {
        match self {
            Self::Socket(socket) => socket.receive().await,
            Self::Memory { from, files } => Ok(from.recv().await.map(|(message, file)| {
                files.extend(file);
                message
            })),
        }
    }

    pub(crate) fn claim(&mut self) -> Option<OwnedFd> {
        match self {
            Self::Socket(socket) => socket.claim(),
            Self::Memory { files, .. } => files.pop_front(),
        }
    }
}

/// A part's way to the core.
#[derive(Debug)]
pub struct Link {
    pub(crate) out: Tx<PluginToCore>,
    pub(crate) from: Rx<CoreToPlugin>,
    pub(crate) halt_out: Tx<HaltToCore>,
    pub(crate) halt_from: Rx<HaltToPlugin>,
}

/// The other end of a [`Link`]: the core's, or that of whoever stands in for it. It speaks the
/// messages of the contract, so a part does not use it.
#[derive(Debug)]
pub struct CoreEnd {
    out: Tx<CoreToPlugin>,
    from: Rx<PluginToCore>,
    halt_out: Tx<HaltToPlugin>,
    halt_from: Rx<HaltToCore>,
}

fn socket<S, R>(stream: StdUnixStream) -> io::Result<(Tx<S>, Rx<R>)> {
    stream.set_nonblocking(true)?;
    let (out, from) = channel::channel(UnixStream::from_std(stream)?);
    Ok((Tx::Socket(out), Rx::Socket(from)))
}

type Ends<S, R> = (Tx<S>, Rx<R>);

fn memory<S, R>() -> (Ends<S, R>, Ends<R, S>) {
    let (to_there, there) = mpsc::channel(HELD);
    let (to_here, here) = mpsc::channel(HELD);
    let files = VecDeque::new;
    (
        (
            Tx::Memory(to_there),
            Rx::Memory {
                from: here,
                files: files(),
            },
        ),
        (
            Tx::Memory(to_here),
            Rx::Memory {
                from: there,
                files: files(),
            },
        ),
    )
}

impl Link {
    /// Over the two sockets of a plugin. Called inside a runtime.
    ///
    /// # Errors
    ///
    /// When a socket cannot be used.
    pub fn unix(main: StdUnixStream, halt: StdUnixStream) -> io::Result<Self> {
        let (out, from) = socket(main)?;
        let (halt_out, halt_from) = socket(halt)?;
        Ok(Self {
            out,
            from,
            halt_out,
            halt_from,
        })
    }

    /// Inside one program: the part's end and the core's.
    pub fn in_program() -> (Self, CoreEnd) {
        let ((out, from), (core_out, core_from)) = memory();
        let ((halt_out, halt_from), (core_halt_out, core_halt_from)) = memory();
        let link = Self {
            out,
            from,
            halt_out,
            halt_from,
        };
        let core = CoreEnd {
            out: core_out,
            from: core_from,
            halt_out: core_halt_out,
            halt_from: core_halt_from,
        };
        (link, core)
    }
}

impl CoreEnd {
    /// The core's ends of two sockets. Called inside a runtime.
    ///
    /// # Errors
    ///
    /// When a socket cannot be used.
    pub fn unix(main: StdUnixStream, halt: StdUnixStream) -> io::Result<Self> {
        let (out, from) = socket(main)?;
        let (halt_out, halt_from) = socket(halt)?;
        Ok(Self {
            out,
            from,
            halt_out,
            halt_from,
        })
    }

    /// Says one message on the main channel.
    ///
    /// # Errors
    ///
    /// When the part is gone or the message is too large.
    pub async fn say(&mut self, message: core_to_plugin::Message) -> Result<(), ChannelError> {
        let message = Some(message);
        self.out.send(&CoreToPlugin { message }).await
    }

    /// The next message on the main channel, `None` when the part has ended.
    ///
    /// # Errors
    ///
    /// When the channel failed.
    pub async fn hear(&mut self) -> Result<Option<plugin_to_core::Message>, ChannelError> {
        Ok(self.from.receive().await?.and_then(|m| m.message))
    }

    /// Says one message on the halt channel.
    ///
    /// # Errors
    ///
    /// When the part is gone.
    pub async fn halt(&mut self, message: halt_to_plugin::Message) -> Result<(), ChannelError> {
        let message = Some(message);
        self.halt_out.send(&HaltToPlugin { message }).await
    }

    /// The next message on the halt channel, `None` when the part has ended.
    ///
    /// # Errors
    ///
    /// When the channel failed.
    pub async fn hear_halt(&mut self) -> Result<Option<halt_to_core::Message>, ChannelError> {
        Ok(self.halt_from.receive().await?.and_then(|m| m.message))
    }
}
