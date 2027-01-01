//! A core with a launcher, plugins and a host that are played by hand.

use std::collections::BTreeMap;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::{
    Brain as SpecBrain, ConfigureRequest, Connection, Event, GetStatusRequest, HaltRequest, Plugin,
    ReadEventsRequest, ResumeRequest, Route, Spec, Status, plugin::Role as SpecRole,
    read_events_response,
};
use adam_contract::command::v1alpha1::Start;
use adam_contract::core::v1alpha1::{
    ActionContent, BrainActivity, Device, End, Identity, KindVersion, ProcessEnd, process_end::How,
};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{
    CoreToLauncher, LauncherToCore, Listing, PluginEnded, PluginStarted, RunningPlugin,
    StartPlugin, UnitChecked, core_to_launcher::Request, launcher_to_core,
};
use adam_contract::plugin::v1alpha1::{
    Act, ActionReport, AskAction, AskOpen, BrainReport, CoreToPlugin, DeviceOffer, HaltDone,
    HaltToCore, HaltToPlugin, Hello, Input, OpenAnswer, OpenSending, PluginToCore, Pong, Reach,
    Refusal, RegisterUnit, Role, SendAction, StatePart, StateRefusal, StateWrite, UnitRefusal,
    action_report::Report, action_state::State, core_to_plugin::Message as FromCore, halt_to_core,
    halt_to_plugin, open_answer::Answer, plugin_to_core::Message as ToCore, state_write,
};
use adam_contract::text::v1alpha1::Cause;
use adam_sdk::channel;
use adam_sdk::descriptors::{self, Reader};
use adam_sdk::session::CONTRACT;
use hyper_util::rt::TokioIo;
use prost::Message;
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::sync::{Notify, mpsc};
use tonic::transport::{Channel, Endpoint, Uri};

use crate::fake::launcher::listen;
use crate::outside;
use crate::suite::mail::Mail;
use crate::suite::place::{TempFolder, connect, spawn, this_program};
use crate::suite::{Failure, Outcome, Subject, ensure};

/// The brain of the spec.
pub const BRAIN: &str = "mind";
/// Its connection.
pub const DESK: &str = "desk";
/// The device of the connection.
pub const COMMAND: &str = "desk.command";
/// The package of a kind that is not a common one.
pub const ARM: &[u8] = include_bytes!("../../../../pkg/sdk/receive/testdata/arm.binpb");

/// A plugin that the core started, played by the suite.
#[derive(Clone)]
pub struct Side {
    /// Its name in the spec.
    pub name: String,
    /// Which start of it.
    pub instance: String,
    /// What came on the main socket, but for the pings.
    pub mail: Mail<CoreToPlugin>,
    /// What came on the halt socket.
    pub halts: Mail<HaltToPlugin>,
    /// The memory of the pools that a brain was told of, by their numbers.
    pub pools: Arc<Mutex<BTreeMap<u64, OwnedFd>>>,
    /// `None` says that nothing more comes.
    out: mpsc::UnboundedSender<Option<(PluginToCore, Option<OwnedFd>)>>,
    halt_out: mpsc::UnboundedSender<HaltToCore>,
    sockets: Arc<[std::os::unix::net::UnixStream; 2]>,
    /// It answers a halt.
    pub answers: Arc<Mutex<bool>>,
    /// Added to the number of each ping that it answers.
    pub pongs: Arc<Mutex<u64>>,
    /// Taken from the epoch of each halt that it answers.
    pub behind: Arc<Mutex<u64>>,
}

fn shut(sockets: &[std::os::unix::net::UnixStream; 2]) {
    for socket in sockets {
        let _ = socket.shutdown(std::net::Shutdown::Write);
    }
}

impl Side {
    /// Takes what came with a StartPlugin.
    pub fn new(start: &StartPlugin, files: Vec<OwnedFd>) -> Result<Self, Failure> {
        let [main, halt] = <[OwnedFd; 2]>::try_from(files)
            .map_err(|_| Failure("StartPlugin came without two sockets".to_owned()))?;
        Self::on(&start.plugin, &start.instance, main.into(), halt.into())
    }

