//! A fake core. It does what v0.1.0 says of the core: spec, plugins, devices and numbers, actions with
//! an intent, the asking for open actions, cancel and halt, the brain's state, events and status. One
//! loop owns everything, and what has to be on the disk is there before anything is sent.
//!
//! What it does not do: rights of callers over a network, limits on events, a full disk, and the 7 days
//! after which a host's key may be forgotten.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_server::BodyServiceServer;
use adam_contract::body::v1alpha1::{
    ActionEnded, ActionLearned, ActionPiece, ActionSent, BrainState, CancelRequest, CancelResponse,
    ConfigureRequest, ConfigureResponse, Event, GetInfoResponse, GetStatusResponse, HaltResponse,
    HaltState, HostConnection, InputTaken, ModelUsed, Plugin, PluginState, ResumeResponse, Said,
    SayRequest, SayResponse, Spec, SpecChanged, Status, UnitState, event::Data,
    plugin::Role as SpecRole,
};
use adam_contract::core::v1alpha1::{
    ActionContent, BrainActivity, Device, End, EndReason, Outcome, ProcessEnd, Trust,
    UnconfirmedStop,
};
use adam_contract::kind::Package;
use adam_contract::launcher::v1alpha1::{
    CheckUnit, CoreToLauncher, EndPlugin, LauncherToCore, List, StartPlugin, UnitChecked,
    core_to_launcher::Request, launcher_to_core,
};
use adam_contract::plugin::v1alpha1::{
    Act, ActionAccepted, ActionEnd, ActionOutput, ActionRefused, ActionState, AskAction, AskOpen,
    BodyHalted, BodyState, BrainStart, CancelSending, CaughtUp, ConnectionSettings, DeviceList,
    Envelope, FollowOutput, ForgetActions, Halt, HaltDone, HaltToCore, Hello, HelloRefused,
    HostCancel, HostSaid, Input, LateAnswer, NotKnownYet, NotStarted, OpenSending, OutputPiece,
    Ping, PluginToCore, Reach, Refusal, RegisterUnit, Release, Role, Running, SendAction,
    StartInfo, StatePart, StateRecord, StateRefusal, StateRefused, StateSnapshot, StateStored,
    StateWrite, UnitRefusal, UnitRefused, UnitRegistered, UnitTakenOut, Unknown, Welcome,
    action_report::Report, action_state::State, core_to_plugin::Message as ToPlugin, halt_to_core,
    halt_to_plugin, input, late_answer, open_answer::Answer, plugin_to_core::Message as FromPlugin,
    start_info, state_refused, state_stored, state_write::What,
};
use adam_contract::text::v1alpha1::Say;
use adam_sdk::receive::{Receiver, is_repeat_key};
use adam_sdk::session::CONTRACT;
use prost::Message;
use prost_reflect::DynamicMessage;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::Status as RpcStatus;

use crate::boxes::{now_ms, random_text};
use crate::fake::core::disk::{Action, Asked, Disk, Events, Stage};
use crate::fake::core::links::{Call, Link, Msg, Server, ToLauncher};
use crate::fake::core::outputs::Output;
use crate::fake::launcher::listen;
use crate::fake::{FakeError, Faults};
use crate::outside::Outside;

mod attach;
pub mod disk;
mod forget;
pub mod links;
mod outputs;
mod pools;
pub mod spec;

const TICK: Duration = Duration::from_millis(20);
const PING_EVERY: Duration = Duration::from_secs(2);
const LOST_AFTER: Duration = Duration::from_secs(8);
const HALT_WITHIN: Duration = Duration::from_secs(3);
const HELLO_WITHIN: Duration = Duration::from_secs(10);
const STOP_WITHIN: Duration = Duration::from_secs(2);
const MAX_TEXT: usize = 1024 * 1024;
const MAX_ATTACHMENTS: usize = 64;
const MAX_ATTACHED: usize = 8 * 1024 * 1024;
const MAX_LABEL: usize = 256;
const MAX_SOURCE: usize = 256;
const MAX_REASON: usize = 4 << 10;
const MAX_DETAIL: usize = 9 * 1024 * 1024;
const ANSWER_WITHIN: Duration = Duration::from_secs(30);
const LIST_EVERY: Duration = Duration::from_secs(5);
const LAUNCHER_LOST: Duration = Duration::from_secs(15);
const SLOWEST_RESTART: Duration = Duration::from_secs(5);
const AWAY_LIMIT_MS: u64 = 15 * 60 * 1000;
const HOST: &str = "host";
const HOST_TEXT: &str = "host.text";

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &[
    "asks-without-mark",
    "attaches-anything",
    "believes-not-started",
    "cuts-late",
    "drops-the-cause",
    "drops-the-lock",
    "expires-late",
    "forgets-intents",
    "forgets-again",
    "forgets-in-silence",
    "forgets-what-still-runs",
    "forgets-state-at-a-hand-over",
    "forgets-the-position",
    "halts-for-anyone",
    "forgets-unconfirmed",
    "hides-what-is-left",
    "takes-any-unconfirmed",
    "halts-only-open",
    "hides-the-end-of-a-pool",
    "hands-over-as-a-loss",
    "hands-over-without-a-release",
    "ignores-reach",
    "keeps-not-started",
    "keeps-the-events",
    "keeps-the-old-brain",
    "lends-every-picture",
    "lists-only-the-named",
    "loses-what-a-dead-brain-held",
    "keeps-old-kinds",
    "keeps-the-old-attachment",
    "keeps-what-never-started",
    "knows-no-brain-while-starting",
    "passes-after-a-cut",
    "needs-no-lock",
    "opens-before-the-release",
    "opens-while-it-flows",
    "restarts-at-a-hand-over",
    "restarts-the-inputs",
    "reuses-numbers",
    "sends-while-asking",
    "takes-any-ahead",
    "takes-any-digest",
    "takes-any-holder",
    "takes-any-limit",
    "takes-any-memory",
    "takes-any-number-of-actions",
    "takes-any-piece",
    "takes-any-position",
    "takes-any-report",
    "takes-any-return",
    "takes-any-spec",
    "takes-any-validity",
    "takes-early-halt",
    "takes-later-parts",
    "takes-old-calls",
    "takes-said-reach",
    "takes-what-is-not-free",
    "takes-wrong-name",
    "tells-state-before-the-list",
    "tells-of-room-first",
    "trusts-every-stream",
    "trusts-every-text",
    "waits-for-every-answer",
    "waits-for-the-away",
];

/// Runs the core of the body in `folder` until `asked` is over. It then ends the plugins.
pub async fn run(
    folder: &Path,
    faults: Faults,
    asked: impl Future<Output = ()>,
) -> Result<(), FakeError> {
    let folder = folder.canonicalize()?;
    std::fs::create_dir_all(folder.join("core"))?;
    let (sender, mut messages) = mpsc::unbounded_channel();
    let events = Arc::new(Events::load(&folder.join("core/events"))?);
    let mut core = Core::load(folder.clone(), sender.clone(), Arc::clone(&events), faults)?;
    core.wipe()?;

    let server = Server {
        core: sender.clone(),
        events,
        halves: attach::Halves::default(),
    };
    let listener = listen(&folder.join("body.sock"))?;
    tokio::spawn(
        tonic::transport::Server::builder()
            .add_service(
                BodyServiceServer::new(server)
                    .max_decoding_message_size(16 * 1024 * 1024)
                    .max_encoding_message_size(16 * 1024 * 1024),
            )
            .serve_with_incoming(UnixListenerStream::new(listener)),
    );
    tokio::spawn(links::reach_launcher(folder.join("launcher.sock"), sender));

    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tokio::pin!(asked);
    loop {
        if core.has_stopped() {
            return Ok(());
        }
        tokio::select! {
            () = &mut asked, if core.stopping.is_none() => core.end_all(),
            message = messages.recv() => {
                let Some(message) = message else { return Ok(()) };
                core.on(message)?;
            }
            _ = tick.tick() => core.tick()?,
        }
    }
}

/// One start of a plugin.
struct Start {
    instance: String,
    link: Link,
    /// The launcher said that it runs.
    started: bool,
    hello: Option<Hello>,
    since: Instant,
    last_pong: Instant,
    /// The pings that it has not answered.
    pings: BTreeSet<u64>,
    /// The epoch of which a HaltDone has to come, and until when.
    halting: Option<(u64, Instant)>,
    /// The keys it let go of since. That HaltDone may be older and name them.
    let_go: BTreeSet<String>,
    ending: bool,
    /// The rule it broke. Nothing more is taken from it.
    broke: String,
    /// Why the core ends it, when it broke none.
    why: String,
    /// Where the host that holds it hears why. A plugin has none.
    host: Option<watch::Sender<String>>,
}

/// What was asked of the launcher about a unit.
enum Checked {
    /// A registration waits for it.
    New(String, RegisterUnit),
    /// It is registered, and the launcher was started anew.
    Again(String),
}

#[derive(Default)]
struct PluginRun {
    start: Option<Start>,
    starts: u32,
    failures: u32,
    not_before: Option<Instant>,
    state: PluginState,
}

struct UnitRun {
    plugin: String,
    /// What the connection said.
    reach: Reach,
    /// There is one when it acts on this machine outside a box.
    outside: Option<Outside>,
    devices: Vec<Device>,
    reachable: bool,
    /// The keys that the connection has not answered for.
    asking: BTreeSet<String>,
    ask_until: Instant,
    /// Something was asked, and the brains do not see the unit yet.
    ready: bool,
}

struct Core {
    folder: PathBuf,
    faults: Faults,
    disk: Disk,
    events: Arc<Events>,
    messages: mpsc::UnboundedSender<Msg>,
    run_id: String,
    started: (Instant, i64),
    spec: Spec,
    kinds: HashMap<String, Package>,
    text: Arc<Package>,
    plugins: BTreeMap<String, PluginRun>,
    units: BTreeMap<String, UnitRun>,
    /// The connections that another brain got and that have not answered the release of this epoch.
    handed: BTreeMap<String, u64>,
    /// The outputs of a brain before that may still flow, with the name of their device.
    unstopped: BTreeMap<String, String>,
    /// Since when a unit with actions that may run is out of reach.
    away: BTreeMap<String, Instant>,
    host_text: Device,
    next_number: u64,
    epoch: u64,
    /// Of the newest halt. A release after it has a higher one.
    halt_epoch: u64,
    launcher: Option<mpsc::UnboundedSender<ToLauncher>>,
    launcher_ready: bool,
    launcher_answered: Instant,
    next_list: Instant,
    /// Plugins of a core before this one that still run.
    leftovers: BTreeSet<String>,
    next_request: u64,
    checks: HashMap<u64, Checked>,
    /// Until when the plugins have to end, once the core was asked to.
    stopping: Option<Instant>,
    next_ping: Instant,
    pings: u64,
    brains: BTreeMap<String, BrainState>,
    // The brains whose last report said that they hold no work.
    workless: BTreeSet<String>,
    parts: HashMap<String, Vec<u8>>,
    output_to: HashMap<String, u64>,
    outputs: HashMap<String, Output>,
    latest: BTreeMap<pools::Stream, adam_contract::core::v1alpha1::StreamEvent>,
    pools: pools::Pools,
    forgetting: Vec<forget::Waiting>,
}

fn uncertain(reason: EndReason, message: &str) -> End {
    End {
        outcome: Outcome::Uncertain.into(),
        reason: reason.into(),
        message: message.to_owned(),
        ..End::default()
    }
}

/// Why a connection may not say this end, if it may not.
fn wrong_end(end: &End) -> Option<&'static str> {
    use EndReason as R;
    if end.outcome() == Outcome::Unspecified {
        Some("an end without an outcome")
    } else if matches!(
        end.reason(),
        R::NoAnswer | R::AwayTooLong | R::OtherIdentity | R::NoLookup | R::MemoryLost
    ) {
        Some("an end with a reason that only the core gives")
    } else if end.detail.len() > MAX_DETAIL {
        Some("an end with more than 9 MiB of detail")
    } else {
        None
    }
}

/// The role that sends this message, or `None` when every role does.
fn sender_of(message: &FromPlugin) -> Option<Role> {
    match message {
        FromPlugin::Hello(_) | FromPlugin::Pong(_) => None,
        FromPlugin::RegisterUnit(_)
        | FromPlugin::UnitReach(_)
        | FromPlugin::WithdrawUnit(_)
        | FromPlugin::StreamPiece(_)
        | FromPlugin::OpenPool(_)
        | FromPlugin::ClosePool(_)
        | FromPlugin::OpenAnswer(_)
        | FromPlugin::ActionReport(_)
        | FromPlugin::ActionsForgotten(_)
        | FromPlugin::ActionsErased(_) => Some(Role::Connection),
        FromPlugin::SendAction(_)
        | FromPlugin::SendPiece(_)
        | FromPlugin::CancelAction(_)
        | FromPlugin::AskAction(_)
        | FromPlugin::StateWrite(_)
        | FromPlugin::BrainReport(_)
        | FromPlugin::ModelUseReport(_)
        | FromPlugin::ReturnSlot(_) => Some(Role::Brain),
        FromPlugin::Verdict(_) => Some(Role::Checker),
    }
}

