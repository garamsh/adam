//! A plugin's side of the two sockets: hello, heartbeat, halt, and the receiver's check of every
//! action and piece. The plugin calls [`Session::next`] in the loop that does its work.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_contract::core::v1alpha1::{KindVersion, UnconfirmedStop};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, DeviceOffer, HaltDone, HaltToCore, HaltToPlugin, Hello, PluginToCore, Pong,
    RegisterUnit, RequestHalt, UnitRegistered, Welcome, action_report::Report, core_to_plugin,
    halt_to_core, halt_to_plugin, plugin_to_core,
};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};

use crate::channel::{self, ChannelError, Ready, Receiver as Incoming, Sender};
use crate::frame;
use crate::receive::{Action, Cut, Piece, Receiver};

/// The name of the contract this release speaks.
pub const CONTRACT: &str = "adam.plugin.v1alpha1";

/// How long the core has for its answer to a hello.
const WELCOME_WITHIN: Duration = Duration::from_secs(30);
/// How long [`Session::close`] waits until the core has read what was sent.
const CLOSE_WITHIN: Duration = Duration::from_secs(1);
/// Most actions that one `HaltDone` names.
const MOST_UNCONFIRMED: usize = 64;
/// Most bytes of the reason for one of them.
const MOST_REASON: usize = 200;
/// Most messages that wait for the core to read them.
const QUEUE: usize = 256;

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

    /// A time that was told late is in the past, so the clock never goes back.
    fn hear(&mut self, told_ns: i64) {
        *self = Self::new(told_ns.max(self.now_ns()));
    }

    /// The time now.
    pub fn now_ns(&self) -> i64 {
        let since = i64::try_from(self.at.elapsed().as_nanos()).unwrap_or(i64::MAX);
        self.told_ns.saturating_add(since)
    }
}

/// The units as this side has told the core of them.
#[derive(Debug, Default)]
struct Units {
    /// The registrations that the core has not answered, oldest first.
    offered: HashMap<String, VecDeque<Offer>>,
    /// The numbers of the units that are registered.
    numbers: HashMap<String, Vec<u64>>,
    /// Numbers of withdrawn units that the receiver still takes for alive.
    dead: Vec<u64>,
    /// Sendings whose end was reported and that the receiver may still take for open.
    ended: Vec<(String, u32)>,
    /// How much of an output was reported to be applied, and the receiver has not heard yet.
    reached: HashMap<(String, u32), u64>,
}

#[derive(Debug)]
struct Offer {
    devices: Vec<DeviceOffer>,
    withdrawn: bool,
}