    /// Plays a connection on these sockets.
    pub fn on(
        name: &str,
        instance: &str,
        main: std::os::unix::net::UnixStream,
        halt: std::os::unix::net::UnixStream,
    ) -> Result<Self, Failure> {
        main.set_nonblocking(true)?;
        halt.set_nonblocking(true)?;
        let sockets = Arc::new([main.try_clone()?, halt.try_clone()?]);
        let (mut sender, mut receiver) =
            channel::channel::<PluginToCore, CoreToPlugin>(UnixStream::from_std(main)?);
        let (mut halt_sender, mut halt_receiver) =
            channel::channel::<HaltToCore, HaltToPlugin>(UnixStream::from_std(halt)?);
        let (out, mut queue) = mpsc::unbounded_channel::<Option<(PluginToCore, Option<OwnedFd>)>>();
        let ends = Arc::clone(&sockets);
        tokio::spawn(async move {
            while let Some(next) = queue.recv().await {
                let Some((message, file)) = next else {
                    return shut(&ends);
                };
                let sent = match file {
                    Some(file) => sender.send_with(&message, file.as_fd()).await,
                    None => sender.send(&message).await,
                };
                if sent.is_err() {
                    return;
                }
            }
        });
        let (halt_out, mut halt_queue) = mpsc::unbounded_channel::<HaltToCore>();
        tokio::spawn(async move {
            while let Some(message) = halt_queue.recv().await {
                if halt_sender.send(&message).await.is_err() {
                    return;
                }
            }
        });
        let side = Self {
            name: name.to_owned(),
            instance: instance.to_owned(),
            mail: Mail::default(),
            halts: Mail::default(),
            pools: Arc::default(),
            out,
            halt_out,
            sockets,
            answers: Arc::new(Mutex::new(true)),
            pongs: Arc::default(),
            behind: Arc::default(),
        };
        let into = side.clone();
        tokio::spawn(async move {
            while let Ok(Some(message)) = receiver.receive().await {
                if let Some(FromCore::PoolOpened(opened)) = &message.message
                    && let Some(file) = receiver.claim()
                {
                    let mut pools = into.pools.lock().unwrap_or_else(PoisonError::into_inner);
                    pools.insert(opened.pool, file);
                }
                match message.message {
                    Some(FromCore::Ping(ping)) => into.tell(ToCore::Pong(Pong {
                        number: ping.number
                            + *into.pongs.lock().unwrap_or_else(PoisonError::into_inner),
                    })),
                    _ => into.mail.put(message),
                }
            }
        });
        let into = side.clone();
        tokio::spawn(async move {
            while let Ok(Some(message)) = halt_receiver.receive().await {
                let epoch = match &message.message {
                    Some(halt_to_plugin::Message::Halt(halt)) => Some(halt.epoch),
                    Some(halt_to_plugin::Message::Release(release)) => Some(release.epoch),
                    // It is about one output, and has no answer.
                    Some(halt_to_plugin::Message::CutOff(_)) | None => None,
                };
                into.halts.put(message);
                let answers = *into.answers.lock().unwrap_or_else(PoisonError::into_inner);
                let behind = *into.behind.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(epoch) = epoch.filter(|_| answers) {
                    let epoch = epoch.saturating_sub(behind);
                    let done = HaltToCore {
                        message: Some(halt_to_core::Message::HaltDone(HaltDone {
                            epoch,
                            ..HaltDone::default()
                        })),
                    };
                    into.tell_halt(done);
                }
            }
        });
        Ok(side)
    }

    /// Sends on the main socket.
    pub fn tell(&self, message: ToCore) {
        self.tell_with(message, None);
    }

    /// The same with an open file.
    pub fn tell_with(&self, message: ToCore, file: Option<OwnedFd>) {
        let message = PluginToCore {
            message: Some(message),
        };
        let _ = self.out.send(Some((message, file)));
    }

    /// From now on the check answers a Halt and a Release itself.
    pub fn holds_its_answers(&self) {
        *self.answers.lock().unwrap_or_else(PoisonError::into_inner) = false;
    }

    /// Sends on the halt socket.
    pub fn tell_halt(&self, message: HaltToCore) {
        let _ = self.halt_out.send(message);
    }

    /// The first message that `pick` takes, once it is there.
    pub async fn hears<T>(
        &self,
        what: &str,
        mut pick: impl FnMut(&FromCore) -> Option<T>,
    ) -> Result<T, Failure> {
        self.mail
            .wait(what, |message| pick(message.message.as_ref()?))
            .await
    }

