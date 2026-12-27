//! A plugin's side of the two sockets: hello, heartbeat, halt, and the receiver's check of every
//! action. The plugin calls [`Session::next`] in the loop that does its work.

use std::collections::HashMap;
use std::io;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::Arc;
use std::time::Duration;

use adam_contract::core::v1alpha1::KindVersion;
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, HaltDone, HaltToCore, HaltToPlugin, Hello, PluginToCore, Pong, RegisterUnit,
    RequestHalt, UnitRegistered, Welcome, core_to_plugin, halt_to_core, halt_to_plugin,
    plugin_to_core,
};
use tokio::net::UnixStream;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::channel::{self, ChannelError, Receiver as Incoming, Sender};
use crate::receive::{Action, Receiver};

/// The name of the contract this release speaks.
pub const CONTRACT: &str = "adam.plugin.v1alpha1";

/// Why a session ended.
#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// A socket or a frame failed.
    #[error(transparent)]
    Channel(#[from] ChannelError),
    /// The core did not take the plugin.
    #[error("the core refused the plugin: {0}")]
    Refused(String),
    /// The core ended or gave no sign of life in time. The plugin makes its devices neutral and
    /// ends.
    #[error("the core is lost")]
    CoreLost,
    /// The core sent something that the contract does not allow here.
    #[error("the core broke the contract: {0}")]
    Broken(&'static str),
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        Self::Channel(error.into())
    }
}

/// The body's clock, as the core last told it.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    told_ns: i64,
    at: Instant,
}

impl Clock {
    fn new(told_ns: i64) -> Self {
        Self {
            told_ns,
            at: Instant::now(),
        }
    }

    /// The time now.
    pub fn now_ns(&self) -> i64 {
        let since = i64::try_from(self.at.elapsed().as_nanos()).unwrap_or(i64::MAX);
        self.told_ns.saturating_add(since)
    }
}

/// Sends to the core from anywhere in the plugin.
#[derive(Clone, Debug)]
pub struct Outbox(mpsc::Sender<PluginToCore>);

impl Outbox {
    /// Sends one message. Waits while the core does not read.
    pub async fn send(&self, message: plugin_to_core::Message) -> Result<(), SessionError> {
        let message = PluginToCore {
            message: Some(message),
        };
        self.0
            .send(message)
            .await
            .map_err(|_| SessionError::CoreLost)
    }
}

/// What the core says.
#[derive(Clone, Debug)]
pub enum Event {
    /// The body is halted. The plugin stops what its kind says and calls [`Session::halt_done`].
    Halt {
        /// The new epoch.
        epoch: u64,
    },
    /// The holder of these devices is gone. Answered by [`Session::halt_done`] too.
    Release {
        /// Their numbers.
        device_numbers: Vec<u64>,
        /// The new epoch.
        epoch: u64,
    },
    /// An action that passed the receiver's check.
    Act(Action),
    /// Every other message.
    Message(core_to_plugin::Message),
}

/// The plugin's side of the two sockets.
#[derive(Debug)]
pub struct Session {
    welcome: Welcome,
    clock: Clock,
    last_ping: Instant,
    incoming: Incoming<CoreToPlugin>,
    outbox: Outbox,
    halts: Incoming<HaltToPlugin>,
    halt_out: Sender<HaltToCore>,
    receiver: Receiver,
    packages: HashMap<String, Arc<Package>>,
    offered: HashMap<String, RegisterUnit>,
    numbers: HashMap<String, Vec<u64>>,
}

