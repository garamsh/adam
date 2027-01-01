//! The place a check works in: a folder of its own, the fake launcher, and the core played by hand
//! beside one plugin under test.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::core::v1beta1::{
    ActionContent, Box as Contents, Device, End, Folder, Piece, ProcessEnd, Program,
};
use adam_contract::launcher::v1beta1::{
    CoreToLauncher, EndPlugin, LauncherToCore, StartPlugin, core_to_launcher::Request,
    launcher_to_core,
};
use adam_contract::plugin::v1beta1::{
    Act, ActionReport, AskOpen, BrainSettings, CoreToPlugin, Envelope, HaltDone, HaltToCore,
    HaltToPlugin, Hello, Model, OpenSending, Ping, PluginToCore, RegisterUnit, Role, StartInfo,
    TakePiece, UnitRegistered, Welcome, action_report::Report, core_to_plugin, halt_to_core,
    halt_to_plugin, plugin_to_core, start_info,
};
use adam_contract::pool::v1alpha1::OpenPool;
use adam_sdk::channel::{self, Receiver, Sender};
use adam_sdk::descriptors::{self, Reader};
use command_fds::FdMapping;
use prost::Message;
use prost_types::value::Kind;
use tokio::net::UnixStream;
use tokio::process::Child;
use tokio::sync::mpsc;

use crate::boxes::random_text;
use crate::fake::launcher::unnamed;
use crate::gateway;
use crate::outside::Outside;
use crate::suite::mail::Mail;
use crate::suite::place::{TempFolder, connect, digest_of, now_ns, spawn};
use crate::suite::work::Work;
use crate::suite::{Failure, MODEL, Subject};

/// The name of the plugin under test.
pub const PLUGIN: &str = "subject";

/// The name under which the launcher holds the key of the model.
const KEY_NAME: &str = "model";
/// The descriptor on which the launcher is given it.
const KEY_DESCRIPTOR: i32 = 10;

/// The key of the model that a brain under test is given.
pub fn model_key(subject: &Subject) -> &str {
    subject
        .model_key
        .as_deref()
        .unwrap_or("made-up-key-of-the-model")
}

/// What a brain's settings are: one model, large enough for every check.
fn brain_settings(subject: &Subject) -> BrainSettings {
    let (provider, name) = subject
        .model
        .clone()
        .unwrap_or_else(|| ("anthropic".to_owned(), "suite-model".to_owned()));
    BrainSettings {
        models: vec![Model {
            provider,
            name,
            window_tokens: 200_000,
            max_answer_tokens: 8_000,
            price: None,
        }],
        ..BrainSettings::default()
    }
}

/// The core's side of the launcher's socket.
#[derive(Debug)]
pub struct LauncherLink {
    out: mpsc::UnboundedSender<(CoreToLauncher, Vec<OwnedFd>)>,
    /// What the launcher said.
    pub mail: Mail<LauncherToCore>,
    /// The locks that came with its answers, each before its answer.
    pub locks: Mail<Arc<Outside>>,
    next: u64,
}

impl LauncherLink {
    /// Connects as the core.
    pub async fn open(body: &Path) -> Result<Self, Failure> {
        let connected = connect(&body.join("launcher.sock")).await;
        let socket = connected.map_err(|Failure(problem)| {
            let log = fs::read_to_string(body.join("launcher.log")).unwrap_or_default();
            Failure(format!("{problem}; its log is:\n{log}"))
        })?;
        let (out, mut queue) = mpsc::unbounded_channel::<(CoreToLauncher, Vec<OwnedFd>)>();
        let mail = Mail::default();
        let locks = Mail::default();
        let (into, lent) = (mail.clone(), locks.clone());
        tokio::spawn(async move {
            let mut reader = Reader::default();
            loop {
                tokio::select! {
                    next = queue.recv() => {
                        let Some((message, files)) = next else { return };
                        let files: Vec<_> = files.iter().map(AsFd::as_fd).collect();
                        if descriptors::send(&socket, &message, &files).await.is_err() {
                            return;
                        }
                    }
                    message = reader.receive::<LauncherToCore>(&socket) => match message {
                        Ok(Some((message, files))) => {
                            if let Some(lock) = Outside::received(files) {
                                lent.put(Arc::new(lock));
                            }
                            into.put(message);
                        }
                        _ => return,
                    },
                }
            }
        });
        Ok(Self {
            out,
            mail,
            locks,
            next: 1,
        })
    }