    /// Ends what the plugin says on both sockets, as a plugin that dies. What the core says to it is
    /// still taken: it may write its last words, such as a HelloRefused, after it has asked for the
    /// end.
    pub fn hang_up(&self) {
        shut(&self.sockets);
    }

    /// The same, after what was said before.
    pub fn takes_leave(&self) {
        let _ = self.out.send(None);
    }

    /// Says hello and gives the id of the run.
    pub async fn greet(&self, role: Role, kinds: Vec<KindVersion>) -> Result<String, Failure> {
        self.tell(ToCore::Hello(Hello {
            contract: CONTRACT.to_owned(),
            program: "suite".to_owned(),
            version: "0".to_owned(),
            role: role.into(),
            kinds,
            features: Vec::new(),
        }));
        self.hears("a welcome", |message| match message {
            FromCore::Welcome(welcome) => Some(welcome.run_id.clone()),
            _ => None,
        })
        .await
    }

    // As a connection.

    /// Registers the unit `desk` with these devices.
    pub fn offer(&self, devices: Vec<DeviceOffer>, mark: &str) {
        self.offer_as(DESK, devices, mark);
    }

    /// Registers a unit of this name.
    pub fn offer_as(&self, unit: &str, devices: Vec<DeviceOffer>, mark: &str) {
        self.tell(ToCore::RegisterUnit(RegisterUnit {
            unit: unit.to_owned(),
            identity: Some(Identity {
                own: String::new(),
                mark: mark.to_owned().into(),
            }),
            devices,
            reach: Reach::InBox.into(),
        }));
    }

    /// The numbers of the devices, or why there are none.
    pub async fn registered(&self) -> Result<Result<Vec<u64>, UnitRefusal>, Failure> {
        self.hears("an answer to the registration", |message| match message {
            FromCore::UnitRegistered(registered) => Some(Ok(registered.device_numbers.clone())),
            FromCore::UnitRefused(refused) => Some(Err(refused.refusal())),
            _ => None,
        })
        .await
    }

    /// What the core asks after the registration.
    pub async fn asked(&self) -> Result<Vec<OpenSending>, Failure> {
        self.hears("an AskOpen", |message| match message {
            FromCore::AskOpen(AskOpen { sendings, .. }) => Some(sendings.clone()),
            _ => None,
        })
        .await
    }

    /// The next action that came.
    pub async fn act(&self) -> Result<Act, Failure> {
        self.hears("an Act", |message| match message {
            FromCore::Act(act) => Some(act.clone()),
            _ => None,
        })
        .await
    }

    /// Reports of a sending.
    pub fn report(&self, key: &str, sending: u32, report: Report) {
        self.tell(ToCore::ActionReport(ActionReport {
            repeat_key: key.to_owned(),
            sending,
            report: Some(report),
        }));
    }

    /// Answers what the core asked of a sending.
    pub fn answer(&self, key: &str, sending: u32, answer: Answer) {
        self.tell(ToCore::OpenAnswer(OpenAnswer {
            repeat_key: key.to_owned(),
            sending,
            answer: Some(answer),
        }));
    }

    /// A CancelSending for this key. Says whether it is for a halt.
    pub async fn stop_of(&self, key: &str) -> Result<bool, Failure> {
        self.hears(
            &format!("a CancelSending of {key}"),
            |message| match message {
                FromCore::CancelSending(cancel) if cancel.repeat_key == key => Some(cancel.halt),
                _ => None,
            },
        )
        .await
    }
}

/// A brain that has caught up.
pub struct Mind {
    /// Its sockets.
    pub side: Side,
    /// The run it is in.
    pub run_id: String,
    /// The start of its keys.
    pub prefix: String,
    /// The number of its next record.
    pub next_record: u64,
    /// The records that the core gave back.
    pub records: Vec<(u64, Vec<u8>)>,
    /// The snapshot that the core gave back.
    pub snapshot: Option<(u64, Vec<u8>)>,
    /// The inputs that came before it had caught up.
    pub inputs: Vec<Input>,
}

impl Mind {
    /// A key of this brain.
    pub fn key(&self, rest: &str) -> String {
        format!("{}{rest}", self.prefix)
    }

    /// A device as the newest list has it, once it can be used.
    pub async fn device(&self, name: &str) -> Result<Device, Failure> {
        self.side
            .hears(&format!("the device {name}"), |message| match message {
                FromCore::DeviceList(list) => list
                    .devices
                    .iter()
                    .find(|device| device.name == name && device.reachable)
                    .cloned(),
                _ => None,
            })
            .await
    }

