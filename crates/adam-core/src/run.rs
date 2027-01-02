//! The core that runs: it has the launcher start the plugins of its spec, keeps a session with each,
//! ends one that hangs and starts it again, and halts the body when a plugin that may asks for it.
//!
//! One task owns all of it. What comes from a socket reaches it as an [`Event`], and what it writes
//! goes into a queue, so it never waits for another program.

mod actions;
mod attach;
mod brain;
mod calls;
mod forget;
mod launcher;
mod outputs;
mod pools;
mod role;
mod say;
mod session;
mod spec;
mod streams;
mod units;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::DirBuilder;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use adam_contract::body::v1alpha1::{BrainState, PluginState, SpecChanged, event::Data};
use adam_contract::kind::PackageError;
use adam_contract::launcher::v1alpha1::{
    CoreToLauncher, EndPlugin, LauncherToCore, List, StartPlugin, core_to_launcher,
    launcher_to_core,
};
use adam_contract::plugin::v1alpha1::{
    BrainReport, CoreToPlugin, Halt, HaltToPlugin, Hello, HelloRefused, Ping, PluginToCore, Role,
    Welcome, core_to_plugin, halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_sdk::session::CONTRACT;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, MissedTickBehavior};

use crate::devices::{self, Registry};
use crate::host;
use crate::journal::{Effects, Journal, JournalError, KEYS_KEPT, Options};
use crate::key::RepeatKey;
use crate::pools::Pools;
use crate::queue::Class;
use crate::supervise::{self, Do, LOST_AFTER_NS, PING_EVERY_NS};
use actions::Actions;
use brain::Brain;
use session::{Came, Session};
use spec::Wanted;
use units::Units;

/// How often the core looks at what is due.
/// Most bytes of the reason of a halt. What is more is cut off.
const MOST_HALT_REASON: usize = 4 << 10;
const TICK: Duration = Duration::from_millis(50);
/// A longer time between two ticks was the core's own, such as a slow disk.
const STALLED_NS: i64 = 1_000_000_000;
/// Most events that wait for the core.
const EVENTS: usize = 256;
/// Between `SIGTERM` and `SIGKILL` for a plugin when the core stops.
const STOP_GRACE_MS: u32 = 5000;
/// How long a core that stops waits for its plugins to end.
const STOP_WITHIN: Duration = Duration::from_secs(10);
/// Time for a refused plugin to read why.
const REFUSED_GRACE_MS: u32 = 1000;
const REPORT_EVERY_NS: i64 = 1_000_000_000;
/// How often the core tries again what the disk did not take.
const RETRY_EVERY_NS: i64 = 2_000_000_000;