    /// Sends a request and gives its number.
    pub fn send(&mut self, request: Request, files: Vec<OwnedFd>) -> u64 {
        let id = self.next;
        self.next += 1;
        let message = CoreToLauncher {
            id,
            request: Some(request),
        };
        // When the launcher is gone, no answer comes, and the check says so.
        let _ = self.out.send((message, files));
        id
    }

    /// Sends a request and waits for its answer.
    pub async fn ask(
        &mut self,
        request: Request,
        files: Vec<OwnedFd>,
    ) -> Result<launcher_to_core::Message, Failure> {
        let id = self.send(request, files);
        self.mail
            .wait("an answer of the launcher", |message| {
                (message.id == id).then(|| message.message.clone())?
            })
            .await
    }
}

/// A folder, a launcher and the plugin under test.
#[derive(Debug)]
pub struct Bench {
    /// Where all is.
    pub folder: TempFolder,
    root: Work,
    /// The folder that the agent works in.
    pub work: Work,
    /// One that it only reads. Only a command box has it.
    pub read_only: Option<Work>,
    /// The launcher.
    pub launcher: LauncherLink,
    #[expect(dead_code, reason = "the process ends when this is dropped")]
    launcher_process: Child,
    subject: Subject,
    model: Option<String>,
    /// The epoch goes on over all starts.
    pub epoch: u64,
    next_number: u64,
    instance: String,
}

impl Bench {
    /// The program under test, as the suite was told of it.
    pub fn subject(&self) -> &Subject {
        &self.subject
    }

    /// Starts the fake launcher in a new folder.
    pub async fn new(subject: Subject) -> Result<Self, Failure> {
        let folder = TempFolder::new()?;
        let root = Work::new(folder.path().to_owned(), subject.folder_shell.clone())?;
        let work = root.inside("work")?;
        let read_only = subject
            .command_box
            .then(|| root.inside("read-only"))
            .transpose()?;
        let body = folder.body();
        let key = format!("{KEY_NAME}={KEY_DESCRIPTOR}");
        let words = [
            "fake",
            "launcher",
            "--dir",
            &body.to_string_lossy(),
            "--key",
            &key,
        ]
        .map(str::to_owned);
        let log = body.join("launcher.log");
        let descriptors = vec![FdMapping {
            parent_fd: unnamed(model_key(&subject).as_bytes())?,
            child_fd: KEY_DESCRIPTOR,
        }];
        let launcher_process = spawn(&std::env::current_exe()?, &words, &log, descriptors)?;
        Ok(Self {
            launcher: LauncherLink::open(&body).await?,
            folder,
            root,
            work,
            read_only,
            launcher_process,
            subject,
            model: None,
            epoch: 0,
            next_number: 1,
            instance: String::new(),
        })
    }

    /// The fake model of a brain, which listens at `address` and whose certificate `authority`
    /// signed. The brain gets it by its name, and is to trust that authority.
    pub fn model_at(&mut self, address: &str, authority: &str) -> io::Result<()> {
        let port = address.rsplit(':').next().unwrap_or_default();
        fs::write(self.folder.body().join(gateway::AUTHORITY), authority)?;
        self.model = Some(format!("{}:{port}", super::model::HOST));
        Ok(())
    }

    /// Where the plugin asked its way to a network to take it, and was refused.
    pub fn refused(&self) -> Vec<String> {
        let path = self.folder.body().join("launcher.log");
        let log = fs::read_to_string(path).unwrap_or_default();
        log.lines()
            .filter_map(|line| line.strip_prefix(gateway::REFUSED))
            .map(str::to_owned)
            .collect()
    }