    /// The device that has the name of this one after it.
    pub async fn device_after(&self, before: &Device) -> Result<Device, Failure> {
        self.side
            .hears(&format!("another {}", before.name), |message| {
                let FromCore::DeviceList(list) = message else {
                    return None;
                };
                let mut devices = list.devices.iter();
                devices
                    .find(|now| {
                        now.name == before.name && now.number > before.number && now.reachable
                    })
                    .cloned()
            })
            .await
    }

    /// An action that starts this script.
    pub fn action(&self, device: &Device, key: &str, script: &str) -> SendAction {
        let arguments = Start {
            script: script.to_owned(),
            ..Start::default()
        };
        self.action_of(device, key, "start", &arguments)
    }

    /// An action of any type.
    pub fn action_of(
        &self,
        device: &Device,
        key: &str,
        action: &str,
        arguments: &impl Message,
    ) -> SendAction {
        let content = ActionContent {
            device: device.name.clone(),
            r#type: action.to_owned(),
            arguments: arguments.encode_to_vec().into(),
            observation: 0,
        };
        SendAction {
            content: content.encode_to_vec().into(),
            run_id: self.run_id.clone(),
            device_number: device.number,
            epoch: device.epoch,
            valid_for_ms: 60_000,
            repeat_key: key.to_owned(),
        }
    }

    /// Sends it, and gives the number of the sending or the refusal.
    pub async fn send(&self, send: SendAction) -> Result<Result<u32, Refusal>, Failure> {
        let key = send.repeat_key.clone();
        self.side.tell(ToCore::SendAction(send));
        self.side
            .hears("an answer to an action", |message| match message {
                FromCore::ActionAccepted(accepted) if accepted.repeat_key == key => {
                    Some(Ok(accepted.sending))
                }
                FromCore::ActionRefused(refused) if refused.repeat_key == key => {
                    Some(Err(refused.refusal()))
                }
                _ => None,
            })
            .await
    }

    /// Sends it, and gives the number of the sending.
    pub async fn sends(&self, send: SendAction) -> Result<u32, Failure> {
        self.send(send)
            .await?
            .map_err(|refusal| Failure(format!("the action was refused: {refusal:?}")))
    }

    /// The end of an action.
    pub async fn end_of(&self, key: &str) -> Result<End, Failure> {
        self.side
            .hears(&format!("the end of {key}"), |message| match message {
                FromCore::ActionEnd(end) if end.repeat_key == key => end.end.clone(),
                _ => None,
            })
            .await
    }

    /// Asks for the state of an action.
    pub async fn state_of(&self, key: &str) -> Result<State, Failure> {
        self.side.tell(ToCore::AskAction(AskAction {
            repeat_key: key.to_owned(),
            output_from: 0,
        }));
        self.told_state(key, |_| true).await
    }

    /// Asks what became of a key and waits until that is known: a report of its connection comes over
    /// another stream than the question, so it may come after it.
    pub async fn known_state_of(&self, key: &str) -> Result<State, Failure> {
        match self.state_of(key).await? {
            State::NotKnownYet(_) => {
                self.told_state(key, |state| !matches!(state, State::NotKnownYet(_)))
                    .await
            }
            known => Ok(known),
        }
    }

    /// A state that the brain is told and `pick` takes.
    pub async fn told_state(
        &self,
        key: &str,
        pick: impl Fn(&State) -> bool,
    ) -> Result<State, Failure> {
        self.side
            .hears(&format!("the state of {key}"), |message| match message {
                FromCore::ActionState(state) if state.repeat_key == key => {
                    state.state.clone().filter(|state| pick(state))
                }
                _ => None,
            })
            .await
    }

    /// The next input.
    pub async fn input(&self, what: &str) -> Result<Input, Failure> {
        self.side
            .hears(what, |message| match message {
                FromCore::Input(input) => Some(input.clone()),
                _ => None,
            })
            .await
    }

