//! The two sockets of one start of a plugin. Both sides of each are always read, and nothing the
//! core does waits for a plugin to read.

use std::io::{self, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, PoisonError};

use adam_contract::plugin::v1alpha1::{CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore};
use adam_sdk::channel::{self, Receiver, Sender};
use adam_sdk::frame;
use bytes::{Buf, BytesMut};
use prost::Message;
use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;

use super::Event;
use crate::queue::{Class, Queue};

/// What came from a plugin.
pub(super) enum Came {
    Main(Box<PluginToCore>),
    Halt(HaltToCore),
    /// One of its sockets ended or broke.
    Closed,
}

#[derive(Default)]
struct Outbox {
    waiting: Mutex<(Queue<CoreToPlugin>, bool)>,
    more: Notify,
}

impl Outbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, (Queue<CoreToPlugin>, bool)> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The writing side of the halt socket. A halt is written by whoever has it, so that it is on its way
/// before the core turns to the disk; a task writes only what a full socket did not take.
struct HaltSocket {
    socket: StdUnixStream,
    waiting: Mutex<BytesMut>,
    more: Notify,
}

impl HaltSocket {
    fn lock(&self) -> std::sync::MutexGuard<'_, BytesMut> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes what the socket takes now. Says whether that was all.
    fn flush(&self) -> io::Result<bool> {
        let mut waiting = self.lock();
        while !waiting.is_empty() {
            match (&self.socket).write(&waiting) {
                Ok(written) => waiting.advance(written),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }

    async fn write_the_rest(&self) -> io::Result<()> {
        // Only to wait for room: what is written goes through `flush`.
        let room = UnixStream::from_std(self.socket.try_clone()?)?;
        loop {
            self.more.notified().await;
            loop {
                room.writable().await?;
                let written = room.try_io(Interest::WRITABLE, || match self.flush()? {
                    true => Ok(()),
                    false => Err(io::ErrorKind::WouldBlock.into()),
                });
                match written {
                    Ok(()) => break,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                    Err(error) => return Err(error),
                }
            }
        }
    }
}

/// The core's end of one start of a plugin.
pub(super) struct Session {
    outbox: Arc<Outbox>,
    halts: Arc<HaltSocket>,
    writer: Option<JoinHandle<()>>,
    others: [JoinHandle<()>; 3],
}

impl Drop for Session {
    fn drop(&mut self) {
        for task in self.writer.iter().chain(&self.others) {
            task.abort();
        }
    }
}

impl Session {
    /// Makes the two socket pairs. The second value are the plugin's ends: main, then halt.
    pub(super) fn open(
        plugin: &str,
        instance: &str,
        events: &mpsc::Sender<Event>,
    ) -> io::Result<(Self, [OwnedFd; 2])> {
        let (main, main_of_plugin) = pair()?;
        let (halt, halt_of_plugin) = StdUnixStream::pair()?;
        halt.set_nonblocking(true)?;
        let halts = Arc::new(HaltSocket {
            socket: halt.try_clone()?,
            waiting: Mutex::default(),
            more: Notify::new(),
        });
        let (sender, receiver) = channel::channel::<CoreToPlugin, PluginToCore>(main);
        let halt = UnixStream::from_std(halt)?;
        // The sending half is not used, and is kept: dropping it would shut the socket for writing.
        let (unused, halt_receiver) = channel::channel::<HaltToPlugin, HaltToCore>(halt);
        let outbox = Arc::new(Outbox::default());
        let told = |events: &mpsc::Sender<Event>| Told {
            plugin: plugin.to_owned(),
            instance: instance.to_owned(),
            events: events.clone(),
        };
        let writer = tokio::spawn(write(sender, outbox.clone()));
        let others = [
            tokio::spawn(read(receiver, told(events), |message| {
                Came::Main(Box::new(message))
            })),
            tokio::spawn(read_halts(halt_receiver, told(events), unused)),
            tokio::spawn(write_halts(Arc::clone(&halts), plugin.to_owned())),
        ];
        let session = Self {
            outbox,
            halts,
            writer: Some(writer),
            others,
        };
        Ok((session, [main_of_plugin, halt_of_plugin.into()]))
    }

    /// Puts a message into what waits for the main socket.
    pub(super) fn send(&self, class: Class, message: CoreToPlugin) {
        self.outbox.lock().0.put(class, message);
        self.outbox.more.notify_one();
    }

    /// Puts a message behind all that waits of a stream, which is over.
    pub(super) fn send_after(&self, stream: &str, message: CoreToPlugin) {
        self.outbox.lock().0.put_after(stream, message);
        self.outbox.more.notify_one();
    }

    /// Drops the ordered messages that wait and that `which` names.
    pub(super) fn take_back(&self, which: impl Fn(&CoreToPlugin) -> bool) {
        self.outbox.lock().0.take_back(|_, message| which(message));
    }

    /// Writes on the halt socket, which nothing else waits on. What the socket takes is written
    /// when this returns.
    pub(super) fn halt(&self, message: &HaltToPlugin) {
        if let Err(error) = frame::encode(message, &mut self.halts.lock()) {
            crate::log::line(format_args!("a halt cannot be written: {error}"));
            return;
        }
        match self.halts.flush() {
            Ok(true) => {}
            Ok(false) => self.halts.more.notify_one(),
            // A socket that broke ends its reading too, and that is told.
            Err(error) => {
                crate::log::line(format_args!("a halt to a plugin was not written: {error}"))
            }
        }
    }

    /// Writes what waits and then closes the sockets.
    pub(super) fn close_after_writing(mut self) {
        self.outbox.lock().1 = true;
        self.outbox.more.notify_one();
        // Left to end by itself.
        drop(self.writer.take());
    }
}

fn pair() -> io::Result<(UnixStream, OwnedFd)> {
    let (ours, theirs) = StdUnixStream::pair()?;
    ours.set_nonblocking(true)?;
    Ok((UnixStream::from_std(ours)?, theirs.into()))
}

struct Told {
    plugin: String,
    instance: String,
    events: mpsc::Sender<Event>,
}

impl Told {
    async fn tell(&self, from: Came) -> bool {
        let event = Event::Plugin {
            plugin: self.plugin.clone(),
            instance: self.instance.clone(),
            from,
        };
        self.events.send(event).await.is_ok()
    }
}

async fn read<M: Message + Default>(
    mut receiver: Receiver<M>,
    told: Told,
    wrap: impl Fn(M) -> Came,
) {
    loop {
        match receiver.receive().await {
            Ok(Some(message)) => {
                if !told.tell(wrap(message)).await {
                    return;
                }
            }
            Ok(None) => break,
            Err(error) => {
                crate::log::line(format_args!("a socket of `{}` broke: {error}", told.plugin));
                break;
            }
        }
    }
    told.tell(Came::Closed).await;
}

async fn write(mut sender: Sender<CoreToPlugin>, outbox: Arc<Outbox>) {
    loop {
        let (next, closing) = {
            let mut waiting = outbox.lock();
            (waiting.0.take(), waiting.1)
        };
        match next {
            // A socket that cannot be written ends its reading too, and that is told.
            Some(next) => {
                if let Err(error) = sender.send(&next.message).await {
                    crate::log::line(format_args!(
                        "a message to a plugin was not written: {error}"
                    ));
                    return;
                }
            }
            None if closing => return,
            None => outbox.more.notified().await,
        }
    }
}

async fn read_halts(receiver: Receiver<HaltToCore>, told: Told, _unused: Sender<HaltToPlugin>) {
    read(receiver, told, Came::Halt).await;
}

async fn write_halts(socket: Arc<HaltSocket>, plugin: String) {
    if let Err(error) = socket.write_the_rest().await {
        crate::log::line(format_args!(
            "a halt to `{plugin}` was not written: {error}"
        ));
    }
}