/// Why the core does not run.
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    /// Its folder or a socket failed.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Its journal failed.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// A kind of the spec cannot be read.
    #[error("a kind cannot be read: {0}")]
    Kind(#[from] PackageError),
    /// The spec it keeps cannot be read.
    #[error("the spec on the disk cannot be read: {0}")]
    Spec(#[from] prost::DecodeError),
    /// No random bytes.
    #[error("no random bytes: {0}")]
    Random(#[from] getrandom::Error),
}

enum Event {
    Plugin {
        plugin: String,
        instance: String,
        from: Came,
    },
    LauncherUp(mpsc::UnboundedSender<launcher::Request>),
    LauncherDown,
    Launcher(LauncherToCore, Vec<OwnedFd>),
}

struct Slot {
    wanted: Wanted,
    watch: supervise::Plugin,
    session: Option<Session>,
    /// What the present session of a brain holds.
    brain: Brain,
    /// What a brain said last that it does.
    report: BrainReport,
    /// The report is newer than its last event, and when that was.
    report_untold: bool,
    report_told_ns: Option<i64>,
    /// Why it was ended or did not start last.
    reason: String,
    /// It asked for a halt that it may not ask for, and the log has said so.
    halt_refused: bool,
    /// The keys it let go of since it was sent a halt that it has not answered. The answer comes on
    /// another socket, so it may be older and name them.
    let_go: BTreeSet<RepeatKey>,
    /// What the keys began with of which it deleted all since then.
    erased: BTreeSet<String>,
    /// Tells the host, which holds it, why the core ended it.
    host_told: Option<watch::Sender<String>>,
}

/// What the `Body` contract says of a plugin.
fn plugin_state(name: &str, slot: &Slot) -> PluginState {
    PluginState {
        plugin: name.to_owned(),
        running: slot.watch.is_running(),
        end: None,
        starts: u32::try_from(slot.watch.starts()).unwrap_or(u32::MAX),
        reason: slot.reason.clone(),
    }
}

impl Slot {
    /// `revision` of the spec that brought the plugin keeps its instances apart from those of one
    /// of the same name that an earlier spec left out.
    fn new(run_id: &str, revision: u64, wanted: Wanted) -> Self {
        let prefix = format!("{run_id}-{revision}-{}", wanted.name);
        Self {
            watch: if wanted.held {
                supervise::Plugin::held(prefix)
            } else {
                supervise::Plugin::new(prefix)
            },
            session: None,
            brain: Brain::default(),
            report: BrainReport::default(),
            report_untold: false,
            report_told_ns: None,
            reason: String::new(),
            halt_refused: false,
            let_go: BTreeSet::new(),
            erased: BTreeSet::new(),
            host_told: None,
            wanted,
        }
    }
}

struct Core {
    journal: Journal,
    registry: Registry,
    units: Units,
    actions: Actions,
    run_id: String,
    started: Instant,
    /// The body's clock when the core started.
    epoch_ns: i64,
    /// When the last tick was.
    ticked_ns: i64,
    retried_ns: i64,
    plugins: BTreeMap<String, Slot>,
    events: mpsc::Sender<Event>,
    launcher: Option<mpsc::UnboundedSender<launcher::Request>>,
    /// The present connection said what runs. Nothing is started before that.
    listed: bool,
    launcher_watch: supervise::Launcher,
    hung_told: bool,
    requests: u64,
    /// The epoch of the halt that is in force.
    halted: Option<u64>,
    /// Who asked for a halt that is not on the disk, and why, until one is.
    unwritten: Option<(String, String)>,
    /// The revision of the spec in force, 0 while there is none.
    revision: u64,
    host_route: Option<spec::HostRoute>,
    streams: streams::Streams,
    pools: Pools,
    /// The calls that wait until what they forget is gone.
    forgetting: Vec<forget::Waiting>,
    /// The number of the last event, for those who wait for the next.
    told: watch::Sender<u64>,
    stopping: bool,
}

/// Runs the core of the body in `dir` until `stop` ends, and ends its plugins then. The key of a host's
/// call stands for it for `keep_for`, 7 days when that is `None`.
///
/// # Errors
///
/// When the folder, the journal or the spec cannot be used.
pub async fn run(
    dir: &Path,
    keep_for: Option<Duration>,
    stop: impl Future<Output = ()>,
) -> Result<(), RunError> {
    let folder = dir.join("core");
    // Not the body's folder too: a mistyped `--dir` would be a new body.
    match DirBuilder::new().mode(0o700).create(&folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
            let message = format!("make {}: {error}", folder.display());
            return Err(io::Error::new(error.kind(), message).into());
        }
        _ => {}
    }
    let options = Options {
        #[cfg(feature = "stop-points")]
        stops: Some(Box::new(crate::stop::StopFile::new(dir))),
        keys_kept: keep_for.unwrap_or(KEYS_KEPT),
        ..Options::default()
    };
    let journal = Journal::open(&folder, options)?;
    let (events, mut incoming) = mpsc::channel(EVENTS);
    let mut core = Core::new(journal, events.clone())?;
    let connection = tokio::spawn(launcher::connect(dir.join("launcher.sock"), events));

    let mut stop = pin!(stop);
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut give_up = Instant::now();
    let (host, inbox) = host::channel(Arc::new(core.journal.kept_events()));
    core.told = inbox.last_event;
    core.announce();
    // Before anything starts and before anyone can read the events.
    if let Err(error) = core.wipe() {
        crate::log::line(format_args!(
            "a forgotten conversation is still on the disk: {error}"
        ));
    }
    let (mut calls, mut halts) = (inbox.calls, inbox.halts);
    let _serving = crate::body::serve(dir, host)?;
    loop {
        // A halt goes before whatever else waits.
        while let Ok(halt) = halts.try_recv() {
            core.host_halt(halt);
        }
        tokio::select! {
            Some(halt) = halts.recv() => core.host_halt(halt),
            Some(call) = calls.recv() => core.host_call(call),
            () = &mut stop, if !core.stopping => {
                core.stop();
                give_up = Instant::now() + STOP_WITHIN;
            }
            Some(event) = incoming.recv() => core.take(event),
            _ = ticks.tick() => core.tick(),
        }
        if core.stopping && (core.all_ended() || Instant::now() >= give_up) {
            break;
        }
    }
    connection.abort();
    core.journal.close();
    Ok(())
}

impl Core {
    fn new(mut journal: Journal, events: mpsc::Sender<Event>) -> Result<Self, RunError> {
        let kept = journal.spec()?;
        let revision = kept.as_ref().map_or(0, |spec| spec.revision);
        let spec = spec::parse(&kept.map_or_else(Vec::new, |spec| spec.content))?;
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes)?;
        let run_id = format!("{:016x}", u64::from_be_bytes(bytes));
        let mut registry = Registry::new(spec.routes.clone(), spec.kinds);
        registry.set_host(spec.host.as_ref().map(|host| host.brain.as_str()));
        let halted = journal.halt_state()?.halted.then(|| {
            registry.raise_epochs();
            registry.epoch()
        });
        let plugins = spec
            .plugins
            .into_iter()
            .map(|wanted| (wanted.name.clone(), Slot::new(&run_id, revision, wanted)))
            .collect();
        // The body's clock: the time of day as the core found it, and monotonic from then on.
        let epoch_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|since| i64::try_from(since.as_nanos()).ok())
            .unwrap_or(0);
        // Their units are away from now on: none has registered with this core yet.
        let away = epoch_ns.saturating_add(registry.away_limit_ns(""));
        let mut waiting = journal.units_with_open()?;
        // The core is the receiver of its own device, and settles what is left of it itself.
        waiting.remove(devices::HOST);
        let actions = Actions::new(waiting, away);
        let mut core = Self {
            journal,
            registry,
            units: Units::new(spec.routes),
            actions,
            run_id,
            started: Instant::now(),
            epoch_ns,
            ticked_ns: epoch_ns,
            retried_ns: epoch_ns,
            plugins,
            events,
            launcher: None,
            listed: false,
            launcher_watch: supervise::Launcher::new(epoch_ns),
            hung_told: false,
            requests: 0,
            halted,
            unwritten: None,
            revision,
            host_route: spec.host,
            streams: streams::Streams::new(spec.trusted),
            pools: Pools::default(),
            forgetting: Vec::new(),
            told: watch::Sender::new(0),
            stopping: false,
        };
        core.recover_says()?;
        // Told with the first word of the halt.
        core.list_unanswered();
        Ok(core)
    }

    /// The body's clock.
    fn now(&self) -> i64 {
        let since = i64::try_from(self.started.elapsed().as_nanos()).unwrap_or(i64::MAX);
        self.epoch_ns.saturating_add(since)
    }

    /// Sends a request and returns its id, when there is a connection.
    fn ask(&mut self, request: core_to_launcher::Request, files: Vec<OwnedFd>) -> Option<u64> {
        let launcher = self.launcher.as_ref()?;
        self.requests += 1;
        let message = CoreToLauncher {
            id: self.requests,
            request: Some(request),
        };
        // A connection that is gone is told by itself.
        let _ = launcher.send((message, files));
        Some(self.requests)
    }

    fn end_plugin(&mut self, plugin: &str, instance: &str, grace_ms: u32) {
        if self.detach(plugin, instance) {
            return;
        }
        let request = core_to_launcher::Request::EndPlugin(EndPlugin {
            plugin: plugin.to_owned(),
            instance: instance.to_owned(),
            grace_ms,
        });
        self.ask(request, Vec::new());
    }

    /// Runs what a new spec says: the plugins that it changed or left out are ended, those it wants
    /// are started, and the connections that it leads to another brain are handed over.
    fn apply(&mut self, spec: spec::Read) {
        let left_out: Vec<String> = self
            .plugins
            .iter()
            .filter(|(name, slot)| {
                let stays =
                    |wanted: &Wanted| wanted.name == **name && wanted.held == slot.wanted.held;
                !spec.plugins.iter().any(stays)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in left_out {
            self.give_up_on(&name, "the spec left it out");
            // Also one that was not running keeps no unit.
            self.connection_lost(&name);
            self.plugins.remove(&name);
        }
        for wanted in spec.plugins {
            let name = wanted.name.clone();
            let changed = self.plugins.get(&name).is_some_and(|slot| {
                slot.wanted != wanted
                    || (wanted.role == Role::Connection
                        && self.units.route_changes(&name, &spec.routes))
            });
            if changed {
                self.give_up_on(&name, "the spec changed");
                self.connection_lost(&name);
            }
            match self.plugins.get_mut(&name) {
                Some(slot) => slot.wanted = wanted,
                None => {
                    let slot = Slot::new(&self.run_id, self.revision, wanted);
                    self.plugins.insert(name, slot);
                }
            }
        }
        self.hand_over(&spec.routes);
        self.units.set_routes(spec.routes.clone());
        self.registry.reconfigure(spec.routes, spec.kinds);
        self.registry
            .set_host(spec.host.as_ref().map(|host| host.brain.as_str()));
        self.host_route = spec.host;
        self.streams.trusted = spec.trusted;
        self.send_devices();
        let changed = SpecChanged {
            revision: self.revision,
        };
        self.happened("core", Data::Spec(changed));
    }

    /// Says where the body is as it starts: the events of the last changes may be missing, when
    /// the core died between a write and its event.
    fn announce(&mut self) {
        let last = self.journal.last_event().unwrap_or(0);
        self.told.send_replace(last);
        if self.revision > 0 {
            let spec = SpecChanged {
                revision: self.revision,
            };
            self.happened("core", Data::Spec(spec));
            self.halt_changed();
        }
    }

    /// Tells the readers what each brain says it does, the newest only and not often.
    fn tell_reports(&mut self) {
        let now = self.now();
        let due: Vec<String> = self
            .plugins
            .iter()
            .filter(|(_, slot)| slot.report_untold)
            .filter(|(_, slot)| {
                slot.report_told_ns
                    .is_none_or(|told| now - told >= REPORT_EVERY_NS)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in due {
            let Some(slot) = self.plugins.get_mut(&name) else {
                continue;
            };
            slot.report_untold = false;
            slot.report_told_ns = Some(now);
            let state = BrainState {
                brain: name.clone(),
                activity: slot.report.activity,
                message: slot.report.message.clone(),
                cause: slot.report.cause,
            };
            self.happened(&name, Data::Brain(state));
        }
    }

    /// Keeps an event. One that the disk does not take is lost: what it tells of has happened.
    fn happened(&mut self, source: &str, data: Data) {
        match self.journal.happened(source, data) {
            Ok(number) => {
                self.told.send_replace(number);
            }
            Err(error) => crate::log::line(format_args!(
                "an event of `{source}` is not on the disk: {error}"
            )),
        }
    }

    /// Tells the readers of the body whether a plugin runs.
    fn plugin_changed(&mut self, name: &str) {
        if let Some(slot) = self.plugins.get(name) {
            let state = plugin_state(name, slot);
            self.happened(name, Data::Plugin(state));
        }
    }

    /// Closes the sockets of a plugin and has it ended: it hangs, or it broke the contract.
    fn give_up_on(&mut self, name: &str, why: &str) {
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        if let Some(Do::End { instance }) = slot.watch.end() {
            crate::log::line(format_args!("`{name}` is ended: {why}"));
            why.clone_into(&mut slot.reason);
            slot.session = None;
            self.end_plugin(name, &instance, 0);
            self.connection_lost(name);
            self.plugin_changed(name);
        }
    }

    /// The launcher says that a start is over.
    fn ended(&mut self, name: &str, instance: &str) {
        let now = self.now();
        if let Some(slot) = self.plugins.get_mut(name)
            && slot.watch.ended(instance, now)
        {
            slot.session = None;
            self.connection_lost(name);
            self.plugin_changed(name);
        }
    }

    fn tick(&mut self) {
        let now = self.now();
        let since = now - self.ticked_ns;
        self.ticked_ns = now;
        if since > STALLED_NS {
            for slot in self.plugins.values_mut() {
                slot.watch.not_watched(since);
            }
            self.launcher_watch.not_watched(since);
        }
        if self.launcher.is_some() && self.launcher_watch.ask(now) {
            self.ask(core_to_launcher::Request::List(List {}), Vec::new());
        }
        let hung = self.launcher_watch.hung(now);
        if hung && !self.hung_told {
            crate::log::line(format_args!("the launcher does not answer"));
        }
        self.hung_told = hung;
        self.take_out_overdue();
        self.give_up_overdue_actions();
        self.tell_of_long_kept();
        self.tell_reports();
        self.answer_forgetting();
        if now - self.retried_ns >= RETRY_EVERY_NS {
            self.retried_ns = now;
            self.try_again();
        }
        let names: Vec<String> = self.plugins.keys().cloned().collect();
        for name in names {
            let Some(slot) = self.plugins.get_mut(&name) else {
                continue;
            };
            let may_start = self.listed && self.units.checked_again() && !self.stopping;
            if slot.watch.instance().is_none() && !may_start {
                continue;
            }
            match slot.watch.tick(now) {
                Some(Do::Start { instance }) => self.start(&name, instance),
                Some(Do::End { instance }) => {
                    crate::log::line(format_args!("`{name}` is ended: it hangs"));
                    "it hangs".clone_into(&mut slot.reason);
                    slot.session = None;
                    self.end_plugin(&name, &instance, 0);
                    self.connection_lost(&name);
                    self.plugin_changed(&name);
                }
                Some(Do::Ping { number }) => {
                    if let Some(session) = &slot.session {
                        let ping = core_to_plugin::Message::Ping(Ping {
                            number,
                            now_ns: now,
                        });
                        session.send(Class::Control("ping".to_owned()), to_plugin(ping));
                    }
                }
                None => {}
            }
        }
    }

    fn start(&mut self, name: &str, instance: String) {
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        let (session, files) = match Session::open(name, &instance, &self.events) {
            Ok(opened) => opened,
            Err(error) => {
                crate::log::line(format_args!("no sockets for `{name}`: {error}"));
                slot.watch.ended(&instance, now);
                return;
            }
        };
        slot.session = Some(session);
        slot.halt_refused = false;
        slot.let_go.clear();
        slot.erased.clear();
        slot.brain = Brain::default();
        slot.report = BrainReport::default();
        slot.report_untold = false;
        let wanted = &slot.wanted;
        let request = core_to_launcher::Request::StartPlugin(StartPlugin {
            plugin: name.to_owned(),
            instance,
            program: wanted.program.clone(),
            info: Some(wanted.info.clone()),
            r#box: wanted.contents.clone(),
            key: wanted.key.clone(),
            command_box: wanted.command_box.clone(),
        });
        self.ask(request, files.into());
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::LauncherUp(requests) => {
                self.launcher = Some(requests);
                self.listed = false;
                self.launcher_watch.connected();
                self.check_units_again();
            }
            Event::LauncherDown => {
                self.launcher = None;
                self.listed = false;
            }
            Event::Launcher(message, files) => self.launcher_said(message, files),
            Event::Plugin {
                plugin,
                instance,
                from,
            } => {
                let current = self.plugins.get(&plugin).is_some_and(|slot| {
                    slot.session.is_some() && slot.watch.instance() == Some(&instance)
                });
                // What an earlier start left behind counts for nothing.
                if !current {
                    return;
                }
                match from {
                    Came::Main(message, file) => self.plugin_said(&plugin, *message, file),
                    Came::Halt(message) => self.halt_socket_said(&plugin, message.message),
                    Came::Closed => {
                        let held = self.is_held(&plugin);
                        let why = if held {
                            attach::LET_GO
                        } else {
                            "its socket closed"
                        };
                        self.give_up_on(&plugin, why);
                    }
                }
            }
        }
    }

    fn launcher_said(&mut self, message: LauncherToCore, files: Vec<OwnedFd>) {
        match message.message {
            Some(launcher_to_core::Message::Listing(listing)) => {
                self.launcher_watch.answered(self.now());
                let running: BTreeSet<(String, String)> = listing
                    .plugins
                    .into_iter()
                    .map(|running| (running.plugin, running.instance))
                    .collect();
                // Only the first answer of a connection: a start asked for since may not be in a
                // later one yet. What the launcher ended meanwhile is told here and nowhere else.
                if !self.listed {
                    self.listed = true;
                    let gone: Vec<(String, String)> = self
                        .plugins
                        .iter()
                        .filter(|(_, slot)| !slot.wanted.held)
                        .filter_map(|(name, slot)| {
                            let instance = slot.watch.instance()?.to_owned();
                            Some((name.clone(), instance))
                        })
                        .filter(|start| !running.contains(start))
                        .collect();
                    for (name, instance) in gone {
                        self.ended(&name, &instance);
                    }
                }
                for (name, instance) in running {
                    // Kept is the present start that has its sockets. All else is left from before.
                    let kept = self.plugins.get(&name).is_some_and(|slot| {
                        slot.session.is_some() && slot.watch.instance() == Some(&instance)
                    });
                    if !kept {
                        self.end_plugin(&name, &instance, 0);
                    }
                }
            }
            Some(launcher_to_core::Message::PluginNotStarted(refused)) => {
                crate::log::line(format_args!(
                    "`{}` was not started: {}",
                    refused.plugin, refused.reason
                ));
                if let Some(slot) = self.plugins.get_mut(&refused.plugin) {
                    slot.reason = refused.reason;
                }
                self.ended(&refused.plugin, &refused.instance);
            }
            Some(launcher_to_core::Message::PluginEnded(end)) => {
                self.ended(&end.plugin, &end.instance);
            }
            Some(launcher_to_core::Message::UnitChecked(checked)) => {
                self.unit_checked(message.id, checked, files);
            }
            Some(launcher_to_core::Message::PluginStarted(started)) => {
                let now = self.now();
                if let Some(slot) = self.plugins.get_mut(&started.plugin) {
                    slot.watch.started(&started.instance, now);
                }
            }
            None => {}
        }
    }

    fn plugin_said(&mut self, name: &str, message: PluginToCore, file: Option<OwnedFd>) {
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        match message.message {
            Some(plugin_to_core::Message::Hello(hello)) if !slot.watch.is_running() => {
                self.hello(name, &hello);
            }
            Some(plugin_to_core::Message::Hello(_)) => {
                self.give_up_on(name, "it said hello twice");
            }
            _ if !slot.watch.is_running() => {
                self.give_up_on(name, "its first message is not a hello");
            }
            Some(ref said) if !role::may_send(slot.wanted.role, said) => {
                self.give_up_on(name, "it sent what its role does not send");
            }
            Some(plugin_to_core::Message::Pong(pong)) => slot.watch.pong(pong.number, now),
            Some(plugin_to_core::Message::RegisterUnit(register))
                if slot.wanted.role == Role::Connection =>
            {
                self.register_unit(name, register);
            }
            Some(plugin_to_core::Message::UnitReach(reach))
                if slot.wanted.role == Role::Connection =>
            {
                self.unit_reach(name, &reach);
            }
            Some(plugin_to_core::Message::WithdrawUnit(withdraw))
                if slot.wanted.role == Role::Connection =>
            {
                self.withdraw_unit(name, &withdraw.unit);
            }
            Some(plugin_to_core::Message::StateWrite(write)) if slot.wanted.role == Role::Brain => {
                self.state_write(name, write);
            }
            Some(plugin_to_core::Message::BrainReport(report))
                if slot.wanted.role == Role::Brain && slot.report != report =>
            {
                slot.report = report;
                slot.report_untold = true;
                self.tell_reports();
            }
            Some(plugin_to_core::Message::SendAction(send)) if slot.wanted.role == Role::Brain => {
                self.send_action(name, send);
            }
            Some(plugin_to_core::Message::SendPiece(send)) if slot.wanted.role == Role::Brain => {
                self.send_piece(name, send);
            }
            Some(plugin_to_core::Message::CancelAction(cancel))
                if slot.wanted.role == Role::Brain =>
            {
                self.cancel_action(name, &cancel);
            }
            Some(plugin_to_core::Message::AskAction(ask)) if slot.wanted.role == Role::Brain => {
                self.ask_action(name, &ask);
            }
            Some(plugin_to_core::Message::ActionReport(report))
                if slot.wanted.role == Role::Connection =>
            {
                self.action_report(name, report);
            }
            Some(plugin_to_core::Message::OpenAnswer(answer))
                if slot.wanted.role == Role::Connection =>
            {
                self.open_answer(name, answer);
            }
            Some(plugin_to_core::Message::ActionsForgotten(forgotten))
                if slot.wanted.role == Role::Connection =>
            {
                self.actions_forgotten(name, &forgotten);
            }
            Some(plugin_to_core::Message::ActionsErased(erased))
                if slot.wanted.role == Role::Connection =>
            {
                self.actions_erased(name, &erased);
            }
            Some(plugin_to_core::Message::StreamPiece(piece))
                if slot.wanted.role == Role::Connection =>
            {
                self.stream_piece(name, piece);
            }
            Some(plugin_to_core::Message::OpenPool(offer))
                if slot.wanted.role == Role::Connection =>
            {
                self.open_pool(name, offer, file);
            }
            Some(plugin_to_core::Message::ClosePool(close))
                if slot.wanted.role == Role::Connection =>
            {
                self.close_pool(name, &close);
            }
            Some(plugin_to_core::Message::ReturnSlot(returned))
                if slot.wanted.role == Role::Brain =>
            {
                self.return_slot(name, returned);
            }
            // The rest has no way yet.
            _ => {}
        }
    }

    fn hello(&mut self, name: &str, hello: &Hello) {
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        let refused = if hello.contract != CONTRACT {
            Some(format!("the core speaks {CONTRACT}"))
        } else if hello.role() != slot.wanted.role {
            Some("the spec gives it another role".to_owned())
        } else {
            None
        };
        if let Some(reason) = refused {
            crate::log::line(format_args!("`{name}` is refused: {reason}"));
            reason.clone_into(&mut slot.reason);
            if let Some(session) = slot.session.take() {
                let refusal = core_to_plugin::Message::HelloRefused(HelloRefused { reason });
                session.send(Class::Control("hello".to_owned()), to_plugin(refusal));
                session.close_after_writing();
            }
            if let Some(Do::End { instance }) = slot.watch.end() {
                self.end_plugin(name, &instance, REFUSED_GRACE_MS);
            }
            return;
        }
        if !slot.watch.hello(now) {
            return;
        }
        if let Some(session) = &slot.session {
            let welcome = core_to_plugin::Message::Welcome(Welcome {
                run_id: self.run_id.clone(),
                now_ns: now,
                ping_every_ms: millis(PING_EVERY_NS),
                lost_after_ms: millis(LOST_AFTER_NS),
                features: Vec::new(),
            });
            session.send(Class::Control("hello".to_owned()), to_plugin(welcome));
        }
        self.send_halt(name);
        self.plugin_changed(name);
        if hello.role() == Role::Brain {
            self.start_brain(name, hello.kinds.clone());
        }
    }

    fn session_of(&self, plugin: &str) -> Option<&Session> {
        self.plugins.get(plugin)?.session.as_ref()
    }

    /// Tells a plugin that runs of the halt in force, if there is one.
    fn send_halt(&mut self, name: &str) {
        let now = self.now();
        let (Some(epoch), Some(slot)) = (self.halted, self.plugins.get_mut(name)) else {
            return;
        };
        if let Some(session) = &slot.session
            && slot.watch.is_running()
        {
            session.halt(&HaltToPlugin {
                message: Some(halt_to_plugin::Message::Halt(Halt { epoch })),
            });
            slot.watch.halt_sent(epoch, now);
        }
    }

    fn halt_socket_said(&mut self, name: &str, message: Option<halt_to_core::Message>) {
        let now = self.now();
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        if !slot.watch.is_running() {
            self.give_up_on(name, "it used its halt socket before its hello");
            return;
        }
        match message {
            Some(halt_to_core::Message::HaltDone(done)) => {
                slot.watch.halt_done(done.epoch, now);
                if self.registry.stopped(name, done.epoch) {
                    self.keep_unstopped(name, &done);
                    self.send_devices();
                }
                if Some(done.epoch) == self.halted {
                    self.unconfirmed_stops(name, done);
                }
                if let Some(slot) = self.plugins.get_mut(name)
                    && !slot.watch.owes_halt_done()
                {
                    slot.let_go.clear();
                    slot.erased.clear();
                }
            }
            Some(halt_to_core::Message::RequestHalt(request)) => {
                if slot.wanted.may_halt {
                    // Its answer is the Halt; without one it asks again.
                    if let Err(error) = self.halt(Some(name), &request.reason) {
                        crate::log::line(format_args!("the halt is not on the disk: {error}"));
                    }
                } else if !std::mem::replace(&mut slot.halt_refused, true) {
                    // Once for each start: a plugin that asks on and on does not fill the log.
                    crate::log::line(format_args!("`{name}` asked for a halt and may not"));
                }
            }
            _ => {}
        }
    }

    /// Halts the body: the others are told at once, the state is written, and only then the one
    /// that asked, for whom the Halt is the answer. Returns the number of the halt.
    fn halt(&mut self, asking: Option<&str>, reason: &str) -> Result<u64, JournalError> {
        // Who asks does not decide how much the status, the events and a brain have to carry. No
        // halt is refused for it.
        let reason = &reason[..reason.floor_char_boundary(MOST_HALT_REASON)];
        self.actions.forget_more();
        self.registry.raise_epochs();
        self.halted = Some(self.registry.epoch());
        let others: Vec<String> = self
            .plugins
            .keys()
            .filter(|name| Some(name.as_str()) != asking)
            .cloned()
            .collect();
        for name in others {
            self.send_halt(&name);
        }
        self.take_old_pieces_back();
        // It stays halted also when the write fails.
        let by = asking.unwrap_or("host");
        let (number, effects) = match self.write_halt(by, reason) {
            Ok((number, effects)) => (Ok(number), effects),
            Err(error) => (Err(error), Effects::default()),
        };
        self.halt_written(by, effects);
        number
    }

    fn write_halt(&mut self, by: &str, reason: &str) -> Result<(u64, Effects), JournalError> {
        let now = self.now();
        let written = self.journal.halt(by, reason, now);
        self.unwritten = written.is_err().then(|| (by.to_owned(), reason.to_owned()));
        written
    }

    /// Tells of a halt once the disk has had its turn. `by` hears of it only now, when a halt is on
    /// the disk.
    fn halt_written(&mut self, by: &str, effects: Effects) {
        if self.journal.halt_state().is_ok_and(|state| state.halted) {
            self.send_halt(by);
        }
        self.list_unanswered();
        // A brain has the input about the halt before the new epochs and the word of it.
        self.deliver(effects);
        self.send_devices();
        self.send_body_state();
        self.halt_changed();
    }

    /// Does what the disk did not take: the room set aside, and a halt.
    fn try_again(&mut self) {
        if let Err(error) = self.journal.take_room_again() {
            crate::log::line(format_args!(
                "the room set aside is not taken again: {error}"
            ));
        }
        if let Some((by, reason)) = self.unwritten.clone()
            && let Ok((_, effects)) = self.write_halt(&by, &reason)
        {
            self.halt_written(&by, effects);
        }
        // Whoever asked for it heard why it is not done.
        let _ = self.wipe();
    }

    /// Tells the readers of the body what a halt or a resume left.
    fn halt_changed(&mut self) {
        match self.halt_now() {
            Ok(state) => self.happened("core", Data::Halt(state)),
            Err(error) => crate::log::line(format_args!("the halt cannot be read: {error}")),
        }
    }

    fn stop(&mut self) {
        self.stopping = true;
        let mut running = Vec::new();
        for (name, slot) in &mut self.plugins {
            slot.watch.end();
            if let Some(instance) = slot.watch.instance() {
                running.push((name.clone(), instance.to_owned()));
            }
        }
        for (name, instance) in running {
            self.end_plugin(&name, &instance, STOP_GRACE_MS);
        }
    }

    /// Whether nothing is left to wait for. Without a launcher there is nobody to ask, and a plugin
    /// whose sockets close ends by itself.
    fn all_ended(&self) -> bool {
        self.launcher.is_none()
            || self
                .plugins
                .values()
                .all(|slot| slot.watch.instance().is_none())
    }
}

fn to_plugin(message: core_to_plugin::Message) -> CoreToPlugin {
    CoreToPlugin {
        message: Some(message),
    }
}

fn millis(ns: i64) -> u32 {
    u32::try_from(ns / 1_000_000).unwrap_or(u32::MAX)
}