    /// Starts the plugin under test, as a new run of the core.
    pub async fn start(&mut self, role: Role) -> Result<Played, Failure> {
        let given = |work: &Work, writable| Folder {
            source: work.text(),
            target: work.text(),
            writable,
        };
        let work = self.work.text();
        let folder = given(&self.work, true);
        let (contents, command_box) = if self.subject.command_box {
            (Contents::default(), Some(folder))
        } else {
            let contents = Contents {
                folders: vec![folder],
                ..Contents::default()
            };
            (contents, None)
        };
        // A brain's one way to a network, which leads to its fake model and nowhere else.
        let mut contents = contents;
        contents.hosts.extend(self.model.clone());
        let model_url = self
            .model
            .as_ref()
            .map(|address| format!("https://{address}"));
        let settings = self
            .subject
            .settings
            .iter()
            .map(|(name, value)| {
                let mut value = value.replace("{folder}", &work);
                if let Some(url) = &model_url {
                    value = value.replace(MODEL, url);
                }
                let kind = Some(Kind::StringValue(value));
                (name.clone(), prost_types::Value { kind })
            })
            .collect();
        // A connection gets no key, and so an empty descriptor.
        let (role, key) = match role {
            Role::Brain => {
                let settings = brain_settings(&self.subject);
                (start_info::Role::Brain(settings), KEY_NAME.to_owned())
            }
            _ => (
                start_info::Role::Connection(Default::default()),
                String::new(),
            ),
        };
        self.instance = random_text(12);
        let start = StartPlugin {
            plugin: PLUGIN.to_owned(),
            instance: self.instance.clone(),
            program: Some(Program {
                path: self.subject.program.to_string_lossy().into_owned(),
                digest: digest_of(&self.subject.program)?.into(),
                arguments: self.subject.arguments.clone(),
            }),
            info: Some(StartInfo {
                plugin: PLUGIN.to_owned(),
                settings: Some(prost_types::Struct { fields: settings }),
                role: Some(role),
                ..StartInfo::default()
            }),
            r#box: Some(contents),
            key,
            command_box: command_box.map(|folder| Contents {
                folders: [folder]
                    .into_iter()
                    .chain(self.read_only.iter().map(|only| given(only, false)))
                    .collect(),
                ..Contents::default()
            }),
        };
        let (main, their_main) = StdUnixStream::pair()?;
        let (halt, their_halt) = StdUnixStream::pair()?;
        let files = vec![their_main.into(), their_halt.into()];
        match self
            .launcher
            .ask(Request::StartPlugin(start), files)
            .await?
        {
            launcher_to_core::Message::PluginStarted(_) => {}
            other => return Err(Failure(format!("the plugin did not start: {other:?}"))),
        }
        let mut played = Played::new(main, halt)?;
        played
            .greet()
            .await
            .map_err(|Failure(problem)| Failure(format!("{problem}\n{}", self.log())))?;
        Ok(played)
    }

    /// Starts a connection and registers what it offers.
    pub async fn connect(&mut self, ask: Vec<OpenSending>) -> Result<Played, Failure> {
        let mut played = self.start(Role::Connection).await?;
        self.register(&mut played, ask).await?;
        Ok(played)
    }

    /// Waits for a registration, takes it and asks for these sendings.
    pub async fn register(
        &mut self,
        played: &mut Played,
        ask: Vec<OpenSending>,
    ) -> Result<(), Failure> {
        let unit = played
            .mail
            .wait("a registration", |message| match &message.message {
                Some(plugin_to_core::Message::RegisterUnit(unit)) => Some(unit.clone()),
                _ => None,
            })
            .await
            .map_err(|Failure(problem)| Failure(format!("{problem}\n{}", self.log())))?;
        let mut numbers = Vec::new();
        for offer in &unit.devices {
            let device = Device {
                number: self.next_number,
                name: offer.name.clone(),
                unit: unit.unit.clone(),
                kind: offer.kind.clone(),
                values: offer.values.clone(),
                seen_on: offer.seen_on.clone(),
                epoch: self.epoch,
                ..Device::default()
            };
            numbers.push(device.number);
            self.next_number += 1;
            played.devices.insert(offer.name.clone(), device);
        }
        played.tell(core_to_plugin::Message::UnitRegistered(UnitRegistered {
            unit: unit.unit.clone(),
            device_numbers: numbers,
            epoch: self.epoch,
            slot_readers: 1,
        }));
        played.tell(core_to_plugin::Message::AskOpen(AskOpen {
            unit: unit.unit.clone(),
            sendings: ask,
        }));
        played.unit = unit;
        Ok(())
    }

    /// Kills the plugin with `SIGKILL` and waits until it is gone.
    pub async fn kill(&mut self) -> Result<(), Failure> {
        let end = EndPlugin {
            plugin: PLUGIN.to_owned(),
            instance: self.instance.clone(),
            grace_ms: 0,
        };
        self.launcher
            .ask(Request::EndPlugin(end), Vec::new())
            .await?;
        Ok(())
    }

    /// Waits until the plugin has ended by itself.
    pub async fn ended(&mut self) -> Result<ProcessEnd, Failure> {
        self.launcher
            .mail
            .wait("the end of the plugin", |message| match &message.message {
                Some(launcher_to_core::Message::PluginEnded(ended)) => Some(ended.end),
                _ => None,
            })
            .await
            .map(Option::unwrap_or_default)
    }