/// Why a host may not say this, if it may not.
fn wrong_text(request: &SayRequest) -> Option<&'static str> {
    let heard = request.heard.clone().unwrap_or_default();
    let labels = heard
        .attachments
        .iter()
        .flat_map(|attachment| [&attachment.media_type, &attachment.name]);
    let attached: usize = heard.attachments.iter().map(|a| a.data.len()).sum();
    if request.source.len() > MAX_SOURCE {
        Some("the source has more than 256 bytes")
    } else if heard.text.len() > MAX_TEXT {
        Some("the text has more than 1 MiB")
    } else if heard.attachments.len() > MAX_ATTACHMENTS {
        Some("there are more than 64 attachments")
    } else if attached > MAX_ATTACHED {
        Some("the attachments have more than 8 MiB together")
    } else if labels.into_iter().any(|label| label.len() > MAX_LABEL) {
        Some("a media type or a name has more than 256 bytes")
    } else {
        None
    }
}

fn whole(data: Vec<u8>) -> Option<StatePart> {
    Some(StatePart {
        data: data.into(),
        last: true,
    })
}

impl Core {
    fn load(
        folder: PathBuf,
        messages: mpsc::UnboundedSender<Msg>,
        events: Arc<Events>,
        faults: Faults,
    ) -> Result<Self, FakeError> {
        let mut disk = disk::load(&folder.join("core/state"))?;
        if faults.has("forgets-intents") {
            disk.actions
                .retain(|_, action| action.stage() != Stage::Open);
        }
        let now = Instant::now();
        let wall = i64::try_from(now_ms()).unwrap_or(0) * 1_000_000;
        let (spec, kinds) = if disk.revision == 0 {
            (Spec::default(), HashMap::new())
        } else {
            spec::read(&disk.spec, &folder, &faults).map_err(FakeError::Broken)?
        };
        let text = Package::common()?
            .into_iter()
            .find(|package| package.version.name == "adam.garam.sh/text/v1alpha1")
            .ok_or_else(|| FakeError::Broken("the kind `text` is not there".to_owned()))?;
        let away = disk
            .actions
            .values()
            .filter(|action| action.stage() == Stage::Open)
            .map(|action| (action.unit.clone(), now))
            .collect();
        Ok(Self {
            folder,
            faults,
            disk,
            events,
            messages,
            run_id: random_text(16),
            started: (now, wall),
            spec,
            kinds,
            plugins: BTreeMap::new(),
            units: BTreeMap::new(),
            away,
            host_text: Device {
                number: 1,
                name: HOST_TEXT.to_owned(),
                unit: HOST.to_owned(),
                kind: Some(text.version.clone()),
                epoch: 1,
                reachable: true,
                ..Device::default()
            },
            text: Arc::new(text),
            next_number: 2,
            epoch: 1,
            halt_epoch: 0,
            launcher: None,
            launcher_ready: false,
            launcher_answered: now,
            next_list: now,
            leftovers: BTreeSet::new(),
            next_request: 1,
            checks: HashMap::new(),
            stopping: None,
            next_ping: now,
            pings: 0,
            brains: BTreeMap::new(),
            workless: BTreeSet::new(),
            parts: HashMap::new(),
            output_to: HashMap::new(),
            outputs: HashMap::new(),
            latest: BTreeMap::new(),
            pools: pools::Pools::default(),
            handed: BTreeMap::new(),
            unstopped: BTreeMap::new(),
            forgetting: Vec::new(),
        })
    }

    fn now_ns(&self) -> i64 {
        let since = i64::try_from(self.started.0.elapsed().as_nanos()).unwrap_or(i64::MAX);
        self.started.1.saturating_add(since)
    }

    fn save(&self) -> Result<(), FakeError> {
        Ok(disk::save(&self.folder.join("core/state"), &self.disk)?)
    }

    /// The cause as the host sees it.
    fn cause(&self, told: i32) -> i32 {
        if self.faults.has("drops-the-cause") {
            0
        } else {
            told
        }
    }

    fn event(&self, source: &str, data: Data) -> Result<(), FakeError> {
        let kind = match &data {
            Data::Input(_) => "input",
            Data::Said(_) => "said",
            Data::ActionSent(_) => "action_sent",
            Data::ActionOutput(_) => "action_output",
            Data::ActionEnded(_) => "action_ended",
            Data::ActionLearned(_) => "action_learned",
            Data::Brain(_) => "brain",
            Data::ModelUsed(_) => "model_used",
            Data::Plugin(_) => "plugin",
            Data::Unit(_) => "unit",
            Data::Halt(_) => "halt",
            Data::Spec(_) => "spec",
            Data::Stream(_) => "stream",
            Data::Erased(_) => "erased",
            Data::Forgotten(_) => "forgotten",
        };
        let now = self.now_ns();
        Ok(self.events.add(Event {
            id: 0,
            source: source.to_owned(),
            r#type: kind.to_owned(),
            time: Some(prost_types::Timestamp {
                seconds: now / 1_000_000_000,
                nanos: i32::try_from(now % 1_000_000_000).unwrap_or(0),
            }),
            data: Some(data),
        })?)
    }

    fn halted(&self) -> bool {
        self.disk.halt.as_ref().is_some_and(|halt| halt.halted)
    }

    fn on(&mut self, message: Msg) -> Result<(), FakeError> {
        match message {
            Msg::Plugin(name, instance, message, file) if self.may_speak(&name, &instance) => {
                self.on_plugin(&name, message, file)
            }
            Msg::Halt(name, instance, message) if self.may_speak(&name, &instance) => {
                self.on_halt_socket(&name, message)
            }
            Msg::Plugin(..) | Msg::Halt(..) => Ok(()),
            Msg::Closed(name, instance) => {
                if self.start_of(&name).is_some_and(|s| s.host.is_some()) {
                    self.plugin_ended(&name, &instance, None, "the host ended its calls")?;
                }
                Ok(())
            }
            Msg::LauncherUp(launcher) => {
                self.launcher = Some(launcher);
                self.launcher_answered = Instant::now();
                self.ask_what_runs();
                // Before any StartPlugin.
                let units: Vec<_> = self
                    .units
                    .iter()
                    .map(|(name, unit)| (name.clone(), unit.plugin.clone(), unit.reach))
                    .collect();
                // An answer that has not come on the connection before never will.
                let waiting = std::mem::take(&mut self.checks);
                for (unit, plugin, reach) in units {
                    self.check_unit(&plugin, reach, Checked::Again(unit));
                }
                for check in waiting.into_values() {
                    if let Checked::New(plugin, unit) = check {
                        self.register(&plugin, unit);
                    }
                }
                Ok(())
            }
            Msg::LauncherDown => {
                self.launcher = None;
                self.launcher_ready = false;
                // A start that was not answered is found, or not, in the list of the next connection.
                Ok(())
            }
            Msg::Launcher(message, files) => self.on_launcher(message, files),
            Msg::Call(call) => self.on_call(call),
        }
    }

    // Plugins and the launcher.

    fn is_now(&self, name: &str, instance: &str) -> bool {
        self.start_of(name)
            .is_some_and(|start| start.instance == instance)
    }

    fn may_speak(&self, name: &str, instance: &str) -> bool {
        self.start_of(name)
            .is_some_and(|start| start.instance == instance && start.broke.is_empty())
    }

    /// Asks all plugins to end, because the core does.
    fn end_all(&mut self) {
        self.stopping = Some(Instant::now() + STOP_WITHIN);
        let names: Vec<_> = self.plugins.keys().cloned().collect();
        for name in names {
            self.end_plugin(&name, 1000);
        }
    }

    fn has_stopped(&self) -> bool {
        self.stopping.is_some_and(|until| {
            let none = self.plugins.values().all(|plugin| plugin.start.is_none());
            none || self.launcher.is_none() || until <= Instant::now()
        })
    }

    /// The plugin broke the contract: nothing more is taken from it, and it ends.
    fn breaks(&mut self, name: &str, rule: &str) {
        eprintln!("fake core: {name} broke the contract: {rule}");
        if let Some(start) = self.start_mut(name) {
            rule.clone_into(&mut start.broke);
        }
        self.end_plugin(name, 0);
    }

    fn start_of(&self, name: &str) -> Option<&Start> {
        self.plugins.get(name)?.start.as_ref()
    }

    fn start_mut(&mut self, name: &str) -> Option<&mut Start> {
        self.plugins.get_mut(name)?.start.as_mut()
    }

    fn request(&mut self, request: Request) -> u64 {
        self.request_with(request, Vec::new())
    }

    fn request_with(&mut self, request: Request, files: Vec<std::os::fd::OwnedFd>) -> u64 {
        let id = self.next_request;
        self.next_request += 1;
        if let Some(launcher) = &self.launcher {
            let _ = launcher.send(ToLauncher {
                message: CoreToLauncher {
                    id,
                    request: Some(request),
                },
                files,
            });
        }
        id
    }

    fn ask_what_runs(&mut self) {
        self.next_list = Instant::now() + LIST_EVERY;
        self.request(Request::List(List {}));
    }

    fn on_launcher(
        &mut self,
        message: LauncherToCore,
        files: Vec<OwnedFd>,
    ) -> Result<(), FakeError> {
        self.launcher_answered = Instant::now();
        match message.message {
            Some(launcher_to_core::Message::Listing(listing)) => {
                let running: BTreeMap<_, _> = listing
                    .plugins
                    .into_iter()
                    .map(|plugin| (plugin.plugin, plugin.instance))
                    .collect();
                if self.launcher_ready {
                    return Ok(());
                }
                self.leftovers.clear();
                for (name, instance) in &running {
                    if !self.is_now(name, instance) {
                        self.leftovers.insert(name.clone());
                        self.request(Request::EndPlugin(EndPlugin {
                            plugin: name.clone(),
                            instance: instance.clone(),
                            grace_ms: 0,
                        }));
                    }
                }
                let gone: Vec<_> = self
                    .plugins
                    .iter()
                    .filter_map(|(name, plugin)| {
                        let start = plugin.start.as_ref().filter(|s| s.host.is_none())?;
                        (running.get(name) != Some(&start.instance))
                            .then(|| (name.clone(), start.instance.clone()))
                    })
                    .collect();
                for (name, instance) in gone {
                    self.plugin_ended(&name, &instance, None, "")?;
                }
                self.launcher_ready = true;
                self.start_missing()
            }
            Some(launcher_to_core::Message::PluginStarted(started)) => {
                if self.is_now(&started.plugin, &started.instance)
                    && let Some(start) = self.start_mut(&started.plugin)
                {
                    start.started = true;
                    start.since = Instant::now();
                }
                Ok(())
            }
            Some(launcher_to_core::Message::PluginNotStarted(not)) => {
                self.plugin_ended(&not.plugin, &not.instance, None, &not.reason)
            }
            Some(launcher_to_core::Message::PluginEnded(ended)) => {
                self.leftovers.remove(&ended.plugin);
                self.plugin_ended(&ended.plugin, &ended.instance, ended.end, "")?;
                self.start_missing()
            }
            Some(launcher_to_core::Message::UnitChecked(checked)) => {
                self.unit_checked(message.id, checked, files)
            }
            None => Ok(()),
        }
    }

    /// It was welcomed.
    fn now_runs(&mut self, name: &str) -> Result<(), FakeError> {
        let Some(plugin) = self.plugins.get_mut(name) else {
            return Ok(());
        };
        plugin.state.running = true;
        plugin.state.end = None;
        plugin.state.reason.clear();
        let state = plugin.state.clone();
        self.event(name, Data::Plugin(state))
    }

    fn start_missing(&mut self) -> Result<(), FakeError> {
        if !self.launcher_ready || self.stopping.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        for held in &self.spec.host_connections {
            let connection = self.plugins.entry(held.name.clone()).or_default();
            connection.state.plugin.clone_from(&held.name);
        }
        for spec in self.spec.plugins.clone() {
            let plugin = self.plugins.entry(spec.name.clone()).or_default();
            let waits = plugin.not_before.is_some_and(|at| at > now);
            if plugin.start.is_none() && !waits && !self.leftovers.contains(&spec.name) {
                self.start_plugin(&spec)?;
            }
        }
        Ok(())
    }