    /// Writes the next record, and gives the refusal if there is one.
    pub async fn write(
        &mut self,
        content: &str,
        inputs: &[u64],
        keys: &[&str],
    ) -> Result<Result<(), StateRefusal>, Failure> {
        self.side.tell(ToCore::StateWrite(StateWrite {
            what: Some(state_write::What::Record(self.next_record)),
            part: Some(StatePart {
                data: content.to_owned().into(),
                last: true,
            }),
            held_inputs: inputs.to_vec(),
            settled_keys: keys.iter().map(|&key| key.to_owned()).collect(),
        }));
        let answer = self
            .side
            .hears("an answer to a write", |message| match message {
                FromCore::StateStored(_) => Some(Ok(())),
                FromCore::StateRefused(refused) => Some(Err(refused.refusal())),
                _ => None,
            })
            .await?;
        if answer.is_ok() {
            self.next_record += 1;
        }
        Ok(answer)
    }

    /// Says what the brain does.
    pub fn reports(&self, activity: BrainActivity) {
        self.side.tell(ToCore::BrainReport(BrainReport {
            activity: activity.into(),
            ..BrainReport::default()
        }));
    }

    /// Says that the brain waits for its model, and why.
    pub fn reports_waiting(&self, cause: Cause) {
        self.side.tell(ToCore::BrainReport(BrainReport {
            activity: BrainActivity::WaitingForModel.into(),
            cause: cause.into(),
            ..BrainReport::default()
        }));
    }

    /// Says that the brain needs a person, and whether it holds no work.
    pub fn reports_stuck(&self, no_work: bool) {
        self.side.tell(ToCore::BrainReport(BrainReport {
            activity: BrainActivity::Stuck.into(),
            no_work,
            ..BrainReport::default()
        }));
    }
}

type Table = Arc<Mutex<BTreeMap<String, Side>>>;

/// A core with the suite around it.
pub struct Place {
    /// Its folder.
    pub folder: TempFolder,
    subject: Subject,
    process: Option<Child>,
    /// A core was killed here, so an event may be missing.
    killed: bool,
    starts: Mail<Side>,
    /// What the core asked of the launcher.
    pub asked: Mail<Request>,
    running: Table,
    /// The plugins that died, for the launcher to tell.
    pub ends: Mail<PluginEnded>,
    /// The launcher allows a unit.
    pub allows: Arc<Mutex<bool>>,
    /// The launcher dies in place of its next answer about a unit.
    pub dies: Arc<Mutex<bool>>,
    /// The launcher gives the lock with its yes for a unit outside a box.
    pub lends: Arc<Mutex<bool>>,
    /// Ends the connection of the launcher.
    pub cut: Arc<Notify>,
    /// The core has connected to the launcher (`true`), or that connection is over.
    links: Mail<bool>,
    /// The common kinds, by name.
    pub kinds: BTreeMap<String, KindVersion>,
}

fn sent(id: u64, message: launcher_to_core::Message) -> LauncherToCore {
    LauncherToCore {
        id,
        message: Some(message),
    }
}

/// How the launcher tells that it was killed.
pub fn killed(plugin: String, instance: String) -> PluginEnded {
    PluginEnded {
        plugin,
        instance,
        end: Some(ProcessEnd {
            how: Some(How::Signal(9)),
        }),
    }
}