    /// What the plugin printed.
    pub fn log(&self) -> String {
        let path = self.folder.body().join(format!("logs/{PLUGIN}.log"));
        fs::read_to_string(path).unwrap_or_default()
    }
}

impl Drop for Bench {
    fn drop(&mut self) {
        if let Err(error) = self.root.remove() {
            eprintln!("{} is left where it is: {error}", self.root.text());
        }
    }
}

/// The core's side of one start of the plugin.
#[derive(Debug)]
pub struct Played {
    /// What it said on the main socket.
    pub mail: Mail<PluginToCore>,
    /// The pools that it opened, by its own numbers, with their memory.
    pub pools: Pools,
    /// What it said on the halt socket.
    pub halts: Mail<HaltToCore>,
    /// Its hello.
    pub hello: Hello,
    /// This run.
    pub run_id: String,
    /// Its unit.
    pub unit: RegisterUnit,
    /// Its devices, by name.
    pub devices: BTreeMap<String, Device>,
    out: mpsc::UnboundedSender<CoreToPlugin>,
    halt_out: mpsc::UnboundedSender<HaltToPlugin>,
    pings: u64,
    /// The two sockets once more, to close them whoever else holds them.
    sockets: [StdUnixStream; 2],
}

/// Pools by their numbers, each with its memory.
type Pools = Arc<Mutex<BTreeMap<u64, (OpenPool, OwnedFd)>>>;

/// Keeps what comes, and takes the memory that comes with a pool.
async fn read(mut receiver: Receiver<PluginToCore>, mail: Mail<PluginToCore>, pools: Pools) {
    while let Ok(Some(message)) = receiver.receive().await {
        if let Some(plugin_to_core::Message::OpenPool(offer)) = &message.message
            && let Some(file) = receiver.claim()
        {
            let mut pools = pools.lock().unwrap_or_else(PoisonError::into_inner);
            pools.insert(offer.pool, (offer.clone(), file));
        }
        mail.put(message);
    }
}

fn writer<M: Message + 'static>(mut sender: Sender<M>) -> mpsc::UnboundedSender<M> {
    let (out, mut queue) = mpsc::unbounded_channel::<M>();
    tokio::spawn(async move {
        while let Some(message) = queue.recv().await {
            if sender.send(&message).await.is_err() {
                return;
            }
        }
    });
    out
}

impl Played {
    /// Takes the core's ends of the two sockets.
    pub fn new(main: StdUnixStream, halt: StdUnixStream) -> Result<Self, Failure> {
        main.set_nonblocking(true)?;
        halt.set_nonblocking(true)?;
        let sockets = [main.try_clone()?, halt.try_clone()?];
        let (sender, receiver) = channel::channel(UnixStream::from_std(main)?);
        let (halt_sender, halt_receiver) = channel::channel(UnixStream::from_std(halt)?);
        let (mail, pools) = (Mail::default(), Arc::default());
        tokio::spawn(read(receiver, mail.clone(), Arc::clone(&pools)));
        Ok(Self {
            mail,
            pools,
            halts: Mail::of(halt_receiver),
            hello: Hello::default(),
            run_id: random_text(12),
            unit: RegisterUnit::default(),
            devices: BTreeMap::new(),
            out: writer(sender),
            halt_out: writer(halt_sender),
            pings: 0,
            sockets,
        })
    }

    /// Sends on the main socket.
    pub fn tell(&self, message: core_to_plugin::Message) {
        let _ = self.out.send(CoreToPlugin {
            message: Some(message),
        });
    }

    /// Sends on the halt socket.
    pub fn tell_halt(&self, message: halt_to_plugin::Message) {
        let _ = self.halt_out.send(HaltToPlugin {
            message: Some(message),
        });
    }

    /// Closes both sockets, as the death of the core does.
    pub fn hang_up(&self) -> io::Result<()> {
        for socket in &self.sockets {
            socket.shutdown(std::net::Shutdown::Both)?;
        }
        Ok(())
    }

    async fn greet(&mut self) -> Result<(), Failure> {
        self.hello = self
            .mail
            .wait("a hello", |message| match &message.message {
                Some(plugin_to_core::Message::Hello(hello)) => Some(hello.clone()),
                _ => None,
            })
            .await?;
        self.tell(core_to_plugin::Message::Welcome(Welcome {
            run_id: self.run_id.clone(),
            now_ns: now_ns(),
            ping_every_ms: 2000,
            lost_after_ms: 8000,
            features: Vec::new(),
        }));
        // A check may take longer than a plugin waits for a sign of life.
        let out = self.out.clone();
        tokio::spawn(async move {
            for number in 1_000_000.. {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let ping = core_to_plugin::Message::Ping(Ping {
                    number,
                    now_ns: now_ns(),
                });
                let message = CoreToPlugin {
                    message: Some(ping),
                };
                if out.send(message).is_err() {
                    return;
                }
            }
        });
        Ok(())
    }