    /// A start with its two sockets, whose other ends it returns.
    fn open(
        &mut self,
        name: &str,
        host: Option<watch::Sender<String>>,
    ) -> Result<(String, [StdUnixStream; 2]), FakeError> {
        let (main, their_main) = StdUnixStream::pair()?;
        let (halt, their_halt) = StdUnixStream::pair()?;
        let instance = random_text(16);
        let link = Link::new(main, halt, name, &instance, &self.messages)?;
        let now = Instant::now();
        let plugin = self.plugins.entry(name.to_owned()).or_default();
        plugin.starts += 1;
        plugin.state.plugin = name.to_owned();
        plugin.state.starts = plugin.starts;
        plugin.start = Some(Start {
            instance: instance.clone(),
            link,
            started: host.is_some(),
            hello: None,
            since: now,
            last_pong: now,
            pings: BTreeSet::new(),
            halting: None,
            let_go: BTreeSet::new(),
            ending: false,
            broke: String::new(),
            why: String::new(),
            host,
        });
        Ok((instance, [their_main, their_halt]))
    }

    /// The host attaches a connection that it holds.
    fn attach(&mut self, name: &str) -> Result<Result<attach::Attached, RpcStatus>, FakeError> {
        if self.stopping.is_some() || self.disk.revision == 0 {
            return Ok(Err(RpcStatus::unavailable("the core ends or has no spec")));
        }
        let known = self.spec.host_connections.iter().any(|c| c.name == name);
        if !known && !self.faults.has("attaches-anything") {
            let none = "the spec has no such connection of the host";
            return Ok(Err(RpcStatus::failed_precondition(none)));
        }
        if let Some(start) = self.start_of(name) {
            if self.faults.has("keeps-the-old-attachment") {
                return Ok(Err(RpcStatus::aborted("it is attached")));
            }
            let instance = start.instance.clone();
            self.plugin_ended(name, &instance, None, "a newer attachment took its place")?;
        }
        let (told, ended) = watch::channel(String::new());
        let (_, [main, halt]) = self.open(name, Some(told))?;
        Ok(Ok(attach::Attached { main, halt, ended }))
    }

    fn start_plugin(&mut self, spec: &Plugin) -> Result<(), FakeError> {
        let (instance, [their_main, their_halt]) = self.open(&spec.name, None)?;
        let (role, key, command_box) = match &spec.role {
            Some(SpecRole::Brain(brain)) => {
                let mut settings = brain.settings.clone().unwrap_or_default();
                settings.internet_limited = self.spec.internet_limited;
                let role = start_info::Role::Brain(settings);
                (Some(role), brain.key.clone(), None)
            }
            Some(SpecRole::Connection(connection)) => {
                let kinds = self.spec.kinds.iter();
                let settings = ConnectionSettings {
                    more_kinds: kinds
                        .filter_map(|kind| Package::parse(&kind.package).ok())
                        .map(|package| package.version)
                        .collect(),
                };
                let role = start_info::Role::Connection(settings);
                (Some(role), String::new(), connection.command_box.clone())
            }
            _ => (None, String::new(), None),
        };
        let contents = spec.r#box.clone().unwrap_or_default();
        let info = StartInfo {
            plugin: spec.name.clone(),
            settings: spec.settings.clone(),
            endpoints: Vec::new(),
            secrets: contents.secrets.clone(),
            role,
        };
        self.request_with(
            Request::StartPlugin(StartPlugin {
                plugin: spec.name.clone(),
                instance,
                program: spec.program.clone(),
                info: Some(info),
                r#box: Some(contents),
                key,
                command_box,
            }),
            vec![their_main.into(), their_halt.into()],
        );
        Ok(())
    }

    fn end_plugin(&mut self, name: &str, grace_ms: u32) {
        let Some(start) = self.start_mut(name) else {
            return;
        };
        if start.ending {
            return;
        }
        start.ending = true;
        start.halting = None;
        let instance = start.instance.clone();
        // No program runs for a connection of the host, so it is over at once.
        if start.host.is_some() {
            let _ = self.messages.send(Msg::Closed(name.to_owned(), instance));
            return;
        }
        self.request(Request::EndPlugin(EndPlugin {
            plugin: name.to_owned(),
            instance,
            grace_ms,
        }));
    }

    fn plugin_ended(
        &mut self,
        name: &str,
        instance: &str,
        end: Option<ProcessEnd>,
        reason: &str,
    ) -> Result<(), FakeError> {
        if !self.is_now(name, instance) {
            return Ok(());
        }
        let now = Instant::now();
        let Some(plugin) = self.plugins.get_mut(name) else {
            return Ok(());
        };
        let Some(start) = plugin.start.take() else {
            return Ok(());
        };
        if start.hello.is_some() && start.since.elapsed() > SLOWEST_RESTART {
            plugin.failures = 0;
        }
        let delay = Duration::from_millis(50 << plugin.failures.min(7)).min(SLOWEST_RESTART);
        plugin.failures += 1;
        plugin.not_before = Some(now + delay);
        plugin.state.running = false;
        plugin.state.end = end;
        let said = [start.broke.as_str(), &start.why, reason];
        let reason = said.into_iter().find(|r| !r.is_empty()).unwrap_or_default();
        reason.clone_into(&mut plugin.state.reason);
        if let Some(host) = &start.host
            && self.stopping.is_none()
        {
            host.send_replace(reason.to_owned());
        }
        let state = plugin.state.clone();
        self.event(name, Data::Plugin(state))?;
        self.parts.remove(name);
        self.handed.remove(name);
        self.slots_come_back(name);

        let units: Vec<_> = self
            .units
            .iter()
            .filter(|(_, unit)| unit.plugin == name)
            .map(|(unit, _)| unit.clone())
            .collect();
        for unit in units {
            self.unit_gone(&unit, "its connection ended")?;
        }
        let was_brain = matches!(self.spec_of(name), Some(SpecRole::Brain(_)));
        if was_brain && start.hello.is_some() {
            self.release(name);
        }
        if self.spec_of(name).is_none() && self.held(name).is_none() {
            self.plugins.remove(name);
            self.brains.remove(name);
        }
        Ok(())
    }

    fn spec_of(&self, name: &str) -> Option<&SpecRole> {
        self.spec
            .plugins
            .iter()
            .find(|plugin| plugin.name == name)?
            .role
            .as_ref()
    }

    /// The connection of the host with this name.
    fn held(&self, name: &str) -> Option<&HostConnection> {
        let held = &self.spec.host_connections;
        held.iter().find(|connection| connection.name == name)
    }

    /// What the spec says of a connection, whoever holds it: its reach, its limit of being away and its
    /// trusted streams.
    fn connection(&self, name: &str) -> Option<(Reach, u64, &[String])> {
        if let Some(held) = self.held(name) {
            return Some((held.reach(), held.away_limit_ms, &held.trusted_streams));
        }
        match self.spec_of(name)? {
            SpecRole::Connection(plugin) => Some((
                plugin.reach(),
                plugin.away_limit_ms,
                &plugin.trusted_streams,
            )),
            _ => None,
        }
    }

    /// The brain is gone: what it sent and has not started does not start.
    fn release(&mut self, brain: &str) {
        self.epoch += 1;
        let epoch = self.epoch;
        let connections: BTreeSet<_> = self
            .units
            .values()
            .map(|unit| unit.plugin.clone())
            .filter(|plugin| self.brain_of(plugin).as_deref() == Some(brain))
            .collect();
        if self.brain_of(HOST).as_deref() == Some(brain) {
            self.host_text.epoch = epoch;
        }
        for connection in connections {
            self.release_connection(&connection, false);
        }
    }

    /// Its devices get the epoch that is in force, and it is told to stop them.
    fn release_connection(&mut self, connection: &str, handed_over: bool) {
        let epoch = self.epoch;
        let mut numbers = Vec::new();
        for unit in self.units.values_mut() {
            if unit.plugin == connection {
                for device in &mut unit.devices {
                    device.epoch = epoch;
                    numbers.push(device.number);
                }
            }
        }
        if let Some(start) = self.start_mut(connection) {
            start.halting = Some((epoch, Instant::now() + HALT_WITHIN));
            start
                .link
                .send_halt(halt_to_plugin::Message::Release(Release {
                    device_numbers: numbers,
                    epoch,
                    handed_over,
                }));
        }
    }

    /// The connections with devices, each with the brain that has it.
    fn holders(&self) -> BTreeMap<String, Option<String>> {
        let connections = self.units.values().map(|unit| unit.plugin.clone());
        connections
            .map(|name| (name.clone(), self.brain_of(&name)))
            .collect()
    }

    /// Hands over the connections whose brain is another one than in `before`, but for those that end.
    /// Returns them.
    fn hand_over(&mut self, before: &BTreeMap<String, Option<String>>) -> BTreeSet<String> {
        let mut handed = self.holders();
        handed.retain(|name, brain| {
            let ends = self.start_of(name).is_none_or(|start| start.ending);
            !ends && brain.is_some() && before.get(name) != Some(brain)
        });
        if handed.is_empty() {
            return BTreeSet::new();
        }
        self.epoch += 1;
        for connection in handed.keys() {
            let connection = connection.as_str();
            if self.faults.has("restarts-at-a-hand-over") {
                self.end_plugin(connection, 0);
            } else if !self.faults.has("hands-over-without-a-release") {
                if !self.faults.has("opens-before-the-release") {
                    self.handed.insert(connection.to_owned(), self.epoch);
                }
                let says = !self.faults.has("hands-over-as-a-loss");
                self.release_connection(connection, says);
            }
        }
        handed.into_keys().collect()
    }

    fn brain_of(&self, connection: &str) -> Option<String> {
        if let Some(route) = self.spec.routes.iter().find(|r| r.connection == connection) {
            let mut seats = self.spec.seats.iter();
            let seat = seats.find(|seat| !route.seat.is_empty() && seat.name == route.seat);
            return Some(seat.map_or(&route.brain, |seat| &seat.brain).clone());
        }
        let mut brains = self
            .spec
            .plugins
            .iter()
            .filter(|plugin| matches!(plugin.role, Some(SpecRole::Brain(_))));
        match (connection, brains.next(), brains.next()) {
            (HOST, Some(brain), None) => Some(brain.name.clone()),
            _ => None,
        }
    }

    // What plugins say.

    fn tell(&self, plugin: &str, message: ToPlugin) {
        if let Some(start) = self.start_of(plugin).filter(|start| start.hello.is_some()) {
            start.link.send(message);
        }
    }

