//! The two sockets of one start of a plugin. Both sides of each are always read, and nothing the
//! core does waits for a plugin to read.

use std::io::{self, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore, plugin_to_core,
};
use adam_sdk::channel::{self, ChannelError, Ready, Receiver, Sender};
use adam_sdk::frame;
use bytes::{Buf, BytesMut};
use tokio::io::Interest;
use tokio::net::UnixStream;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::Instant;

use super::Event;
use crate::queue::{Class, Queue};
use crate::supervise::HALT_WITHIN_NS;

/// What came from a plugin.
pub(super) enum Came {
    /// With the open file, where the contract says that the message has one and it came.
    Main(Box<PluginToCore>, Option<OwnedFd>),
    Halt(HaltToCore),
    /// One of its sockets ended or broke. All that came before on the main one was told.
    Closed,
}

/// A message to a plugin.
pub(super) struct Outgoing {
    message: CoreToPlugin,
    /// Goes with its first byte.
    file: Option<Arc<OwnedFd>>,
}

impl Outgoing {
    pub(super) fn with(message: CoreToPlugin, file: Arc<OwnedFd>) -> Self {
        Self {
            message,
            file: Some(file),
        }
    }
}

impl From<CoreToPlugin> for Outgoing {
    fn from(message: CoreToPlugin) -> Self {
        Self {
            message,
            file: None,
        }
    }
}

#[derive(Default)]
struct Outbox {
    waiting: Mutex<(Queue<Outgoing>, bool)>,
    more: Notify,
}

impl Outbox {
    fn lock(&self) -> std::sync::MutexGuard<'_, (Queue<Outgoing>, bool)> {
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
        let (halts_over, no_halts) = oneshot::channel();
        let others = [
            tokio::spawn(read_main(receiver, told(events), no_halts)),
            tokio::spawn(read_halts(halt_receiver, told(events), unused, halts_over)),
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
    pub(super) fn send(&self, class: Class, message: impl Into<Outgoing>) {
        self.outbox.lock().0.put(class, message.into());
        self.outbox.more.notify_one();
    }

    /// Puts a message behind all that waits of a stream, which is over.
    pub(super) fn send_after(&self, stream: &str, message: CoreToPlugin) {
        self.outbox.lock().0.put_after(stream, message.into());
        self.outbox.more.notify_one();
    }

    /// Puts a state in the place of one of the same key. Says whether one still waited.
    pub(super) fn replace_state(&self, key: &str, message: CoreToPlugin) -> bool {
        self.outbox
            .lock()
            .0
            .replace_state(key, message.into())
            .is_ok()
    }

    /// Takes the state of this key back. Says whether one still waited.
    pub(super) fn take_back_state(&self, key: &str) -> bool {
        self.outbox.lock().0.take_back_state(key).is_some()
    }

    /// Takes the ordered messages back that wait and that `which` names, in order.
    pub(super) fn take_back(&self, which: impl Fn(&CoreToPlugin) -> bool) -> Vec<CoreToPlugin> {
        let taken = self
            .outbox
            .lock()
            .0
            .take_back(|_, waiting| which(&waiting.message));
        taken.into_iter().map(|waiting| waiting.message).collect()
    }

    /// What `look` finds in the first ordered message that waits and in which it finds something.
    pub(super) fn first_waiting<T>(&self, look: impl Fn(&CoreToPlugin) -> Option<T>) -> Option<T> {
        let outbox = self.outbox.lock();
        outbox
            .0
            .ordered()
            .find_map(|waiting| look(&waiting.message))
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

    fn broke(&self, error: &ChannelError) {
        crate::log::line(format_args!("a socket of `{}` broke: {error}", self.plugin));
    }
}

/// Reads the main socket until one of the two ends. A plugin that goes can close the halt socket before
/// what it said last was read here.
async fn read_main(
    mut receiver: Receiver<PluginToCore>,
    told: Told,
    no_halts: oneshot::Receiver<()>,
) {
    let told_main = |message, file| told.tell(Came::Main(Box::new(message), file));
    let mut no_halts = pin!(no_halts);
    let ended = loop {
        let came = tokio::select! {
            came = receiver.receive() => came,
            _ = &mut no_halts => break what_is_there(&mut receiver, told_main).await,
        };
        match came {
            Ok(Some(message)) => {
                let file = file_of(&message, &mut receiver);
                if !told_main(message, file).await {
                    return;
                }
            }
            Ok(None) => break Ok(()),
            Err(error) => break Err(error),
        }
    };
    if let Err(error) = ended {
        told.broke(&error);
    }
    told.tell(Came::Closed).await;
}

/// Tells what came already. A plugin that goes on without its halt socket gets no longer than one that
/// does not answer a halt.
async fn what_is_there<T: Future<Output = bool>>(
    receiver: &mut Receiver<PluginToCore>,
    tell: impl Fn(PluginToCore, Option<OwnedFd>) -> T,
) -> Result<(), ChannelError> {
    let until = Instant::now() + Duration::from_nanos(HALT_WITHIN_NS.unsigned_abs());
    while Instant::now() < until
        && let Ready::Message(message) = receiver.receive_ready()?
        && let file = file_of(&message, receiver)
        && tell(message, file).await
    {}
    Ok(())
}

/// The open file that came with a message that has one.
fn file_of(message: &PluginToCore, receiver: &mut Receiver<PluginToCore>) -> Option<OwnedFd> {
    match message.message {
        Some(plugin_to_core::Message::OpenPool(_)) => receiver.claim(),
        _ => None,
    }
}

async fn read_halts(
    mut receiver: Receiver<HaltToCore>,
    told: Told,
    _unused: Sender<HaltToPlugin>,
    _over: oneshot::Sender<()>,
) {
    loop {
        match receiver.receive().await {
            Ok(Some(message)) => {
                if !told.tell(Came::Halt(message)).await {
                    return;
                }
            }
            Ok(None) => return,
            Err(error) => return told.broke(&error),
        }
    }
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
                let Outgoing { message, file } = next.message;
                let sent = match file {
                    Some(file) => sender.send_with(&message, file.as_fd()).await,
                    None => sender.send(&message).await,
                };
                if let Err(error) = sent {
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

async fn write_halts(socket: Arc<HaltSocket>, plugin: String) {
    if let Err(error) = socket.write_the_rest().await {
        crate::log::line(format_args!(
            "a halt to `{plugin}` was not written: {error}"
        ));
    }
}

#[cfg(test)]
mod tests {
    use adam_contract::plugin::v1alpha1::Pong;

    use super::*;

    #[tokio::test]
    async fn what_a_plugin_said_before_it_went_is_told_before_its_end() {
        let (events, mut told) = mpsc::channel(1);
        let (_session, [main, halt]) = Session::open("voice", "1", &events).unwrap();
        let mut said = BytesMut::new();
        for number in 1..=1000 {
            let message = PluginToCore {
                message: Some(plugin_to_core::Message::Pong(Pong { number })),
            };
            frame::encode(&message, &mut said).unwrap();
        }
        let mut main = StdUnixStream::from(main);
        main.write_all(&said).unwrap();
        drop(halt);

        let mut heard = 0;
        while let Some(Event::Plugin { from, .. }) = told.recv().await {
            match from {
                Came::Main(..) => heard += 1,
                Came::Halt(_) => {}
                Came::Closed => break,
            }
        }
        assert_eq!(heard, 1000);
    }
}