    /// Sends a ping and gives its number.
    pub fn ping(&mut self) -> u64 {
        self.pings += 1;
        self.tell(core_to_plugin::Message::Ping(Ping {
            number: self.pings,
            now_ns: now_ns(),
        }));
        self.pings
    }

    /// Waits until the plugin has answered a ping: it has read all that was sent before.
    pub async fn pong(&mut self) -> Result<(), Failure> {
        let number = self.ping();
        self.mail
            .wait("an answer to a ping", |message| match &message.message {
                Some(plugin_to_core::Message::Pong(pong)) if pong.number == number => Some(()),
                _ => None,
            })
            .await
    }

    /// Waits for the answer to a Halt or a Release.
    pub async fn halt_done(&self, epoch: u64) -> Result<HaltDone, Failure> {
        self.halts
            .wait("a HaltDone", |message| match &message.message {
                Some(halt_to_core::Message::HaltDone(done)) if done.epoch == epoch => {
                    Some(done.clone())
                }
                _ => None,
            })
            .await
    }

    /// The device whose kind has this name in the middle, such as `command`.
    pub fn device(&self, kind: &str) -> Result<Device, Failure> {
        let wanted = format!("/{kind}/");
        self.devices
            .values()
            .find(|device| {
                device
                    .kind
                    .as_ref()
                    .is_some_and(|k| k.name.contains(&wanted))
            })
            .cloned()
            .ok_or_else(|| Failure(format!("it registered no device of the kind {kind}")))
    }

    /// An action as the core sends it.
    pub fn action(
        &self,
        device: &Device,
        action: &str,
        arguments: &impl Message,
        key: &str,
        sending: u32,
    ) -> Act {
        let content = ActionContent {
            device: device.name.clone(),
            r#type: action.to_owned(),
            arguments: arguments.encode_to_vec().into(),
            observation: 0,
        };
        Act {
            content: content.encode_to_vec().into(),
            envelope: Some(Envelope {
                run_id: self.run_id.clone(),
                device_number: device.number,
                epoch: device.epoch,
                expires_ns: now_ns() + 60_000_000_000,
                repeat_key: key.to_owned(),
                sending,
            }),
        }
    }

    /// Sends it.
    pub fn act(&self, act: Act) {
        self.tell(core_to_plugin::Message::Act(act));
    }

    /// Sends a piece of an output that flows.
    pub fn piece(&self, key: &str, sending: u32, piece: Piece) {
        self.tell(core_to_plugin::Message::TakePiece(TakePiece {
            repeat_key: key.to_owned(),
            sending,
            piece: Some(piece),
        }));
    }

    /// What was reported of a sending, but for the pieces of output and that it runs.
    pub async fn end_of(&self, key: &str, sending: u32) -> Result<Option<End>, Failure> {
        self.report_of(
            key,
            sending,
            "the end of an action",
            |report| match report {
                Report::Ended(end) => Some(Some(end.clone())),
                Report::NotStarted(_) => Some(None),
                _ => None,
            },
        )
        .await
    }

    /// The first report of a sending that `pick` takes.
    pub async fn report_of<T>(
        &self,
        key: &str,
        sending: u32,
        what: &str,
        mut pick: impl FnMut(&Report) -> Option<T>,
    ) -> Result<T, Failure> {
        self.mail
            .wait(
                &format!("{what} ({key}, {sending})"),
                |message| match &message.message {
                    Some(plugin_to_core::Message::ActionReport(ActionReport {
                        repeat_key,
                        sending: number,
                        report: Some(report),
                    })) if repeat_key == key && *number == sending => pick(report),
                    _ => None,
                },
            )
            .await
    }

    /// Does an action and waits for its end.
    pub async fn done(
        &self,
        device: &Device,
        action: &str,
        arguments: &impl Message,
        key: &str,
    ) -> Result<End, Failure> {
        self.act(self.action(device, action, arguments, key, 1));
        self.end_of(key, 1)
            .await?
            .ok_or_else(|| Failure(format!("{action} was not started")))
    }
}