/// Plays the launcher on one connection of the core.
async fn launch(
    socket: UnixStream,
    outside: &Path,
    (starts, asked): (&Mail<Side>, &Mail<Request>),
    running: Table,
    ends: &Mail<PluginEnded>,
    [allows, dies, lends]: [&Mutex<bool>; 3],
    cut: &Notify,
) -> Outcome {
    let mut reader = Reader::default();
    loop {
        let request = tokio::select! {
            request = reader.receive::<CoreToLauncher>(&socket) => request?,
            end = ends.next() => {
                let end = launcher_to_core::Message::PluginEnded(end);
                descriptors::send(&socket, &sent(0, end), &[]).await?;
                continue;
            }
            () = cut.notified() => return Ok(()),
        };
        let Some((request, files)) = request else {
            return Ok(());
        };
        let id = request.id;
        let Some(request) = request.request else {
            continue;
        };
        asked.put(request.clone());
        let table = || running.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = match request {
            Request::StartPlugin(start) => {
                let side = Side::new(&start, files)?;
                table().insert(start.plugin.clone(), side.clone());
                let started = launcher_to_core::Message::PluginStarted(PluginStarted {
                    plugin: start.plugin,
                    instance: start.instance,
                });
                descriptors::send(&socket, &sent(id, started), &[]).await?;
                starts.put(side);
                continue;
            }
            Request::EndPlugin(end) => {
                if let Some(side) = table().remove(&end.plugin) {
                    side.hang_up();
                }
                launcher_to_core::Message::PluginEnded(killed(end.plugin, end.instance))
            }
            Request::List(_) => launcher_to_core::Message::Listing(Listing {
                plugins: table()
                    .values()
                    .map(|side| RunningPlugin {
                        plugin: side.name.clone(),
                        instance: side.instance.clone(),
                    })
                    .collect(),
            }),
            Request::CheckUnit(check) => {
                if std::mem::take(&mut *dies.lock().unwrap_or_else(PoisonError::into_inner)) {
                    return Ok(());
                }
                let allowed = *allows.lock().unwrap_or_else(PoisonError::into_inner);
                let reason = if allowed {
                    ""
                } else {
                    "a brain here holds a key"
                };
                let answer = launcher_to_core::Message::UnitChecked(UnitChecked {
                    allowed,
                    reason: reason.to_owned(),
                });
                let lends = *lends.lock().unwrap_or_else(PoisonError::into_inner);
                let lock = (allowed && lends && check.reach() == Reach::ThisMachine)
                    .then(|| outside::lend(outside))
                    .transpose()?;
                let lock = lock.as_ref().map(AsFd::as_fd);
                descriptors::send(&socket, &sent(id, answer), lock.as_slice()).await?;
                continue;
            }
        };
        descriptors::send(&socket, &sent(id, answer), &[]).await?;
    }
}

/// A caller of the Body contract, once a core serves it in this folder.
pub async fn host_of(body: &Path) -> Result<BodyServiceClient<Channel>, Failure> {
    let path = body.join("body.sock");
    connect(&path).await?;
    let channel = Endpoint::try_from("http://body")?
        .connect_with_connector(tower::service_fn(move |_: Uri| {
            let path = path.clone();
            async move { Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(path).await?)) }
        }))
        .await?;
    Ok(BodyServiceClient::new(channel))
}