impl Session {
    /// Says hello and waits for the welcome. `packages` are the kinds of `hello`.
    pub async fn open(
        main: StdUnixStream,
        halt: StdUnixStream,
        hello: Hello,
        packages: impl IntoIterator<Item = Package>,
    ) -> Result<Self, SessionError> {
        main.set_nonblocking(true)?;
        halt.set_nonblocking(true)?;
        let (mut sender, mut incoming) =
            channel::channel::<PluginToCore, CoreToPlugin>(UnixStream::from_std(main)?);
        let (halt_out, halts) = channel::channel(UnixStream::from_std(halt)?);
        sender
            .send(&PluginToCore {
                message: Some(plugin_to_core::Message::Hello(hello)),
            })
            .await?;
        let first = incoming.receive().await?.ok_or(SessionError::CoreLost)?;
        let welcome = match first.message {
            Some(core_to_plugin::Message::Welcome(welcome)) => welcome,
            Some(core_to_plugin::Message::HelloRefused(refused)) => {
                return Err(SessionError::Refused(refused.reason));
            }
            _ => return Err(SessionError::Broken("the first message is not a welcome")),
        };
        // Written by a task of its own, so that a core that does not read holds up no reading here.
        let (outbox, mut queue) = mpsc::channel::<PluginToCore>(256);
        tokio::spawn(async move {
            while let Some(message) = queue.recv().await {
                if sender.send(&message).await.is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            clock: Clock::new(welcome.now_ns),
            last_ping: Instant::now(),
            receiver: Receiver::new(welcome.run_id.clone()),
            welcome,
            incoming,
            outbox: Outbox(outbox),
            halts,
            halt_out,
            packages: packages
                .into_iter()
                .map(|package| (package.version.name.clone(), Arc::new(package)))
                .collect(),
            offered: HashMap::new(),
            numbers: HashMap::new(),
        })
    }

    /// What the core said first.
    pub fn welcome(&self) -> &Welcome {
        &self.welcome
    }

    /// The body's clock.
    pub fn clock(&self) -> Clock {
        self.clock
    }

    /// Sends to the core.
    pub fn outbox(&self) -> Outbox {
        self.outbox.clone()
    }

    /// The version of a kind, as a registration states it.
    pub fn kind(&self, name: &str) -> Option<KindVersion> {
        self.packages.get(name).map(|p| p.version.clone())
    }

    /// Registers a unit. The answer comes as an [`Event::Message`].
    pub async fn register(&mut self, unit: RegisterUnit) -> Result<(), SessionError> {
        self.offered.insert(unit.unit.clone(), unit.clone());
        self.outbox
            .send(plugin_to_core::Message::RegisterUnit(unit))
            .await
    }

    /// Every device has been told to stop.
    pub async fn halt_done(&mut self, epoch: u64) -> Result<(), SessionError> {
        self.on_halt_socket(halt_to_core::Message::HaltDone(HaltDone { epoch }))
            .await
    }

    /// Halts the body, where the spec lets this plugin.
    pub async fn request_halt(&mut self, reason: &str) -> Result<(), SessionError> {
        let reason = reason.to_owned();
        self.on_halt_socket(halt_to_core::Message::RequestHalt(RequestHalt { reason }))
            .await
    }

    async fn on_halt_socket(&mut self, message: halt_to_core::Message) -> Result<(), SessionError> {
        let message = HaltToCore {
            message: Some(message),
        };
        Ok(self.halt_out.send(&message).await?)
    }

    /// The next thing the core says, a halt before all else. Answers pings and the actions that do
    /// not pass the check by itself. A call that is dropped before it ends loses nothing.
    pub async fn next(&mut self) -> Result<Event, SessionError> {
        loop {
            let lost = Duration::from_millis(u64::from(self.welcome.lost_after_ms));
            tokio::select! {
                biased;
                halt = self.halts.receive() => {
                    if let Some(event) = self.on_halt(halt?.ok_or(SessionError::CoreLost)?) {
                        return Ok(event);
                    }
                }
                // Room for the answer first, so that a call dropped here has not taken a message.
                (room, message) = take(&self.outbox.0, &mut self.incoming) => {
                    let message = message?.ok_or(SessionError::CoreLost)?;
                    let room = room.map_err(|_| SessionError::CoreLost)?;
                    if let Some(event) = self.on_message(message, room)? {
                        return Ok(event);
                    }
                }
                () = tokio::time::sleep_until(self.last_ping + lost) => {
                    return Err(SessionError::CoreLost);
                }
            }
        }
    }

    fn on_halt(&mut self, message: HaltToPlugin) -> Option<Event> {
        match message.message? {
            halt_to_plugin::Message::Halt(halt) => {
                self.receiver.halt(halt.epoch);
                Some(Event::Halt { epoch: halt.epoch })
            }
            halt_to_plugin::Message::Release(release) => {
                self.receiver
                    .release(&release.device_numbers, release.epoch);
                Some(Event::Release {
                    device_numbers: release.device_numbers,
                    epoch: release.epoch,
                })
            }
        }
    }

    fn on_message(
        &mut self,
        message: CoreToPlugin,
        room: mpsc::OwnedPermit<PluginToCore>,
    ) -> Result<Option<Event>, SessionError> {
        use core_to_plugin::Message;
        let answer = |message| {
            room.send(PluginToCore {
                message: Some(message),
            });
        };
        let Some(message) = message.message else {
            return Ok(None);
        };
        match message {
            Message::Ping(ping) => {
                self.clock = Clock::new(ping.now_ns);
                self.last_ping = Instant::now();
                answer(plugin_to_core::Message::Pong(Pong {
                    number: ping.number,
                }));
                return Ok(None);
            }
            Message::Act(act) => {
                return Ok(match self.receiver.check(&act, self.clock.now_ns()) {
                    Ok(action) => Some(Event::Act(action)),
                    Err(report) => {
                        answer(plugin_to_core::Message::ActionReport(*report));
                        None
                    }
                });
            }
            Message::UnitRegistered(ref registered) => self.on_registered(registered)?,
            Message::UnitTakenOut(ref taken) => {
                let numbers = self.numbers.remove(&taken.unit).unwrap_or_default();
                self.receiver.remove(&numbers);
            }
            _ => {}
        }
        Ok(Some(Event::Message(message)))
    }

    fn on_registered(&mut self, registered: &UnitRegistered) -> Result<(), SessionError> {
        let Some(offer) = self.offered.get(&registered.unit) else {
            return Err(SessionError::Broken("a unit that was not offered"));
        };
        if offer.devices.len() != registered.device_numbers.len() {
            return Err(SessionError::Broken("not one number for each device"));
        }
        let old = self
            .numbers
            .insert(registered.unit.clone(), registered.device_numbers.clone());
        self.receiver.remove(&old.unwrap_or_default());
        for (device, number) in offer.devices.iter().zip(&registered.device_numbers) {
            let kind = device.kind.as_ref().map(|kind| kind.name.as_str());
            let package = kind
                .and_then(|kind| self.packages.get(kind))
                .ok_or(SessionError::Broken("a kind that the plugin does not know"))?;
            self.receiver
                .add(*number, &device.name, Arc::clone(package), registered.epoch);
        }
        Ok(())
    }
}

type Room = Result<mpsc::OwnedPermit<PluginToCore>, mpsc::error::SendError<()>>;

async fn take(
    outbox: &mpsc::Sender<PluginToCore>,
    incoming: &mut Incoming<CoreToPlugin>,
) -> (Room, Result<Option<CoreToPlugin>, ChannelError>) {
    let room = outbox.clone().reserve_owned().await;
    (room, incoming.receive().await)
}