impl Units {
    fn sent(&mut self, message: &plugin_to_core::Message) {
        match message {
            plugin_to_core::Message::RegisterUnit(unit) => {
                let offers = self.offered.entry(unit.unit.clone()).or_default();
                offers.push_back(Offer {
                    devices: unit.devices.clone(),
                    withdrawn: false,
                });
            }
            plugin_to_core::Message::WithdrawUnit(unit) => {
                self.dead
                    .extend(self.numbers.remove(&unit.unit).unwrap_or_default());
                for offer in self.offered.entry(unit.unit.clone()).or_default() {
                    offer.withdrawn = true;
                }
            }
            plugin_to_core::Message::ActionReport(report) => {
                let key = (report.repeat_key.clone(), report.sending);
                match &report.report {
                    Some(Report::Ended(_) | Report::NotStarted(_)) => self.ended.push(key),
                    Some(Report::Reached(reached)) => {
                        self.reached.insert(key, reached.position);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn answered(&mut self, unit: &str) -> Option<Offer> {
        self.offered.get_mut(unit)?.pop_front()
    }
}

/// Sends to the core from anywhere in the plugin.
#[derive(Clone, Debug)]
pub struct Outbox {
    queue: mpsc::Sender<PluginToCore>,
    units: Arc<Mutex<Units>>,
}

impl Outbox {
    /// Sends one message. Waits while many wait before it, and fails when the core has read nothing
    /// for as long as makes it lost. No halt is seen in the meantime, so a plugin that sends much
    /// does it in another task than [`Session::next`].
    pub async fn send(&self, message: plugin_to_core::Message) -> Result<(), SessionError> {
        let message = PluginToCore {
            message: Some(message),
        };
        frame::check_length(&message).map_err(ChannelError::from)?;
        let room = self.queue.reserve().await;
        let room = room.map_err(|_| SessionError::CoreLost)?;
        // Held until the message is in the queue, so that the units are noted in the order sent.
        let mut units = self.units();
        if let Some(message) = &message.message {
            units.sent(message);
        }
        room.send(message);
        Ok(())
    }

    fn units(&self) -> MutexGuard<'_, Units> {
        self.units.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// What the core says.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Event {
    /// The body is halted. The plugin stops what its kind says and calls [`Session::halt_done`]. An
    /// [`Event::Cut`] for each output that flows came before.
    Halt {
        /// The new epoch.
        epoch: u64,
    },
    /// The holder of these devices is gone or another. Answered by [`Session::halt_done`] too. An
    /// [`Event::Cut`] for each of its outputs that has to stop came before.
    Release {
        /// Their numbers.
        device_numbers: Vec<u64>,
        /// The new epoch.
        epoch: u64,
        /// Another brain has them now.
        handed_over: bool,
    },
    /// An action that passed the receiver's check.
    Act(Action),
    /// A piece that passed it, after its action and in order.
    Piece(Piece),
    /// An output that flows takes no more pieces and stops now.
    Cut(Cut),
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
    /// Taken from the core and not looked at yet, with the room for its answer.
    pending: Option<Taken>,
    /// What one message said and [`Session::next`] has not returned yet.
    ready: VecDeque<Event>,
    closing: oneshot::Sender<()>,
    writer: JoinHandle<()>,
}

impl Session {
    /// Says hello and waits for the welcome, at most 30 s. `packages` are the kinds of `hello`.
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
        let welcome = timeout(WELCOME_WITHIN, greet(&mut sender, &mut incoming, hello));
        let welcome = welcome.await.map_err(|_| SessionError::CoreLost)??;
        // Written by a task of its own, so that a core that does not read holds up no reading here.
        let (queue, waiting) = mpsc::channel(QUEUE);
        let (closing, closed) = oneshot::channel();
        let writer = tokio::spawn(write(sender, waiting, closed, lost_after(&welcome)));
        Ok(Self {
            clock: Clock::new(welcome.now_ns),
            last_ping: Instant::now(),
            receiver: Receiver::new(welcome.run_id.clone()),
            welcome,
            incoming,
            outbox: Outbox {
                queue,
                units: Arc::default(),
            },
            halts,
            halt_out,
            packages: packages
                .into_iter()
                .map(|package| (package.version.name.clone(), Arc::new(package)))
                .collect(),
            pending: None,
            ready: VecDeque::new(),
            closing,
            writer,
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

    /// Sends what waits, for at most a second, and closes the sockets.
    pub async fn close(self) {
        drop(self.pending);
        // An error says that the writer has ended already.
        let _ = self.closing.send(());
        let _ = timeout(CLOSE_WITHIN, self.writer).await;
    }

    /// Registers a unit. The answer comes as an [`Event::Message`].
    pub async fn register(&self, unit: RegisterUnit) -> Result<(), SessionError> {
        self.outbox
            .send(plugin_to_core::Message::RegisterUnit(unit))
            .await
    }

    /// Every action of the devices has stopped.
    pub async fn halt_done(&mut self, epoch: u64) -> Result<(), SessionError> {
        self.halt_done_except(epoch, Vec::new()).await
    }

    /// As [`Session::halt_done`], except for the actions that are not confirmed to have stopped. A
    /// reason is cut to 200 bytes. The core stops a plugin that names an action it was not given.
    pub async fn halt_done_except(
        &mut self,
        epoch: u64,
        mut unconfirmed: Vec<UnconfirmedStop>,
    ) -> Result<(), SessionError> {
        let more_unconfirmed = unconfirmed.len() > MOST_UNCONFIRMED;
        unconfirmed.truncate(MOST_UNCONFIRMED);
        for stop in &mut unconfirmed {
            let end = stop.reason.floor_char_boundary(MOST_REASON);
            stop.reason.truncate(end);
        }
        self.on_halt_socket(halt_to_core::Message::HaltDone(HaltDone {
            epoch,
            unconfirmed,
            more_unconfirmed,
        }))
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
        let sent = timeout(lost_after(&self.welcome), self.halt_out.send(&message)).await;
        Ok(sent.map_err(|_| SessionError::CoreLost)??)
    }

    /// The next thing the core says, a halt before all else. Answers pings and the actions that do
    /// not pass the check by itself. A call that is dropped before it ends loses nothing.
    pub async fn next(&mut self) -> Result<Event, SessionError> {
        loop {
            if let Some(event) = self.ready.pop_front() {
                return Ok(event);
            }
            match self.halts.receive_ready()? {
                Ready::Message(halt) => {
                    if let Some(event) = self.on_halt(halt) {
                        return Ok(event);
                    }
                    continue;
                }
                Ready::Ended => return Err(SessionError::CoreLost),
                Ready::Nothing => {}
            }
            if let Some((message, room)) = self.pending.take() {
                if let Some(event) = self.on_message(message, room)? {
                    return Ok(event);
                }
                continue;
            }
            tokio::select! {
                biased;
                halt = self.halts.receive() => {
                    if let Some(event) = self.on_halt(halt?.ok_or(SessionError::CoreLost)?) {
                        return Ok(event);
                    }
                }
                // Kept, and not looked at yet, since a halt may have come in the meantime.
                taken = take(&self.outbox.queue, &mut self.incoming) => {
                    self.pending = Some(taken?);
                }
                () = tokio::time::sleep_until(self.last_ping + lost_after(&self.welcome)) => {
                    return Err(SessionError::CoreLost);
                }
            }
        }
    }

    fn on_halt(&mut self, message: HaltToPlugin) -> Option<Event> {
        match message.message? {
            halt_to_plugin::Message::Halt(halt) => {
                self.note_said();
                let cut = self.receiver.halt(halt.epoch);
                self.after(cut, Event::Halt { epoch: halt.epoch })
            }
            halt_to_plugin::Message::Release(release) => {
                self.note_said();
                let cut = self.receiver.release(&release);
                let event = Event::Release {
                    device_numbers: release.device_numbers,
                    epoch: release.epoch,
                    handed_over: release.handed_over,
                };
                self.after(cut, event)
            }
            // Of an action that has not come, or has ended, there is nothing to stop now.
            halt_to_plugin::Message::CutOff(cut) => {
                self.note_said();
                self.receiver
                    .cut_off(&cut.repeat_key, cut.sending)
                    .map(Event::Cut)
            }
        }
    }

    /// The first of these events. The others wait for their turn.
    fn after(&mut self, cut: Vec<Cut>, event: Event) -> Option<Event> {
        self.ready.extend(cut.into_iter().map(Event::Cut));
        self.ready.push_back(event);
        self.ready.pop_front()
    }

    /// Tells the receiver what the plugin said since: which units it withdrew, how far its outputs got
    /// and what has ended.
    fn note_said(&mut self) {
        let (dead, reached, ended) = {
            let mut units = self.outbox.units();
            (
                std::mem::take(&mut units.dead),
                std::mem::take(&mut units.reached),
                std::mem::take(&mut units.ended),
            )
        };
        self.receiver.remove(&dead);
        for ((repeat_key, sending), position) in reached {
            self.receiver.reached(&repeat_key, sending, position);
        }
        for (repeat_key, sending) in ended {
            self.receiver.ended(&repeat_key, sending);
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
                self.clock.hear(ping.now_ns);
                self.last_ping = Instant::now();
                answer(plugin_to_core::Message::Pong(Pong {
                    number: ping.number,
                }));
                return Ok(None);
            }
            Message::Act(act) => {
                self.note_said();
                return Ok(match self.receiver.check(&act, self.clock.now_ns()) {
                    Ok(action) => Some(Event::Act(action)),
                    Err(report) => {
                        answer(plugin_to_core::Message::ActionReport(*report));
                        None
                    }
                });
            }
            Message::TakePiece(take) => {
                self.note_said();
                return Ok(self.receiver.check_piece(&take).map(|looked| match looked {
                    Ok(piece) => Event::Piece(piece),
                    Err(cut) => Event::Cut(cut),
                }));
            }
            // The connection stops the output as it stops any action.
            Message::CancelSending(ref cancel) => {
                self.receiver.cancelled(&cancel.repeat_key, cancel.sending);
            }
            Message::ForgetActions(ref forget) => self.receiver.forget(&forget.repeat_keys),
            Message::EraseActions(ref erase) => {
                self.note_said();
                let cut = self.receiver.erase(&erase.key_prefix);
                return Ok(self.after(cut, Event::Message(message)));
            }
            Message::UnitRegistered(ref registered) => self.on_registered(registered)?,
            Message::UnitTakenOut(ref taken) => {
                let numbers = self.outbox.units().numbers.remove(&taken.unit);
                self.receiver.remove(&numbers.unwrap_or_default());
            }
            Message::UnitRefused(ref refused) => {
                self.outbox.units().answered(&refused.unit);
            }
            _ => {}
        }
        Ok(Some(Event::Message(message)))
    }

    fn on_registered(&mut self, registered: &UnitRegistered) -> Result<(), SessionError> {
        let mut units = self.outbox.units();
        let offer = units
            .answered(&registered.unit)
            .ok_or(SessionError::Broken("a unit that was not offered"))?;
        if offer.devices.len() != registered.device_numbers.len() {
            return Err(SessionError::Broken("not one number for each device"));
        }
        let unit = registered.unit.clone();
        let old = units.numbers.remove(&unit).unwrap_or_default();
        self.receiver.remove(&old);
        if offer.withdrawn {
            return Ok(());
        }
        units
            .numbers
            .insert(unit, registered.device_numbers.clone());
        drop(units);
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

type Taken = (CoreToPlugin, mpsc::OwnedPermit<PluginToCore>);

/// Room for the answer first, so that a call dropped here has not taken a message.
async fn take(
    queue: &mpsc::Sender<PluginToCore>,
    incoming: &mut Incoming<CoreToPlugin>,
) -> Result<Taken, SessionError> {
    let room = queue.clone().reserve_owned().await;
    let room = room.map_err(|_| SessionError::CoreLost)?;
    let message = incoming.receive().await?.ok_or(SessionError::CoreLost)?;
    Ok((message, room))
}

fn lost_after(welcome: &Welcome) -> Duration {
    Duration::from_millis(welcome.lost_after_ms.into())
}

async fn greet(
    sender: &mut Sender<PluginToCore>,
    incoming: &mut Incoming<CoreToPlugin>,
    hello: Hello,
) -> Result<Welcome, SessionError> {
    let message = Some(plugin_to_core::Message::Hello(hello));
    sender.send(&PluginToCore { message }).await?;
    let first = incoming.receive().await?.ok_or(SessionError::CoreLost)?;
    match first.message {
        Some(core_to_plugin::Message::Welcome(welcome)) => Ok(welcome),
        Some(core_to_plugin::Message::HelloRefused(refused)) => {
            Err(SessionError::Refused(refused.reason))
        }
        _ => Err(SessionError::Broken("the first message is not a welcome")),
    }
}

/// Writes the queue until it is closed or the core is lost. Who waits for room then hears of it.
async fn write(
    mut sender: Sender<PluginToCore>,
    mut queue: mpsc::Receiver<PluginToCore>,
    mut closing: oneshot::Receiver<()>,
    lost_after: Duration,
) {
    let mut closed = false;
    loop {
        tokio::select! {
            biased;
            _ = &mut closing, if !closed => {
                queue.close();
                closed = true;
            }
            message = queue.recv() => {
                let Some(message) = message else { return };
                if !matches!(timeout(lost_after, sender.send(&message)).await, Ok(Ok(()))) {
                    return;
                }
            }
        }
    }
}