impl Place {
    /// A core without a spec.
    pub async fn bare(subject: Subject) -> Result<Self, Failure> {
        let folder = TempFolder::new()?;
        let listener = listen(&folder.body().join("launcher.sock"))?;
        let mut place = Self {
            folder,
            subject,
            process: None,
            killed: false,
            starts: Mail::default(),
            asked: Mail::default(),
            running: Table::default(),
            ends: Mail::default(),
            allows: Arc::new(Mutex::new(true)),
            dies: Arc::default(),
            lends: Arc::new(Mutex::new(true)),
            cut: Arc::default(),
            links: Mail::default(),
            kinds: Package::common()?
                .into_iter()
                .map(|package| (package.version.name.clone(), package.version))
                .collect(),
        };
        let (starts, asked) = (place.starts.clone(), place.asked.clone());
        let running = Arc::clone(&place.running);
        let (ends, links) = (place.ends.clone(), place.links.clone());
        let (allows, cut) = (Arc::clone(&place.allows), Arc::clone(&place.cut));
        let (dies, lends) = (Arc::clone(&place.dies), Arc::clone(&place.lends));
        let outside = place.outside();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                links.put(true);
                // What the core asks wrongly shows as no answer.
                let _ = launch(
                    socket,
                    &outside,
                    (&starts, &asked),
                    Arc::clone(&running),
                    &ends,
                    [&allows, &dies, &lends],
                    &cut,
                )
                .await;
                links.put(false);
            }
        });
        place.run().await?;
        Ok(place)
    }

    /// The lock of the units that act on the machine outside a box.
    pub fn outside(&self) -> PathBuf {
        self.folder.path().join("outside")
    }

    /// Starts the core.
    pub async fn run(&mut self) -> Outcome {
        let mut arguments = self.subject.arguments.clone();
        let body = self.folder.body();
        arguments.extend(["--dir".to_owned(), body.to_string_lossy().into_owned()]);
        let log = body.join("core.log");
        self.process = Some(spawn(&self.subject.program, &arguments, &log, Vec::new())?);
        self.link(true).await
    }

    /// Waits until the core has a connection to the launcher, or has none.
    pub async fn link(&self, there: bool) -> Outcome {
        self.links
            .wait(
                "a change of the core's connection to the launcher",
                |link| (*link == there).then_some(()),
            )
            .await
    }

    /// Kills the core and starts it again.
    pub async fn restart(&mut self) -> Outcome {
        if let Some(mut process) = self.process.take() {
            process.kill().await?;
            self.killed = true;
        }
        self.link(false).await?;
        // All that belongs to the core of before is over.
        while self.starts.take(|_| Some(())).is_some() {}
        self.table().clear();
        self.run().await
    }

    /// The plugins that run.
    pub fn table(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Side>> {
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The core with a brain and a connection.
    pub async fn new(subject: Subject) -> Result<Self, Failure> {
        let place = Self::bare(subject).await?;
        let spec = place.spec()?;
        place.configures(&spec).await?;
        Ok(place)
    }

    /// A caller of the Body contract.
    pub async fn host(&self) -> Result<BodyServiceClient<Channel>, Failure> {
        host_of(&self.folder.body()).await
    }

    /// A brain, a connection and the route between them.
    pub fn spec(&self) -> Result<Spec, Failure> {
        let program = Some(this_program(&["suite"])?);
        Ok(Spec {
            name: "suite".to_owned(),
            plugins: vec![
                Plugin {
                    name: BRAIN.to_owned(),
                    program: program.clone(),
                    role: Some(SpecRole::Brain(SpecBrain::default())),
                    ..Plugin::default()
                },
                Plugin {
                    name: DESK.to_owned(),
                    program,
                    role: Some(SpecRole::Connection(Connection {
                        away_limit_ms: 60_000,
                        ..Connection::default()
                    })),
                    ..Plugin::default()
                },
            ],
            routes: vec![Route {
                connection: DESK.to_owned(),
                brain: BRAIN.to_owned(),
                ..Route::default()
            }],
            ..Spec::default()
        })
    }

    /// Configures the body with these bytes.
    pub async fn configure(&self, spec: Vec<u8>, replaces: u64) -> Result<u64, tonic::Status> {
        let mut host = self
            .host()
            .await
            .map_err(|Failure(problem)| tonic::Status::aborted(problem))?;
        let request = ConfigureRequest {
            spec: spec.into(),
            replaces,
        };
        Ok(host.configure(request).await?.into_inner().revision)
    }

    /// Configures the body, which has to work.
    pub async fn configures(&self, spec: &Spec) -> Result<u64, Failure> {
        Ok(self.configure(spec.encode_to_vec(), 0).await?)
    }

    /// What the body says of itself.
    pub async fn status(&self) -> Result<Status, Failure> {
        let answer = self.host().await?.get_status(GetStatusRequest {}).await?;
        Ok(answer.into_inner().status.unwrap_or_default())
    }

    /// Waits until the body is idle.
    pub async fn becomes_idle(&self) -> Outcome {
        let waited = tokio::time::timeout(crate::suite::mail::SOON, async {
            while !self.status().await?.idle {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Ok(())
        });
        match waited.await {
            Ok(result) => result,
            Err(_) => Err(Failure(format!(
                "the body is not idle: {:?}",
                self.status().await?
            ))),
        }
    }

    /// Waits until this device cannot be reached.
    pub async fn gone(&self, name: &str) -> Outcome {
        let waited = tokio::time::timeout(crate::suite::mail::SOON, async {
            loop {
                let units = self.status().await?.units;
                let mut devices = units.iter().flat_map(|unit| &unit.devices);
                if !devices.any(|device| device.name == name && device.reachable) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });
        waited
            .await
            .map_err(|_| Failure(format!("{name} is still there")))?
    }

    /// A start of this plugin.
    pub async fn side(&self, name: &str) -> Result<Side, Failure> {
        self.starts
            .wait(&format!("a start of {name}"), |side| {
                (side.name == name).then(|| side.clone())
            })
            .await
    }

    /// The device `desk.command`.
    pub fn command(&self) -> Vec<DeviceOffer> {
        let kind = self.kinds.get("adam.garam.sh/command/v1alpha1").cloned();
        vec![DeviceOffer {
            name: COMMAND.to_owned(),
            kind,
            ..DeviceOffer::default()
        }]
    }

    /// The connection, registered, with what it is asked.
    pub async fn desk(&self) -> Result<(Side, Vec<OpenSending>), Failure> {
        self.desk_with("the-mark-of-the-desk").await
    }

    /// The same with another mark.
    pub async fn desk_with(&self, mark: &str) -> Result<(Side, Vec<OpenSending>), Failure> {
        let side = self.side(DESK).await?;
        side.greet(Role::Connection, self.kinds.values().cloned().collect())
            .await?;
        side.offer(self.command(), mark);
        side.registered()
            .await?
            .map_err(|refusal| Failure(format!("the unit was refused: {refusal:?}")))?;
        let asked = side.asked().await?;
        Ok((side, asked))
    }

    /// The brain, caught up.
    pub async fn mind(&self) -> Result<Mind, Failure> {
        self.mind_of(BRAIN).await
    }

    /// The brain of this name, caught up.
    pub async fn mind_of(&self, name: &str) -> Result<Mind, Failure> {
        let side = self.side(name).await?;
        let mut kinds: Vec<_> = self.kinds.values().cloned().collect();
        kinds.push(Package::parse(ARM)?.version);
        let run_id = side.greet(Role::Brain, kinds).await?;
        side.hears("a CaughtUp", |message| {
            matches!(message, FromCore::CaughtUp(_)).then_some(())
        })
        .await?;
        let start = side
            .hears("a BrainStart", |message| match message {
                FromCore::BrainStart(start) => Some(start.clone()),
                _ => None,
            })
            .await?;
        ensure(
            !start.key_prefix.is_empty() && start.key_prefix.len() <= 32,
            "the prefix of the keys is empty or leaves no room",
        )?;
        let mut mind = Mind {
            run_id,
            prefix: start.key_prefix,
            next_record: start.next_record,
            records: Vec::new(),
            snapshot: None,
            inputs: Vec::new(),
            side,
        };
        // All that belongs to the start came before CaughtUp.
        while let Some(message) = mind.side.mail.take(|message| match &message.message {
            Some(
                message @ (FromCore::StateRecord(_)
                | FromCore::StateSnapshot(_)
                | FromCore::Input(_)),
            ) => Some(message.clone()),
            _ => None,
        }) {
            match message {
                FromCore::StateRecord(record) => mind
                    .records
                    .push((record.number, record.part.unwrap_or_default().data.to_vec())),
                FromCore::StateSnapshot(snapshot) => {
                    let part = snapshot.part.unwrap_or_default();
                    mind.snapshot = Some((snapshot.last_record, part.data.to_vec()));
                }
                FromCore::Input(input) => mind.inputs.push(input),
                _ => {}
            }
        }
        Ok(mind)
    }

    /// A brain that has sent a command, and the connection that got it.
    pub async fn sent(&self) -> Result<(Mind, Side, String), Failure> {
        self.sent_with("the-mark-of-the-desk").await
    }

    /// The same, with a connection of this mark.
    pub async fn sent_with(&self, mark: &str) -> Result<(Mind, Side, String), Failure> {
        let (desk, _) = self.desk_with(mark).await?;
        let mind = self.mind().await?;
        let device = mind.device(COMMAND).await?;
        let key = mind.key("a");
        mind.sends(mind.action(&device, &key, "true")).await?;
        desk.act().await?;
        Ok((mind, desk, key))
    }

    /// Halts the body and gives the number of the halt.
    pub async fn halt(&self) -> Result<u64, Failure> {
        let answer = self.host().await?.halt(HaltRequest::default()).await?;
        Ok(answer.into_inner().number)
    }

    /// Ends a halt and says whether the body is still halted.
    pub async fn resume(&self, number: u64) -> Result<bool, tonic::Status> {
        let mut host = self
            .host()
            .await
            .map_err(|Failure(problem)| tonic::Status::aborted(problem))?;
        let answer = host.resume(ResumeRequest { number }).await?.into_inner();
        Ok(answer.halt.unwrap_or_default().halted)
    }

    /// The events after this one, once there are so many.
    pub async fn events(&self, after: u64, count: usize) -> Result<Vec<Event>, Failure> {
        let request = ReadEventsRequest {
            after,
            types: Vec::new(),
        };
        let mut stream = self.host().await?.read_events(request).await?.into_inner();
        let mut events = Vec::new();
        while events.len() < count {
            match stream.message().await?.and_then(|next| next.message) {
                Some(read_events_response::Message::Event(event)) => events.push(event),
                Some(read_events_response::Message::Expired(_)) if self.killed => {}
                other => return Err(Failure(format!("in place of an event came {other:?}"))),
            }
        }
        Ok(events)
    }
}