    fn on_plugin(
        &mut self,
        name: &str,
        message: PluginToCore,
        file: Option<OwnedFd>,
    ) -> Result<(), FakeError> {
        let Some(message) = message.message else {
            return Ok(());
        };
        let role = self
            .start_of(name)
            .and_then(|start| start.hello.as_ref())
            .map(Hello::role);
        let broken = match (&message, role) {
            (FromPlugin::Hello(_), None) => "",
            (FromPlugin::Hello(_), Some(_)) => "a second Hello",
            (_, None) => "a message before the Hello",
            (message, Some(role)) if sender_of(message).is_some_and(|of| of != role) => {
                "a message that its role does not send"
            }
            _ => "",
        };
        if !broken.is_empty() {
            self.breaks(name, broken);
            return Ok(());
        }
        match message {
            FromPlugin::Hello(hello) => self.on_hello(name, hello),
            FromPlugin::Pong(pong) => {
                if let Some(start) = self.start_mut(name)
                    && start.pings.remove(&pong.number)
                {
                    start.last_pong = Instant::now();
                }
                Ok(())
            }
            FromPlugin::RegisterUnit(unit) => {
                self.register(name, unit);
                Ok(())
            }
            FromPlugin::UnitReach(reach) => self.on_reach(name, &reach.unit, reach.reachable),
            FromPlugin::WithdrawUnit(withdraw) => {
                if self.owns(name, &withdraw.unit) {
                    self.unit_gone(&withdraw.unit, &withdraw.reason)?;
                }
                Ok(())
            }
            FromPlugin::StreamPiece(piece) => self.on_stream(name, piece.event.unwrap_or_default()),
            FromPlugin::OpenPool(offer) => {
                self.on_open_pool(name, offer, file);
                Ok(())
            }
            FromPlugin::ClosePool(close) => {
                self.on_close_pool(name, close.pool);
                Ok(())
            }
            FromPlugin::ReturnSlot(returned) => {
                self.on_return(name, returned.pool, returned.slot);
                Ok(())
            }
            FromPlugin::OpenAnswer(answer) => {
                let (key, sending) = (answer.repeat_key, answer.sending);
                let Some(unit) = self.action_unit(name, &key) else {
                    return Ok(());
                };
                let asked = self.disk.actions.get(&key).map(|action| action.sending);
                // Any other is no answer, and the unit is still asked.
                let (Some(mut answer), true) = (answer.answer, asked == Some(sending)) else {
                    return Ok(());
                };
                if let Answer::Ended(end) = &mut answer
                    && let Some(rule) = self.wrong_end_of(&key, sending, end)
                {
                    // It would answer the same after each start, and the action would never end.
                    self.learn(&key, sending, Answer::Unknown(Unknown {}))?;
                    self.breaks(name, rule);
                    return Ok(());
                }
                if matches!(answer, Answer::Running(_)) {
                    self.keep_running(name, &key);
                }
                self.learn(&key, sending, answer)?;
                self.answered(&unit, &key)
            }
            FromPlugin::ActionReport(report) => {
                if self.action_unit(name, &report.repeat_key).is_none() {
                    return Ok(());
                }
                let (key, sending) = (report.repeat_key, report.sending);
                match report.report {
                    Some(Report::Running(running)) => {
                        self.learn(&key, sending, Answer::Running(running))
                    }
                    Some(Report::Output(piece)) => self.on_output(&key, sending, piece),
                    Some(Report::Reached(to)) => self.on_reached(name, &key, sending, to.position),
                    Some(Report::Ended(mut end)) => {
                        match self.wrong_end_of(&key, sending, &mut end) {
                            Some(rule) => {
                                self.breaks(name, rule);
                                Ok(())
                            }
                            None => self.learn(&key, sending, Answer::Ended(end)),
                        }
                    }
                    Some(Report::NotStarted(not)) => {
                        if self.faults.has("believes-not-started")
                            && let Some(action) = self.disk.actions.get_mut(&key)
                        {
                            action.heard = false;
                        }
                        self.learn(&key, sending, Answer::NotStarted(not))
                    }
                    None => Ok(()),
                }
            }
            FromPlugin::ActionsForgotten(forgotten) => {
                for key in &forgotten.repeat_keys {
                    if self.disk.forget.get(key) == Some(&forgotten.unit) {
                        self.disk.forget.remove(key);
                        if let Some(start) = self.start_mut(name)
                            && start.halting.is_some()
                        {
                            start.let_go.insert(key.clone());
                        }
                    }
                }
                self.save()
            }
            // No spec that it takes has a checker.
            FromPlugin::Verdict(_) => Ok(()),
            FromPlugin::ActionsErased(erased) => self.on_erased(name, &erased),
            FromPlugin::SendAction(send) => self.on_send(name, send),
            FromPlugin::SendPiece(send) => {
                self.on_piece(name, send);
                Ok(())
            }
            FromPlugin::CancelAction(cancel) => {
                if !self.sent_by(name, &cancel.repeat_key) {
                    return Ok(());
                }
                self.cut_output(&cancel.repeat_key);
                self.stop(&cancel.repeat_key, EndReason::Cancel)?;
                self.save()?;
                self.send_stop(&cancel.repeat_key);
                Ok(())
            }
            FromPlugin::AskAction(ask) => {
                self.on_ask(name, &ask);
                Ok(())
            }
            FromPlugin::StateWrite(write) => self.on_write(name, write),
            FromPlugin::BrainReport(report) => {
                let state = BrainState {
                    brain: name.to_owned(),
                    activity: report.activity,
                    message: report.message,
                    cause: self.cause(report.cause),
                };
                if report.no_work {
                    self.workless.insert(name.to_owned());
                } else {
                    self.workless.remove(name);
                }
                self.brains.insert(name.to_owned(), state.clone());
                self.event(name, Data::Brain(state))
            }
            FromPlugin::ModelUseReport(used) => self.event(
                name,
                Data::ModelUsed(ModelUsed {
                    brain: name.to_owned(),
                    r#use: used.r#use,
                }),
            ),
        }
    }

