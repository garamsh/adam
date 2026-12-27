//! The two sockets of one start of a plugin. Both sides of each are always read, and nothing the
//! core does waits for a plugin to read.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, PoisonError};

use adam_contract::plugin::v1alpha1::{CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore};
use adam_sdk::channel::{self, Receiver, Sender};
use prost::Message;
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

/// The core's end of one start of a plugin.
pub(super) struct Session {
    outbox: Arc<Outbox>,
    halts: mpsc::UnboundedSender<HaltToPlugin>,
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
        let (halt, halt_of_plugin) = pair()?;
        let (sender, receiver) = channel::channel::<CoreToPlugin, PluginToCore>(main);
        let (halt_sender, halt_receiver) = channel::channel::<HaltToPlugin, HaltToCore>(halt);
        let outbox = Arc::new(Outbox::default());
        let (halts, waiting_halts) = mpsc::unbounded_channel();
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
            tokio::spawn(read(halt_receiver, told(events), Came::Halt)),
            tokio::spawn(write_halts(halt_sender, waiting_halts)),
        ];
        let session = Self {
            outbox,
            halts,
            writer: Some(writer),
            others,
        };
        Ok((session, [main_of_plugin, halt_of_plugin]))
    }

    /// Puts a message into what waits for the main socket.
    pub(super) fn send(&self, class: Class, message: CoreToPlugin) {
        self.outbox.lock().0.put(class, message);
        self.outbox.more.notify_one();
    }

    /// Writes on the halt socket, which nothing else waits on.
    pub(super) fn halt(&self, message: HaltToPlugin) {
        // The writer is gone only when the socket is, which is told by itself.
        let _ = self.halts.send(message);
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
                eprintln!("a socket of `{}` broke: {error}", told.plugin);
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
                    eprintln!("a message to a plugin was not written: {error}");
                    return;
                }
            }
            None if closing => return,
            None => outbox.more.notified().await,
        }
    }
}

async fn write_halts(
    mut sender: Sender<HaltToPlugin>,
    mut waiting: mpsc::UnboundedReceiver<HaltToPlugin>,
) {
    while let Some(message) = waiting.recv().await {
        if let Err(error) = sender.send(&message).await {
            eprintln!("a halt to a plugin was not written: {error}");
            return;
        }
    }
}