    /// Why a connection may not say this end of this sending, if it may not.
    fn wrong_end_of(&self, key: &str, sending: u32, end: &mut End) -> Option<&'static str> {
        let placed = self.place(key, sending, end);
        let of_no_output = match end.reason() {
            EndReason::SenderGone => end.outcome() != Outcome::Cancelled,
            EndReason::Watchdog => end.outcome() != Outcome::Failed,
            _ => false,
        };
        let odd = of_no_output && !self.faults.has("takes-any-outcome");
        let odd = odd.then_some("an outcome that does not go with its reason");
        wrong_end(end)
            .or(odd)
            .or((!placed).then_some("an end that is not where its output can be"))
    }

    fn sent_by(&self, brain: &str, key: &str) -> bool {
        let action = self.disk.actions.get(key);
        action.is_some_and(|action| action.brain == brain)
    }

    fn on_halt_socket(&mut self, name: &str, message: HaltToCore) -> Result<(), FakeError> {
        let early = self.start_of(name).is_some_and(|s| s.hello.is_none());
        if early && message.message.is_some() && !self.faults.has("takes-early-halt") {
            self.breaks(name, "a message before the Hello");
            return Ok(());
        }
        match message.message {
            Some(halt_to_core::Message::HaltDone(done)) => {
                if let Some(start) = self.start_mut(name)
                    && start.halting.is_some_and(|(epoch, _)| done.epoch >= epoch)
                {
                    start.halting = None;
                }
                let handed = self.handed.get(name);
                if handed.is_some_and(|&epoch| done.epoch >= epoch) {
                    self.handed.remove(name);
                    self.keep_unstopped(name, &done);
                    self.tell_devices();
                }
                // The list counts for the halt that is in force.
                if done.epoch == self.halt_epoch && self.halted() {
                    self.unconfirmed(name, &done)?;
                }
                if let Some(start) = self.start_mut(name)
                    && start.halting.is_none()
                {
                    start.let_go.clear();
                }
                Ok(())
            }
            Some(halt_to_core::Message::RequestHalt(request)) => {
                let may = self.faults.has("halts-for-anyone")
                    || self
                        .spec
                        .plugins
                        .iter()
                        .any(|plugin| plugin.name == name && plugin.may_halt);
                if may {
                    self.halt(name, &request.reason)?;
                } else {
                    eprintln!("fake core: {name} may not halt the body");
                }
                Ok(())
            }
            None => Ok(()),
        }
    }

    /// Keeps the actions that a connection could not confirm to have stopped.
    fn unconfirmed(&mut self, name: &str, done: &HaltDone) -> Result<(), FakeError> {
        if self.faults.has("forgets-unconfirmed")
            || (done.unconfirmed.is_empty() && !done.more_unconfirmed)
        {
            return Ok(());
        }
        let connection = self.connection(name).is_some();
        let start = self
            .plugins
            .get(name)
            .and_then(|plugin| plugin.start.as_ref());
        let its_own = done.unconfirmed.iter().all(|stop| {
            if start.is_some_and(|start| start.let_go.contains(&stop.repeat_key)) {
                return true;
            }
            let action = self.disk.actions.get(&stop.repeat_key);
            let unit = action.map(|action| &action.unit);
            // One that it is being told to forget was its own.
            let unit = unit.or_else(|| self.disk.forget.get(&stop.repeat_key));
            let unit = unit.or_else(|| self.erasing(&stop.repeat_key));
            unit.is_some_and(|unit| {
                let held = self.units.get(unit);
                held.is_none_or(|unit| unit.plugin == name)
            })
        });
        let taken = connection && its_own && done.unconfirmed.len() <= 64;
        if !taken && !self.faults.has("takes-any-unconfirmed") {
            self.breaks(name, "its answer to a halt is not one");
            return Ok(());
        }
        if let Some(halt) = &mut self.disk.halt {
            for stop in &done.unconfirmed {
                let listed = |one: &UnconfirmedStop| one.repeat_key == stop.repeat_key;
                if !halt.unconfirmed.iter().any(listed) {
                    halt.unconfirmed.push(stop.clone());
                }
            }
            halt.more_unconfirmed |= done.more_unconfirmed;
        }
        self.save()
    }

    /// While it is halted, lists what may run on units that nobody answers for. The list is kept over
    /// a restart.
    fn list_unanswered(&mut self) -> Result<(), FakeError> {
        if !self.halted() || self.faults.has("lists-only-the-named") {
            return Ok(());
        }
        let Some(halt) = &mut self.disk.halt else {
            return Ok(());
        };
        for (key, action) in &self.disk.actions {
            let gone = action.unit != HOST && !self.units.contains_key(&action.unit);
            let listed = halt.unconfirmed.iter().any(|one| one.repeat_key == *key);
            if gone && action.is_unanswered() && !listed {
                halt.unconfirmed.push(UnconfirmedStop {
                    repeat_key: key.clone(),
                    reason: "nobody has said whether it runs".to_owned(),
                });
            }
        }
        self.save()
    }

    fn on_hello(&mut self, name: &str, hello: Hello) -> Result<(), FakeError> {
        let wanted = match self.spec_of(name) {
            Some(SpecRole::Brain(_)) => Role::Brain,
            _ => Role::Connection,
        };
        let is_brain = wanted == Role::Brain;
        let reason = if hello.contract != CONTRACT {
            "the contract is another"
        } else if hello.role() != wanted {
            "the spec gives it another role"
        } else {
            ""
        };
        let now_ns = self.now_ns();
        let run_id = self.run_id.clone();
        let Some(start) = self.start_mut(name) else {
            return Ok(());
        };
        if !reason.is_empty() {
            start.link.send(ToPlugin::HelloRefused(HelloRefused {
                reason: reason.to_owned(),
            }));
            reason.clone_into(&mut start.broke);
            self.end_plugin(name, 1000);
            return Ok(());
        }
        start.last_pong = Instant::now();
        start.hello = Some(hello);
        start.link.send(ToPlugin::Welcome(Welcome {
            run_id,
            now_ns,
            ping_every_ms: millis(PING_EVERY),
            lost_after_ms: millis(LOST_AFTER),
            features: Vec::new(),
        }));
        self.now_runs(name)?;
        if is_brain {
            self.greet_brain(name)?;
        }
        Ok(())
    }

    fn greet_brain(&mut self, name: &str) -> Result<(), FakeError> {
        self.brains.remove(name);
        let brain = self.disk.brains.entry(name.to_owned()).or_default();
        if brain.prefix.is_empty() {
            brain.prefix = format!("{}-", random_text(12));
        }
        let brain = brain.clone();
        self.save()?;
        self.tell(
            name,
            ToPlugin::BrainStart(BrainStart {
                key_prefix: brain.prefix,
                next_record: brain.last_record + 1,
            }),
        );
        if brain.snapshot_up_to > 0 {
            self.tell(
                name,
                ToPlugin::StateSnapshot(StateSnapshot {
                    last_record: brain.snapshot_up_to,
                    part: whole(brain.snapshot),
                }),
            );
        }
        for (number, record) in brain.records {
            self.tell(
                name,
                ToPlugin::StateRecord(StateRecord {
                    number,
                    part: whole(record),
                }),
            );
        }
        self.tell(name, ToPlugin::BodyState(self.body_state()));
        let devices = self.devices_of(name);
        self.tell(name, ToPlugin::DeviceList(devices.clone()));
        self.tell_latest(name, &devices.devices);
        for input in brain.inputs {
            self.tell(name, ToPlugin::Input(input));
        }
        for (key, action) in &self.disk.actions {
            if action.brain == name && action.stage() == Stage::Ended && !action.settled {
                self.tell(
                    name,
                    ToPlugin::ActionEnd(ActionEnd {
                        repeat_key: key.clone(),
                        end: action.end.clone(),
                    }),
                );
            }
        }
        self.tell(name, ToPlugin::CaughtUp(CaughtUp {}));
        Ok(())
    }

    fn body_state(&self) -> BodyState {
        BodyState {
            halted: self.halted(),
        }
    }

    fn devices_of(&self, brain: &str) -> DeviceList {
        let hello = self.start_of(brain).and_then(|start| start.hello.as_ref());
        let knows = |device: &Device| {
            let kind = device.kind.as_ref().map(|kind| kind.name.as_str());
            hello.is_some_and(|hello| hello.kinds.iter().any(|k| Some(k.name.as_str()) == kind))
        };
        let mut devices = Vec::new();
        if self.brain_of(HOST).as_deref() == Some(brain) {
            devices.push(self.host_text.clone());
        }
        for unit in self.units.values() {
            if self.brain_of(&unit.plugin).as_deref() == Some(brain) {
                devices.extend(unit.devices.iter().cloned().map(|device| Device {
                    reachable: unit.reachable && unit.ready && !self.is_handed(unit, &device.name),
                    ..device
                }));
            }
        }
        devices.retain(knows);
        DeviceList { devices }
    }

    fn is_handed(&self, unit: &UnitRun, device: &str) -> bool {
        self.handed.contains_key(&unit.plugin) || self.unstopped.values().any(|of| of == device)
    }

    fn tell_devices(&self) {
        for (name, plugin) in &self.plugins {
            let is_brain = matches!(self.spec_of(name), Some(SpecRole::Brain(_)));
            if is_brain && plugin.start.is_some() {
                self.tell(name, ToPlugin::DeviceList(self.devices_of(name)));
            }
        }
    }

    /// The last state events of devices that are new to this brain.
    fn tell_latest(&mut self, brain: &str, devices: &[Device]) {
        let newest = self.latest.clone();
        for (of, event) in newest {
            if devices.iter().any(|device| device.name == of.0) {
                self.show(brain, &of, event);
            }
        }
    }

    // Units.

    fn owns(&self, plugin: &str, unit: &str) -> bool {
        self.units.get(unit).is_some_and(|u| u.plugin == plugin)
    }

    fn action_unit(&self, plugin: &str, key: &str) -> Option<String> {
        let unit = &self.disk.actions.get(key)?.unit;
        let may = self.faults.has("takes-any-report") || self.owns(plugin, unit);
        may.then(|| unit.clone())
    }

    fn reach_of(&self, plugin: &str, said: Reach) -> Reach {
        let spec = self
            .connection(plugin)
            .map_or(Reach::Unspecified, |(reach, ..)| reach);
        if (spec as i32) > (said as i32) && !self.faults.has("takes-said-reach") {
            spec
        } else {
            said
        }
    }

    fn register(&mut self, plugin: &str, unit: RegisterUnit) {
        let refusal = self.look_at(plugin, &unit);
        if let Some((refusal, reason)) = refusal {
            self.refuse_unit(plugin, &unit.unit, refusal, &reason);
            return;
        }
        self.check_unit(plugin, unit.reach(), Checked::New(plugin.to_owned(), unit));
    }

    /// Asks the launcher whether the unit may be here.
    fn check_unit(&mut self, plugin: &str, said: Reach, what: Checked) {
        let unit = match &what {
            Checked::New(_, unit) => unit.unit.clone(),
            Checked::Again(unit) => unit.clone(),
        };
        let reach = self.reach_of(plugin, said).into();
        let id = self.request(Request::CheckUnit(CheckUnit { unit, reach }));
        self.checks.insert(id, what);
    }

    fn refuse_unit(&self, plugin: &str, unit: &str, refusal: UnitRefusal, reason: &str) {
        self.tell(
            plugin,
            ToPlugin::UnitRefused(UnitRefused {
                unit: unit.to_owned(),
                refusal: refusal.into(),
                reason: reason.to_owned(),
            }),
        );
    }

    fn look_at(&self, plugin: &str, unit: &RegisterUnit) -> Option<(UnitRefusal, String)> {
        let below = |name: &str, above: &str| {
            name.strip_prefix(above)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|last| !last.is_empty() && !last.contains('.'))
        };
        if unit.unit != plugin && !below(&unit.unit, plugin) {
            let reason = format!("{} is not a name of {plugin}", unit.unit);
            return Some((UnitRefusal::Name, reason));
        }
        if unit.reach() == Reach::Unspecified {
            let reason = "it does not say where it acts".to_owned();
            return Some((UnitRefusal::Reach, reason));
        }
        let mark = unit.identity.as_ref().map_or(0, |i| i.mark.len());
        if (1..16).contains(&mark) {
            let reason = "the mark of its identity has less than 16 bytes".to_owned();
            return Some((UnitRefusal::Unspecified, reason));
        }
        let mut names = BTreeSet::new();
        for device in &unit.devices {
            if !below(&device.name, &unit.unit) || !names.insert(&device.name) {
                let reason = format!("{} is not a name of the unit, or is twice", device.name);
                return Some((UnitRefusal::Name, reason));
            }
            let kind = device.kind.clone().unwrap_or_default();
            let Some(package) = self.kinds.get(&kind.name) else {
                let reason = format!("the kind {} is not known", kind.name);
                return Some((UnitRefusal::Kind, reason));
            };
            if (kind.minor != package.version.minor || kind.digest != package.version.digest)
                && !self.faults.has("takes-any-digest")
            {
                let reason = format!("{} has another digest than its package", kind.name);
                return Some((UnitRefusal::Kind, reason));
            }
            if let Some(form) = &package.values
                && DynamicMessage::decode(form.clone(), device.values.clone()).is_err()
            {
                let reason = format!("the values of {} cannot be read", device.name);
                return Some((UnitRefusal::Values, reason));
            }
            let takes_pieces = package
                .actions
                .values()
                .any(|action| action.piece.is_some());
            let max_ahead = device.limits.as_ref().map_or(0, |limits| limits.max_ahead);
            if takes_pieces != (max_ahead > 0) && !self.faults.has("takes-any-limit") {
                let reason = format!("the max_ahead of {} does not fit its kind", device.name);
                return Some((UnitRefusal::Values, reason));
            }
        }
        None
    }

    /// The lock that came for a unit of this reach, or why the unit may not be here.
    fn allowed(
        &self,
        reach: Reach,
        checked: UnitChecked,
        files: Vec<OwnedFd>,
    ) -> Result<Option<Outside>, String> {
        if !checked.allowed {
            return Err(checked.reason);
        }
        if reach != Reach::ThisMachine {
            return Ok(None);
        }
        let outside = Outside::received(files);
        if outside.is_none() && !self.faults.has("needs-no-lock") {
            return Err("the launcher gave no lock for it".to_owned());
        }
        Ok(outside.filter(|_| !self.faults.has("drops-the-lock")))
    }

    fn unit_checked(
        &mut self,
        id: u64,
        checked: UnitChecked,
        files: Vec<OwnedFd>,
    ) -> Result<(), FakeError> {
        let (plugin, unit) = match self.checks.remove(&id) {
            Some(Checked::New(plugin, unit)) => (plugin, unit),
            Some(Checked::Again(name)) => {
                let Some(run) = self.units.get(&name) else {
                    return Ok(());
                };
                let reach = self.reach_of(&run.plugin, run.reach);
                match self.allowed(reach, checked, files) {
                    Ok(outside) => {
                        if let Some(run) = self.units.get_mut(&name) {
                            run.outside = outside;
                        }
                    }
                    Err(reason) => self.take_out(&name, &reason)?,
                }
                return Ok(());
            }
            None => return Ok(()),
        };
        if self.start_of(&plugin).is_none() {
            // It ended meanwhile, so nobody would take the unit out again.
            return Ok(());
        }
        let reach = self.reach_of(&plugin, unit.reach());
        let outside = match self.allowed(reach, checked, files) {
            Ok(outside) => outside,
            Err(reason) => {
                self.refuse_unit(&plugin, &unit.unit, UnitRefusal::Reach, &reason);
                return Ok(());
            }
        };
        let epoch = self.epoch;
        let before = match self.units.get(&unit.unit) {
            Some(run) if self.faults.has("reuses-numbers") => run.devices.clone(),
            _ => Vec::new(),
        };
        let mut devices = Vec::new();
        for (at, offer) in unit.devices.iter().enumerate() {
            let number = before.get(at).map_or(self.next_number, |d| d.number);
            devices.push(Device {
                number,
                name: offer.name.clone(),
                unit: unit.unit.clone(),
                kind: offer.kind.clone(),
                values: offer.values.clone(),
                limits: offer.limits.clone(),
                more_lasting: offer.more_lasting.clone(),
                seen_on: offer.seen_on.clone(),
                epoch,
                reachable: true,
            });
            self.next_number += 1;
        }
        self.tell(
            &plugin,
            ToPlugin::UnitRegistered(UnitRegistered {
                unit: unit.unit.clone(),
                device_numbers: devices.iter().map(|device| device.number).collect(),
                epoch,
                slot_readers: pools::READERS,
            }),
        );
        self.event(
            &unit.unit,
            Data::Unit(UnitState {
                unit: unit.unit.clone(),
                registered: true,
                devices: devices.clone(),
                reason: String::new(),
            }),
        )?;
        self.compare_identity(&unit)?;
        let sendings = self.to_ask(&unit.unit);
        self.units.insert(
            unit.unit.clone(),
            UnitRun {
                plugin: plugin.clone(),
                reach: unit.reach(),
                outside,
                devices,
                reachable: true,
                asking: sendings.iter().map(|s| s.repeat_key.clone()).collect(),
                ask_until: Instant::now() + ANSWER_WITHIN,
                ready: false,
            },
        );
        self.away.remove(&unit.unit);
        self.tell(
            &plugin,
            ToPlugin::AskOpen(AskOpen {
                unit: unit.unit.clone(),
                sendings,
            }),
        );
        self.look_ready(&unit.unit)
    }

    fn compare_identity(&mut self, unit: &RegisterUnit) -> Result<(), FakeError> {
        let new = unit.identity.clone().unwrap_or_default();
        let old = self.disk.identities.insert(unit.unit.clone(), new.clone());
        let other = old.is_some_and(|old| old != new);
        for key in self.keys_of(&unit.unit) {
            let Some(action) = self.disk.actions.get_mut(&key) else {
                continue;
            };
            let open = action.stage() == Stage::Open;
            if other {
                action.ask_again = false;
                if open {
                    let end = uncertain(EndReason::OtherIdentity, "another thing has its name now");
                    self.finish(&key, end)?;
                }
                self.drop_if_done(&key);
            } else if open
                && ((new.mark.is_empty() && !self.faults.has("asks-without-mark"))
                    || !action.lookup)
            {
                self.finish(&key, uncertain(EndReason::NoLookup, "nobody can tell"))?;
            }
        }
        self.save()
    }

    fn keys_of(&self, unit: &str) -> Vec<String> {
        self.disk
            .actions
            .iter()
            .filter(|(_, action)| action.unit == unit)
            .map(|(key, _)| key.clone())
            .collect()
    }

    fn to_ask(&self, unit: &str) -> Vec<OpenSending> {
        self.disk
            .actions
            .iter()
            .filter(|(_, action)| action.unit == unit && action.is_unanswered() && action.lookup)
            .map(|(key, action)| OpenSending {
                repeat_key: key.clone(),
                sending: action.sending,
                device: action.device.clone(),
                r#type: action.r#type.clone(),
                output_from: self.output_to.get(key).copied().unwrap_or(0),
            })
            .collect()
    }

    fn answered(&mut self, unit: &str, key: &str) -> Result<(), FakeError> {
        if let Some(run) = self.units.get_mut(unit) {
            run.asking.remove(key);
        }
        self.look_ready(unit)
    }

    /// When all is answered, the brains may use the unit.
    fn look_ready(&mut self, unit: &str) -> Result<(), FakeError> {
        let Some(run) = self.units.get_mut(unit) else {
            return Ok(());
        };
        if run.ready || !run.asking.is_empty() {
            return Ok(());
        }
        run.ready = true;
        self.send_forget(unit);
        self.send_erase(unit);
        self.tell_devices();
        Ok(())
    }

    fn send_forget(&self, unit: &str) {
        let keys: Vec<_> = self
            .disk
            .forget
            .iter()
            .filter(|(_, of)| *of == unit)
            .map(|(key, _)| key.clone())
            .collect();
        if let Some(run) = self.units.get(unit)
            && run.reachable
            && !keys.is_empty()
        {
            self.tell(
                &run.plugin,
                ToPlugin::ForgetActions(ForgetActions {
                    unit: unit.to_owned(),
                    repeat_keys: keys,
                }),
            );
        }
    }

    fn on_reach(&mut self, plugin: &str, unit: &str, reachable: bool) -> Result<(), FakeError> {
        if !self.owns(plugin, unit) || self.faults.has("ignores-reach") {
            return Ok(());
        }
        if let Some(run) = self.units.get_mut(unit) {
            run.reachable = reachable;
        }
        if reachable {
            self.away.remove(unit);
            for key in self.keys_of(unit) {
                self.send_stop(&key);
            }
            self.send_forget(unit);
            self.send_erase(unit);
        } else {
            self.away.insert(unit.to_owned(), Instant::now());
        }
        self.tell_devices();
        Ok(())
    }

    /// The unit may not stay. Its connection is told.
    fn take_out(&mut self, name: &str, reason: &str) -> Result<(), FakeError> {
        if let Some(run) = self.units.get(name) {
            let unit = name.to_owned();
            self.tell(&run.plugin, ToPlugin::UnitTakenOut(UnitTakenOut { unit }));
        }
        self.unit_gone(name, reason)
    }

    /// The numbers of a unit are dead.
    fn unit_gone(&mut self, name: &str, reason: &str) -> Result<(), FakeError> {
        let Some(unit) = self.units.remove(name) else {
            return Ok(());
        };
        self.away
            .entry(name.to_owned())
            .or_insert_with(Instant::now);
        for device in &unit.devices {
            self.close_pools_of(&device.name);
            self.latest.retain(|(of, _), _| *of != device.name);
        }
        for key in self.keys_of(name) {
            let action = self.disk.actions.get(&key);
            if action.is_some_and(|a| a.stage() == Stage::Open && !a.lookup) {
                self.finish(&key, uncertain(EndReason::NoLookup, "nobody can tell"))?;
            }
        }
        self.event(
            name,
            Data::Unit(UnitState {
                unit: name.to_owned(),
                registered: false,
                devices: Vec::new(),
                reason: reason.to_owned(),
            }),
        )?;
        self.list_unanswered()?;
        self.tell_devices();
        Ok(())
    }

    fn on_stream(
        &mut self,
        plugin: &str,
        mut event: adam_contract::core::v1alpha1::StreamEvent,
    ) -> Result<(), FakeError> {
        let found = self
            .units
            .values()
            .filter(|unit| unit.plugin == plugin)
            .flat_map(|unit| &unit.devices)
            .find(|device| device.number == event.device_number);
        let Some(device) = found else { return Ok(()) };
        let name = device.name.clone();
        let stream = format!("{name}/{}", event.stream);
        let trusted = self.faults.has("trusts-every-stream")
            || self
                .connection(plugin)
                .is_some_and(|(.., trusted)| trusted.contains(&stream));
        event.arrived_ns = self.now_ns();
        event.trust = if trusted {
            Trust::Trusted
        } else {
            Trust::Untrusted
        }
        .into();
        let of = (name, event.stream.clone());
        event.slot = match self.slot_of(plugin, &of, &event) {
            Ok(slot) => slot,
            Err(rule) => {
                self.breaks(plugin, rule);
                return Ok(());
            }
        };
        let before = self.latest.insert(of.clone(), event.clone());
        // No host is told where a picture is.
        let told = adam_contract::core::v1alpha1::StreamEvent {
            slot: None,
            ..event.clone()
        };
        self.event(&of.0, Data::Stream(told))?;
        if let Some(brain) = self.brain_of(plugin) {
            self.show(&brain, &of, event);
        }
        self.look_free(before.and_then(|event| event.slot));
        Ok(())
    }

    // Actions.

    fn on_send(&mut self, brain: &str, send: SendAction) -> Result<(), FakeError> {
        match self.look_at_action(brain, &send) {
            Err(Some((refusal, reason))) => {
                self.tell(
                    brain,
                    ToPlugin::ActionRefused(ActionRefused {
                        repeat_key: send.repeat_key,
                        refusal: refusal.into(),
                        reason: reason.to_owned(),
                    }),
                );
                Ok(())
            }
            Err(None) => {
                self.tell_state(brain, &send.repeat_key);
                Ok(())
            }
            Ok((device, content)) => self.accept(brain, send, &device, content),
        }
    }

    /// The device and the content of an action that may go, or the refusal, or nothing when the brain
    /// is told what is known of it instead.
    fn look_at_action(
        &self,
        brain: &str,
        send: &SendAction,
    ) -> Result<(Device, ActionContent), Option<(Refusal, &'static str)>> {
        let refuse = |refusal, reason| Err(Some((refusal, reason)));
        let prefix = self.disk.brains.get(brain).map(|b| b.prefix.as_str());
        if !is_repeat_key(&send.repeat_key)
            || !prefix.is_some_and(|prefix| send.repeat_key.starts_with(prefix))
        {
            return refuse(Refusal::Invalid, "the repeat key is not one of this brain");
        }
        if let Some(known) = self.disk.actions.get(&send.repeat_key) {
            if known.content != send.content {
                return refuse(Refusal::KeyUsed, "the key was used for other content");
            }
            if known.stage() != Stage::NotStarted {
                return Err(None);
            }
        }
        if send.run_id != self.run_id {
            return refuse(Refusal::Invalid, "the action is from another run");
        }
        if self.halted() {
            return refuse(Refusal::Halted, "the body is halted");
        }
        let unit = self
            .units
            .values()
            .find(|unit| unit.devices.iter().any(|d| d.number == send.device_number));
        let device = if send.device_number == self.host_text.number {
            Some(&self.host_text)
        } else {
            unit.and_then(|u| u.devices.iter().find(|d| d.number == send.device_number))
        };
        let Some(device) = device else {
            return refuse(Refusal::Gone, "the device's number is dead");
        };
        let connection = unit.map_or(HOST, |unit| unit.plugin.as_str());
        if self.brain_of(connection).as_deref() != Some(brain)
            && !self.faults.has("takes-any-holder")
        {
            return refuse(Refusal::NotHeld, "another brain holds the device");
        }
        if send.epoch != device.epoch {
            return refuse(Refusal::OldEpoch, "the epoch is over");
        }
        let asked = |unit: &UnitRun| !unit.ready && !self.faults.has("sends-while-asking");
        let handed = |unit: &UnitRun| self.is_handed(unit, &device.name);
        if unit.is_some_and(|unit| !unit.reachable || asked(unit) || handed(unit)) {
            return refuse(Refusal::Away, "the unit is away or still asked");
        }
        let Ok(content) = ActionContent::decode(send.content.clone()) else {
            return refuse(Refusal::Invalid, "the content cannot be read");
        };
        if content.device != device.name && !self.faults.has("takes-wrong-name") {
            return refuse(Refusal::Gone, "the number belongs to another device");
        }
        if !(1..=600_000).contains(&send.valid_for_ms) && !self.faults.has("takes-any-validity") {
            return refuse(Refusal::Invalid, "it is valid for no time, or for too long");
        }
        if self.rule(device, &content.r#type).is_none() {
            return refuse(Refusal::NoSuchType, "the kind has no such action type");
        }
        let limit = device
            .limits
            .as_ref()
            .map_or(0, |limits| limits.max_open_actions);
        let open = self
            .disk
            .actions
            .values()
            .filter(|action| action.device == device.name && action.stage() == Stage::Open);
        let most = if limit == 0 { 64 } else { limit };
        if open.count() >= usize::try_from(most).unwrap_or(usize::MAX)
            && !self.faults.has("takes-any-number-of-actions")
        {
            return refuse(Refusal::TooManyOpen, "too many actions are open");
        }
        Ok((device.clone(), content))
    }

    fn rule(&self, device: &Device, action: &str) -> Option<&adam_contract::kind::Action> {
        self.kinds
            .get(&device.kind.as_ref()?.name)?
            .actions
            .get(action)
    }

    fn accept(
        &mut self,
        brain: &str,
        send: SendAction,
        device: &Device,
        content: ActionContent,
    ) -> Result<(), FakeError> {
        let key = send.repeat_key;
        let rule = self.rule(device, &content.r#type);
        let intent = rule.is_none_or(adam_contract::kind::Action::needs_intent);
        let lookup = rule.is_some_and(|action| action.rule.end_can_be_looked_up);
        let flows = rule.is_some_and(|action| action.piece.is_some());
        let sending = self.disk.actions.get(&key).map_or(0, |a| a.sending) + 1;
        self.disk.actions.insert(
            key.clone(),
            Action {
                brain: brain.to_owned(),
                unit: device.unit.clone(),
                device: device.name.clone(),
                r#type: content.r#type.clone(),
                content: send.content.to_vec(),
                sending,
                lookup,
                intent,
                ..Action::default()
            },
        );
        self.disk.forget.remove(&key);
        self.note_unit(brain, &device.unit);
        self.output_to.remove(&key);
        if flows {
            self.outputs
                .insert(key.clone(), Output::of(device, sending));
        }
        self.save()?;
        self.tell(
            brain,
            ToPlugin::ActionAccepted(ActionAccepted {
                repeat_key: key.clone(),
                sending,
            }),
        );
        let long = content.arguments.len() > 64 * 1024;
        self.event(
            "core",
            Data::ActionSent(ActionSent {
                brain: brain.to_owned(),
                repeat_key: key.clone(),
                sending,
                content: Some(ActionContent {
                    arguments: if long {
                        bytes::Bytes::new()
                    } else {
                        content.arguments.clone()
                    },
                    ..content.clone()
                }),
                cut: long,
            }),
        )?;
        let late_ms = if self.faults.has("expires-late") {
            3_600_000
        } else {
            0
        };
        let valid_ns = (i64::from(send.valid_for_ms) + late_ms) * 1_000_000;
        let act = Act {
            content: send.content,
            envelope: Some(Envelope {
                run_id: self.run_id.clone(),
                device_number: device.number,
                epoch: device.epoch,
                expires_ns: self.now_ns().saturating_add(valid_ns),
                repeat_key: key.clone(),
                sending,
            }),
        };
        if device.unit == HOST {
            // The core is the receiver here, so it makes the receiver's check.
            let mut receiver = Receiver::new(self.run_id.clone());
            let text = Arc::clone(&self.text);
            receiver.add(device.number, HOST_TEXT, text, device.epoch);
            let end = match receiver.check(&act, self.now_ns()) {
                Ok(action) => {
                    let mut say = Say::decode(action.arguments).unwrap_or_default();
                    say.cause = self.cause(say.cause);
                    self.event(
                        HOST_TEXT,
                        Data::Said(Said {
                            brain: brain.to_owned(),
                            repeat_key: key.clone(),
                            say: Some(say),
                        }),
                    )?;
                    End {
                        outcome: Outcome::Done.into(),
                        ..End::default()
                    }
                }
                Err(refused) => match refused.report {
                    Some(Report::Ended(end)) => end,
                    _ => End::default(),
                },
            };
            return self.finish(&key, end);
        }
        let plugin = self.units.get(&device.unit).map(|unit| unit.plugin.clone());
        if let Some(plugin) = plugin {
            self.tell(&plugin, ToPlugin::Act(act));
        }
        Ok(())
    }

    /// What a connection says of a sending, asked or not.
    fn learn(&mut self, key: &str, sending: u32, answer: Answer) -> Result<(), FakeError> {
        let Some(action) = self.disk.actions.get_mut(key) else {
            return Ok(());
        };
        if action.sending != sending {
            return Ok(());
        }
        if action.stage() == Stage::Open {
            return match answer {
                Answer::Ended(end) => self.finish(key, end),
                Answer::Unknown(_) => self.finish(
                    key,
                    uncertain(EndReason::Unknown, "the connection cannot tell"),
                ),
                Answer::Running(running) => {
                    action.heard = true;
                    let brain = action.brain.clone();
                    self.save()?;
                    self.tell_action(&brain, key, State::Running(running));
                    self.send_stop(key);
                    Ok(())
                }
                Answer::NotStarted(_) if action.heard => {
                    let message = "the thing has forgotten an action that ran";
                    self.finish(key, uncertain(EndReason::MemoryLost, message))
                }
                Answer::NotStarted(_) if action.is_stopped() => {
                    let end = End {
                        outcome: Outcome::Cancelled.into(),
                        reason: action.stop,
                        message: "it was stopped before it started".to_owned(),
                        ..End::default()
                    };
                    self.finish(key, end)
                }
                Answer::NotStarted(not) => {
                    action.set_stage(Stage::NotStarted);
                    let brain = action.brain.clone();
                    if !self.faults.has("keeps-what-never-started")
                        && let Some(output) = self.outputs.remove(key)
                    {
                        self.room_for(output.plugin());
                    }
                    self.save()?;
                    self.tell_action(&brain, key, State::NotStarted(not));
                    Ok(())
                }
            };
        }
        if !action.is_unanswered() {
            return Ok(());
        }
        let brain = action.brain.clone();
        let late = match answer {
            Answer::Running(running) => {
                let told = std::mem::replace(&mut action.told_late, true);
                self.save()?;
                self.send_stop(key);
                if told {
                    return Ok(());
                }
                late_answer::Answer::Running(running)
            }
            Answer::Ended(end) if end.outcome() != Outcome::Uncertain => {
                action.ask_again = false;
                late_answer::Answer::Ended(end)
            }
            Answer::NotStarted(not) => {
                action.ask_again = false;
                late_answer::Answer::NotStarted(not)
            }
            Answer::Ended(_) | Answer::Unknown(_) => {
                action.ask_again = false;
                self.drop_if_done(key);
                return self.save();
            }
        };
        let late = LateAnswer {
            repeat_key: key.to_owned(),
            answer: Some(late),
        };
        self.drop_if_done(key);
        self.event(
            "core",
            Data::ActionLearned(ActionLearned {
                answer: Some(late.clone()),
            }),
        )?;
        self.add_input(&brain, input::What::LateAnswer(late))?;
        Ok(())
    }

    fn finish(&mut self, key: &str, mut end: End) -> Result<(), FakeError> {
        if end.ended_ns == 0 {
            end.ended_ns = self.now_ns();
        }
        self.output_ends(key, &mut end);
        let Some(action) = self.disk.actions.get_mut(key) else {
            return Ok(());
        };
        action.set_stage(Stage::Ended);
        action.end = Some(end.clone());
        action.ask_again = matches!(end.reason(), EndReason::NoAnswer | EndReason::AwayTooLong);
        let brain = action.brain.clone();
        self.save()?;
        let cut = end.detail.len() > 64 * 1024;
        let shown = End {
            detail: if cut {
                bytes::Bytes::new()
            } else {
                end.detail.clone()
            },
            ..end.clone()
        };
        self.event(
            "core",
            Data::ActionEnded(ActionEnded {
                repeat_key: key.to_owned(),
                end: Some(shown),
                cut,
            }),
        )?;
        self.tell(
            &brain,
            ToPlugin::ActionEnd(ActionEnd {
                repeat_key: key.to_owned(),
                end: Some(end),
            }),
        );
        Ok(())
    }

    /// An action whose end the brain holds, and of which nothing more can be learned, is let go.
    fn drop_if_done(&mut self, key: &str) {
        let done = self
            .disk
            .actions
            .get(key)
            .is_some_and(|action| action.settled && !action.is_unanswered());
        if done && let Some(action) = self.disk.actions.remove(key) {
            self.output_to.remove(key);
            if action.unit != HOST {
                self.disk.forget.insert(key.to_owned(), action.unit);
            }
        }
    }

    fn on_output(&mut self, key: &str, sending: u32, piece: OutputPiece) -> Result<(), FakeError> {
        let Some(action) = self.disk.actions.get_mut(key) else {
            return Ok(());
        };
        if action.sending != sending || !action.is_unanswered() {
            return Ok(());
        }
        let brain = action.brain.clone();
        if !std::mem::replace(&mut action.heard, true) {
            self.save()?;
        }
        self.output_to.insert(key.to_owned(), piece.next_offset);
        self.event(
            "core",
            Data::ActionOutput(ActionPiece {
                repeat_key: key.to_owned(),
                piece: Some(piece.clone()),
            }),
        )?;
        self.tell(
            &brain,
            ToPlugin::ActionOutput(ActionOutput {
                repeat_key: key.to_owned(),
                piece: Some(piece),
            }),
        );
        Ok(())
    }

    fn tell_action(&self, brain: &str, key: &str, state: State) {
        self.tell(
            brain,
            ToPlugin::ActionState(ActionState {
                repeat_key: key.to_owned(),
                state: Some(state),
            }),
        );
    }

    fn tell_state(&self, brain: &str, key: &str) {
        let state = match self.disk.actions.get(key) {
            None => State::NotStarted(NotStarted {}),
            Some(action) => match action.stage() {
                Stage::Ended => State::Ended(action.end.clone().unwrap_or_default()),
                Stage::NotStarted => State::NotStarted(NotStarted {}),
                Stage::Open if action.heard => State::Running(Running::default()),
                Stage::Open => State::NotKnownYet(NotKnownYet {}),
            },
        };
        self.tell_action(brain, key, state);
    }

    fn on_ask(&self, brain: &str, ask: &AskAction) {
        if !self.sent_by(brain, &ask.repeat_key) {
            self.tell_action(brain, &ask.repeat_key, State::NotStarted(NotStarted {}));
            return;
        }
        self.tell_state(brain, &ask.repeat_key);
        let Some(action) = self.disk.actions.get(&ask.repeat_key) else {
            return;
        };
        if action.stage() == Stage::Open
            && action.heard
            && let Some(unit) = self.units.get(&action.unit)
        {
            self.tell(
                &unit.plugin,
                ToPlugin::FollowOutput(FollowOutput {
                    unit: action.unit.clone(),
                    repeat_key: ask.repeat_key.clone(),
                    sending: action.sending,
                    from_offset: ask.output_from,
                }),
            );
        }
    }

    // Stops.

    /// Notes that an action is to be stopped, if something of it may run.
    fn stop(&mut self, key: &str, why: EndReason) -> Result<(), FakeError> {
        if let Some(action) = self.disk.actions.get_mut(key)
            && action.is_unanswered()
            && !action.is_stopped()
        {
            action.set_stop(why);
        }
        Ok(())
    }

    /// Tells the connection of a stop that is not carried out yet.
    fn send_stop(&self, key: &str) {
        let Some(action) = self.disk.actions.get(key) else {
            return;
        };
        let Some(unit) = self.units.get(&action.unit) else {
            return;
        };
        if !action.is_stopped() || !action.is_unanswered() || !unit.reachable {
            return;
        }
        self.tell(
            &unit.plugin,
            ToPlugin::CancelSending(CancelSending {
                unit: action.unit.clone(),
                repeat_key: key.to_owned(),
                sending: action.sending,
                halt: action.stop() == EndReason::Halt,
            }),
        );
    }

    fn halt(&mut self, by: &str, reason: &str) -> Result<u64, FakeError> {
        self.epoch += 1;
        let epoch = self.epoch;
        self.halt_epoch = epoch;
        self.host_text.epoch = epoch;
        for unit in self.units.values_mut() {
            for device in &mut unit.devices {
                device.epoch = epoch;
            }
        }
        let until = Instant::now() + HALT_WITHIN;
        for plugin in self.plugins.values_mut() {
            if let Some(start) = &mut plugin.start
                && start.hello.is_some()
            {
                start.halting = Some((epoch, until));
                start
                    .link
                    .send_halt(halt_to_plugin::Message::Halt(Halt { epoch }));
            }
        }
        let was_halted = self.halted();
        let before = self.disk.halt.take().unwrap_or_default();
        let state = HaltState {
            halted: true,
            by: by.to_owned(),
            reason: reason.to_owned(),
            number: before.number + 1,
            unconfirmed: before.unconfirmed,
            ..HaltState::default()
        };
        self.disk.halt = Some(state.clone());
        self.list_unanswered()?;
        let keys: Vec<_> = self.disk.actions.keys().cloned().collect();
        for key in &keys {
            let open = self
                .disk
                .actions
                .get(key)
                .is_some_and(|action| action.stage() == Stage::Open);
            if open || !self.faults.has("halts-only-open") {
                self.stop(key, EndReason::Halt)?;
            }
        }
        self.save()?;
        for key in &keys {
            self.send_stop(key);
        }
        self.event("core", Data::Halt(state.clone()))?;
        if !was_halted {
            for brain in self.brain_names() {
                let halted = BodyHalted {
                    by: by.to_owned(),
                    reason: reason.to_owned(),
                };
                self.add_input(&brain, input::What::Halted(halted))?;
                self.tell(&brain, ToPlugin::BodyState(self.body_state()));
            }
        }
        self.tell_devices();
        Ok(state.number)
    }

    fn brain_names(&self) -> Vec<String> {
        self.spec
            .plugins
            .iter()
            .filter(|plugin| matches!(plugin.role, Some(SpecRole::Brain(_))))
            .map(|plugin| plugin.name.clone())
            .collect()
    }

    // The brain's state.

    fn add_input(&mut self, brain: &str, what: input::What) -> Result<u64, FakeError> {
        let at_ns = self.now_ns();
        let kept = self.disk.brains.entry(brain.to_owned()).or_default();
        kept.last_input += 1;
        let input = Input {
            number: kept.last_input,
            at_ns,
            what: Some(what),
        };
        kept.inputs.push(input.clone());
        self.save()?;
        self.event(
            "core",
            Data::Input(InputTaken {
                brain: brain.to_owned(),
                input: Some(input.clone()),
            }),
        )?;
        let number = input.number;
        self.tell(brain, ToPlugin::Input(input));
        Ok(number)
    }

    fn on_write(&mut self, name: &str, write: StateWrite) -> Result<(), FakeError> {
        let part = write.part.unwrap_or_default();
        let buffer = self.parts.entry(name.to_owned()).or_default();
        buffer.extend_from_slice(&part.data);
        if !part.last {
            return Ok(());
        }
        let content = std::mem::take(buffer);
        let Some(what) = write.what else {
            return Ok(());
        };
        let result = match what {
            What::Record(number) => self.write_record(
                name,
                number,
                content,
                &write.held_inputs,
                &write.settled_keys,
            ),
            What::SnapshotUpTo(last) => self.write_snapshot(name, last, content),
        };
        let message = match result {
            Ok(()) => {
                self.save()?;
                let what = match what {
                    What::Record(number) => state_stored::What::Record(number),
                    What::SnapshotUpTo(last) => state_stored::What::SnapshotUpTo(last),
                };
                ToPlugin::StateStored(StateStored { what: Some(what) })
            }
            Err((refusal, reason)) => {
                let what = match what {
                    What::Record(number) => state_refused::What::Record(number),
                    What::SnapshotUpTo(last) => state_refused::What::SnapshotUpTo(last),
                };
                ToPlugin::StateRefused(StateRefused {
                    what: Some(what),
                    refusal: refusal.into(),
                    reason,
                })
            }
        };
        self.tell(name, message);
        let units: BTreeSet<_> = self.disk.forget.values().cloned().collect();
        for unit in units {
            self.send_forget(&unit);
        }
        Ok(())
    }

    fn write_record(
        &mut self,
        name: &str,
        number: u64,
        content: Vec<u8>,
        inputs: &[u64],
        settled: &[String],
    ) -> Result<(), (StateRefusal, String)> {
        let settled: Vec<_> = settled.iter().filter(|k| self.sent_by(name, k)).collect();
        let settled = settled.as_slice();
        for key in settled {
            let stage = self.disk.actions.get(*key).map(Action::stage);
            let open = stage == Some(Stage::Open)
                || (stage == Some(Stage::NotStarted) && self.faults.has("keeps-not-started"));
            if open {
                let reason = format!("the action {key} is open");
                return Err((StateRefusal::OpenKey, reason));
            }
        }
        let brain = self.disk.brains.entry(name.to_owned()).or_default();
        if number <= brain.last_record {
            if brain.records.get(&number) == Some(&content) {
                return Ok(());
            }
            let reason = format!("record {number} is there with other content");
            return Err((StateRefusal::Number, reason));
        }
        if number != brain.last_record + 1 {
            let reason = format!("record {} is the next", brain.last_record + 1);
            return Err((StateRefusal::Number, reason));
        }
        brain.last_record = number;
        brain.records.insert(number, content);
        brain.inputs.retain(|input| !inputs.contains(&input.number));
        for key in settled {
            if let Some(action) = self.disk.actions.get_mut(*key) {
                action.settled = true;
            }
            self.drop_if_done(key);
        }
        Ok(())
    }

    fn write_snapshot(
        &mut self,
        name: &str,
        last: u64,
        content: Vec<u8>,
    ) -> Result<(), (StateRefusal, String)> {
        let brain = self.disk.brains.entry(name.to_owned()).or_default();
        if last != brain.last_record {
            let reason = format!("record {} is the last", brain.last_record);
            return Err((StateRefusal::Number, reason));
        }
        brain.snapshot = content;
        brain.snapshot_up_to = last;
        brain.records.clear();
        Ok(())
    }

    // The host.

    fn on_call(&mut self, call: Call) -> Result<(), FakeError> {
        // A caller that is gone needs no answer.
        match call {
            Call::Info(reply) => {
                let mut kinds: Vec<_> = Package::common()?
                    .into_iter()
                    .map(|package| package.version)
                    .collect();
                kinds.sort_by(|a, b| a.name.cmp(&b.name));
                let _ = reply.send(Ok(GetInfoResponse {
                    version: format!("fake {}", env!("CARGO_PKG_VERSION")),
                    contracts: vec!["adam.body.v1alpha1".to_owned(), CONTRACT.to_owned()],
                    features: Vec::new(),
                    kinds,
                }));
            }
            Call::Configure(request, reply) => {
                let _ = reply.send(self.configure(&request)?);
            }
            Call::Say(request, reply) => {
                let _ = reply.send(self.say(&request)?);
            }
            Call::Cancel(request, reply) => {
                let _ = reply.send(self.cancel(&request)?);
            }
            Call::Forget(request, reply) => self.forget(&request, reply)?,
            Call::Halt(request, reply) => {
                let cut = request.reason.floor_char_boundary(MAX_REASON);
                let number = self.halt(HOST, &request.reason[..cut])?;
                let _ = reply.send(Ok(HaltResponse { number }));
            }
            Call::Resume(request, reply) => {
                let _ = reply.send(self.resume(request.number)?);
            }
            Call::Attach(connection, reply) => {
                let _ = reply.send(self.attach(&connection)?);
            }
            Call::Status(reply) => {
                let _ = reply.send(Ok(GetStatusResponse {
                    status: Some(self.status()),
                }));
            }
        }
        Ok(())
    }

    fn configure(
        &mut self,
        request: &ConfigureRequest,
    ) -> Result<Result<ConfigureResponse, RpcStatus>, FakeError> {
        let revision = self.disk.revision;
        if revision > 0 && self.disk.spec == request.spec {
            return Ok(Ok(ConfigureResponse { revision }));
        }
        if request.replaces != 0 && request.replaces != revision {
            let message = format!("revision {revision} is in force");
            return Ok(Err(RpcStatus::failed_precondition(message)));
        }
        let (spec, kinds) = match spec::read(&request.spec, &self.folder, &self.faults) {
            Ok(read) => read,
            Err(wrong) => return Ok(Err(RpcStatus::invalid_argument(wrong))),
        };
        self.disk.spec = request.spec.to_vec();
        self.disk.revision += 1;
        self.save()?;
        let revision = self.disk.revision;
        let (before, before_host) = (self.holders(), self.brain_of(HOST));
        let old = std::mem::replace(&mut self.spec, spec);
        self.kinds = kinds;
        self.event("core", Data::Spec(SpecChanged { revision }))?;
        let changed: Vec<_> = self
            .plugins
            .keys()
            .filter(|name| {
                let of = |spec: &Spec| spec.plugins.iter().find(|p| p.name == **name).cloned();
                let held = |spec: &Spec| {
                    let mut all = spec.host_connections.iter();
                    all.find(|held| held.name == **name).cloned()
                };
                let limited = old.internet_limited != self.spec.internet_limited;
                let is_connection = held(&old).is_some()
                    || of(&old).is_some_and(|p| matches!(p.role, Some(SpecRole::Connection(_))));
                // A connection starts with the kinds.
                let other_kinds = old.kinds != self.spec.kinds
                    && is_connection
                    && !self.faults.has("keeps-old-kinds");
                other_kinds
                    || held(&old) != held(&self.spec)
                    || of(&old) != of(&self.spec)
                    || (limited && of(&old).is_some())
            })
            .cloned()
            .collect();
        for name in changed {
            if let Some(plugin) = self.plugins.get_mut(&name) {
                plugin.not_before = None;
                plugin.failures = 0;
            }
            if let Some(start) = self.start_mut(&name) {
                "the spec changed".clone_into(&mut start.why);
            } else if self.spec_of(&name).is_none() && self.held(&name).is_none() {
                self.plugins.remove(&name);
            }
            self.end_plugin(&name, 1000);
        }
        if before_host.is_some() && self.brain_of(HOST).is_some_and(|b| Some(b) != before_host) {
            self.epoch += 1;
            self.host_text.epoch = self.epoch;
        }
        let handed = self.hand_over(&before);
        self.start_missing()?;
        let early = self.faults.has("tells-state-before-the-list");
        if !early {
            self.tell_devices();
        }
        let units = self.units.values();
        let units = units.filter(|unit| handed.contains(&unit.plugin));
        let over: Vec<_> = units
            .filter_map(|unit| Some((self.brain_of(&unit.plugin)?, unit.devices.clone())))
            .filter(|_| !self.faults.has("forgets-state-at-a-hand-over"))
            .collect();
        for (brain, devices) in over {
            self.tell_latest(&brain, &devices);
        }
        if early {
            self.tell_devices();
        }
        Ok(Ok(ConfigureResponse { revision }))
    }

    /// The brain of the spec that a call names.
    fn brain_named(&self, name: &str) -> Result<String, RpcStatus> {
        let brains = self.brain_names();
        match (name, brains.as_slice()) {
            ("", [one]) => Ok(one.clone()),
            ("", []) => Err(RpcStatus::invalid_argument("the spec has no brain")),
            ("", _) => Err(RpcStatus::invalid_argument("name the brain")),
            _ if brains.iter().any(|brain| brain == name) => Ok(name.to_owned()),
            _ => Err(RpcStatus::not_found("the body has no such brain")),
        }
    }

    /// The brain that a call names, and the input that the same call became before.
    fn find_brain(
        &self,
        name: &str,
        key: &str,
        request: &[u8],
    ) -> Result<(String, Option<u64>), RpcStatus> {
        if self.disk.revision == 0 && !self.faults.has("knows-no-brain-while-starting") {
            return Err(RpcStatus::unavailable(
                "the body is starting: it has no spec yet",
            ));
        }
        let brain = self.brain_named(name)?;
        if key.is_empty() || key.len() > 128 {
            return Err(RpcStatus::invalid_argument("the key has 1 to 128 bytes"));
        }
        let asked = self
            .disk
            .brains
            .get(&brain)
            .and_then(|kept| kept.host_keys.get(key));
        match asked {
            Some(asked) if !asked.request.is_empty() && asked.request != request => Err(
                RpcStatus::invalid_argument("the key was used for another call"),
            ),
            asked => Ok((brain, asked.map(|asked| asked.input))),
        }
    }

    fn host_input(
        &mut self,
        brain: &str,
        key: &str,
        request: Vec<u8>,
        what: input::What,
    ) -> Result<u64, FakeError> {
        let kept = self.disk.brains.entry(brain.to_owned()).or_default();
        let input = kept.last_input + 1;
        // In the same write as the input.
        kept.host_keys
            .insert(key.to_owned(), Asked { request, input });
        self.add_input(brain, what)
    }

    fn say(&mut self, request: &SayRequest) -> Result<Result<SayResponse, RpcStatus>, FakeError> {
        let bytes = request.encode_to_vec();
        let (brain, known) = match self.find_brain(&request.brain, &request.key, &bytes) {
            Ok(found) => found,
            Err(status) => return Ok(Err(status)),
        };
        if let Some(input) = known {
            return Ok(Ok(SayResponse { input }));
        }
        if let Some(wrong) = wrong_text(request) {
            return Ok(Err(RpcStatus::invalid_argument(wrong)));
        }
        let trusted = self.faults.has("trusts-every-text")
            || self.spec.routes.iter().any(|route| {
                route.connection == HOST && route.trusted_sources.contains(&request.source)
            });
        let said = HostSaid {
            source: request.source.clone(),
            trust: if trusted {
                Trust::Trusted
            } else {
                Trust::Untrusted
            }
            .into(),
            heard: request.heard.clone(),
        };
        let input = self.host_input(&brain, &request.key, bytes, input::What::Said(said))?;
        Ok(Ok(SayResponse { input }))
    }

    fn cancel(
        &mut self,
        request: &CancelRequest,
    ) -> Result<Result<CancelResponse, RpcStatus>, FakeError> {
        let bytes = request.encode_to_vec();
        let (brain, known) = match self.find_brain(&request.brain, &request.key, &bytes) {
            Ok(found) => found,
            Err(status) => return Ok(Err(status)),
        };
        if let Some(input) = known {
            return Ok(Ok(CancelResponse { input }));
        }
        if request.reason.len() > MAX_REASON {
            return Ok(Err(RpcStatus::invalid_argument(
                "the reason has more than 4 KiB",
            )));
        }
        let what = input::What::Cancel(HostCancel {
            reason: request.reason.clone(),
        });
        let input = self.host_input(&brain, &request.key, bytes, what)?;
        Ok(Ok(CancelResponse { input }))
    }

    fn resume(&mut self, number: u64) -> Result<Result<ResumeResponse, RpcStatus>, FakeError> {
        let halt = self.disk.halt.clone().unwrap_or_default();
        if number == 0 || number > halt.number {
            return Ok(Err(RpcStatus::invalid_argument("there was no such halt")));
        }
        if halt.halted && number < halt.number {
            let message = format!("halt {} is in force", halt.number);
            let ended_before = self.resumed_up_to() >= number;
            if !ended_before {
                return Ok(Err(RpcStatus::failed_precondition(message)));
            }
        } else if halt.halted {
            self.disk.halt = Some(HaltState {
                halted: false,
                number: halt.number,
                unconfirmed: halt.unconfirmed,
                ..HaltState::default()
            });
            self.save()?;
            self.event(
                "core",
                Data::Halt(self.disk.halt.clone().unwrap_or_default()),
            )?;
            for brain in self.brain_names() {
                self.tell(&brain, ToPlugin::BodyState(self.body_state()));
            }
            self.tell_devices();
        }
        Ok(Ok(ResumeResponse {
            halt: self.disk.halt.clone(),
        }))
    }

    /// The highest halt that a `resume` has ended. The events hold it, over a restart too.
    fn resumed_up_to(&self) -> u64 {
        self.events
            .after(0)
            .into_iter()
            .filter_map(|event| match event.data {
                Some(Data::Halt(state)) if !state.halted => Some(state.number),
                _ => None,
            })
            .max()
            .unwrap_or(0)
    }

    /// The newest halt, without the listed actions that have ended since.
    fn halt_state(&self) -> Option<HaltState> {
        let mut halt = self.disk.halt.clone()?;
        halt.unconfirmed.retain(|stop| {
            let action = self.disk.actions.get(&stop.repeat_key);
            action.is_some_and(Action::may_run) || self.erasing(&stop.repeat_key).is_some()
        });
        Some(halt)
    }

    fn status(&self) -> Status {
        let open: Vec<_> = self
            .disk
            .actions
            .iter()
            .filter(|(_, action)| {
                action.stage() == Stage::Open
                    || (action.stage() == Stage::NotStarted && self.faults.has("keeps-not-started"))
            })
            .map(|(key, _)| key.clone())
            .collect();
        let quiet = self.brain_names().iter().all(|name| {
            let idle = self
                .brains
                .get(name)
                .is_some_and(|brain| match brain.activity() {
                    BrainActivity::Idle => true,
                    BrainActivity::Stuck => self.workless.contains(name),
                    _ => false,
                });
            let inputs = self.disk.brains.get(name).map_or(0, |b| b.inputs.len());
            idle && inputs == 0
        });
        Status {
            revision: self.disk.revision,
            run_id: self.run_id.clone(),
            halt: Some(self.halt_state().unwrap_or_default()),
            idle: quiet && open.is_empty(),
            disk_full: false,
            last_event: self.events.last(),
            brains: self.brains.values().cloned().collect(),
            plugins: self
                .plugins
                .values()
                .map(|plugin| plugin.state.clone())
                .collect(),
            units: self
                .units
                .iter()
                .map(|(name, unit)| UnitState {
                    unit: name.clone(),
                    registered: true,
                    devices: unit.devices.clone(),
                    reason: String::new(),
                })
                .collect(),
            open_actions: open,
            launcher_answers: self.launcher.is_some()
                && self.launcher_answered.elapsed() < LAUNCHER_LOST,
        }
    }

    // Time.

    fn tick(&mut self) -> Result<(), FakeError> {
        let now = Instant::now();
        self.answer_forgetting();
        if self.launcher.is_some() && self.next_list <= now {
            self.ask_what_runs();
        }
        if self.next_ping <= now {
            self.next_ping = now + PING_EVERY;
            self.pings += 1;
            let ping = Ping {
                number: self.pings,
                now_ns: self.now_ns(),
            };
            for plugin in self.plugins.values_mut() {
                if let Some(start) = plugin.start.as_mut().filter(|s| s.hello.is_some()) {
                    start.pings.insert(ping.number);
                    start.link.send(ToPlugin::Ping(ping));
                }
            }
        }
        let hanging: Vec<_> = self
            .plugins
            .iter()
            .filter_map(|(name, plugin)| {
                let start = plugin.start.as_ref().filter(|start| start.started)?;
                let (answers_until, why) = match start.hello {
                    Some(_) => (start.last_pong + LOST_AFTER, "it did not answer a ping"),
                    None => (start.since + HELLO_WITHIN, "it did not say Hello"),
                };
                if start.halting.is_some_and(|(_, until)| until <= now) {
                    Some((name.clone(), "it did not answer a halt"))
                } else if answers_until <= now {
                    Some((name.clone(), why))
                } else {
                    None
                }
            })
            .collect();
        for (name, why) in hanging {
            if let Some(start) = self.start_mut(&name) {
                why.clone_into(&mut start.why);
            }
            self.end_plugin(&name, 0);
        }
        let silent: Vec<_> = self
            .units
            .iter()
            .filter(|(_, unit)| !unit.ready && unit.ask_until <= now)
            .filter(|_| !self.faults.has("waits-for-every-answer"))
            .map(|(name, unit)| (name.clone(), unit.asking.clone()))
            .collect();
        for (unit, keys) in silent {
            for key in keys {
                let action = self.disk.actions.get(&key);
                if action.is_some_and(|action| action.stage() == Stage::Open) {
                    let end = uncertain(EndReason::NoAnswer, "the connection did not answer");
                    self.finish(&key, end)?;
                }
                self.answered(&unit, &key)?;
            }
        }
        let long_away: Vec<_> = self
            .away
            .iter()
            .filter(|(unit, since)| **since + self.away_limit(unit) <= now)
            .map(|(unit, _)| unit.clone())
            .collect();
        for unit in long_away {
            self.away.remove(&unit);
            for key in self.keys_of(&unit) {
                let action = self.disk.actions.get(&key);
                if action.is_some_and(|action| action.stage() == Stage::Open) {
                    let end = uncertain(EndReason::AwayTooLong, "the unit was away for too long");
                    self.finish(&key, end)?;
                }
            }
            if self.units.contains_key(&unit) {
                self.take_out(&unit, "it was away for too long")?;
                self.away.remove(&unit);
            }
        }
        self.start_missing()
    }

    fn away_limit(&self, unit: &str) -> Duration {
        let plugin = unit.split('.').next().unwrap_or(unit);
        let limit = self.connection(plugin).map_or(0, |(_, limit, _)| limit);
        Duration::from_millis(if limit == 0 { AWAY_LIMIT_MS } else { limit })
    }
}

fn millis(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}
