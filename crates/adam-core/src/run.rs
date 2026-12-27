//! The core that runs: it has the launcher start the plugins of its spec, keeps a session with each,
//! ends one that hangs and starts it again, and halts the body when a plugin that may asks for it.
//!
//! One task owns all of it. What comes from a socket reaches it as an [`Event`], and what it writes
//! goes into a queue, so it never waits for another program.

mod brain;
mod launcher;
mod session;
mod spec;
mod units;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::DirBuilder;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use adam_contract::kind::PackageError;
use adam_contract::launcher::v1alpha1::{
    CoreToLauncher, EndPlugin, LauncherToCore, List, StartPlugin, core_to_launcher,
    launcher_to_core,
};
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, Halt, HaltToPlugin, Hello, HelloRefused, Ping, PluginToCore, Role, Welcome,
    core_to_plugin, halt_to_core, halt_to_plugin, plugin_to_core,
};
use adam_sdk::session::CONTRACT;
use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};

use crate::devices::Registry;
use crate::host::{self, Call, Events, Failed, Found};
use crate::journal::{Effects, Journal, JournalError, Options};
use crate::queue::Class;
use crate::supervise::{self, Do, LOST_AFTER_NS, PING_EVERY_NS};
use brain::Brain;
use session::{Came, Session};
use spec::Wanted;
use units::Units;

/// How often the core looks at what is due.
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
    Launcher(LauncherToCore),
}

struct Slot {
    wanted: Wanted,
    watch: supervise::Plugin,
    session: Option<Session>,
    /// What the present session of a brain holds.
    brain: Brain,
}

struct Core {
    journal: Journal,
    registry: Registry,
    units: Units,
    run_id: String,
    started: Instant,
    /// When the last tick was.
    ticked_ns: i64,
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
    stopping: bool,
}

/// Runs the core of the body in `dir` until `stop` ends, and ends its plugins then.
///
/// # Errors
///
/// When the folder, the journal or the spec cannot be used.
pub async fn run(dir: &Path, stop: impl Future<Output = ()>) -> Result<(), RunError> {
    let folder = dir.join("core");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let options = Options {
        #[cfg(feature = "stop-points")]
        stops: Some(Box::new(crate::stop::StopFile::new(dir))),
        ..Options::default()
    };
    let journal = Journal::open(&folder, options)?;
    let (events, mut incoming) = mpsc::channel(EVENTS);
    let mut core = Core::new(journal, spec::read(&folder)?, events.clone())?;
    let connection = tokio::spawn(launcher::connect(dir.join("launcher.sock"), events));

    let mut stop = pin!(stop);
    let mut ticks = tokio::time::interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut give_up = Instant::now();
    let (host, mut inbox) = host::channel(Arc::new(NoEvents));
    // The server of the Body contract takes this.
    drop(host);
    loop {
        // A halt goes before whatever else waits.
        while let Ok(halt) = inbox.halts.try_recv() {
            core.host_halt(halt);
        }
        tokio::select! {
            Some(halt) = inbox.halts.recv() => core.host_halt(halt),
            Some(call) = inbox.calls.recv() => core.host_call(call),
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
    Ok(())
}

/// The events while the core keeps none.
struct NoEvents;

impl Events for NoEvents {
    fn after(&self, _after: u64, _most: usize) -> Result<Found, Failed> {
        Err(Failed::Unavailable(
            "the core keeps no events yet".to_owned(),
        ))
    }
}

impl Core {
    /// A halt of the host. Nothing is done with it yet: the caller hears that the core cannot.
    fn host_halt(&mut self, halt: host::Halt) {
        let none = Failed::Unavailable("the core takes no halt of a host yet".to_owned());
        // The caller may have gone.
        let _ = halt.answer.send(Err(none));
    }

    /// A call of the host. Its answer is dropped, which the caller reads as unavailable.
    fn host_call(&mut self, call: Call) {
        drop(call);
    }

    fn new(
        mut journal: Journal,
        spec: spec::Read,
        events: mpsc::Sender<Event>,
    ) -> Result<Self, RunError> {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes)?;
        let run_id = format!("{:016x}", u64::from_be_bytes(bytes));
        let mut registry = Registry::new(spec.routes.clone(), spec.kinds);
        let halted = journal.halt_state()?.halted.then(|| {
            registry.raise_epochs();
            registry.epoch()
        });
        let plugins = spec
            .plugins
            .into_iter()
            .map(|wanted| {
                let watch = supervise::Plugin::new(format!("{run_id}-{}", wanted.name));
                let slot = Slot {
                    watch,
                    session: None,
                    brain: Brain::default(),
                    wanted,
                };
                (slot.wanted.name.clone(), slot)
            })
            .collect();
        Ok(Self {
            journal,
            registry,
            units: Units::new(spec.routes),
            run_id,
            started: Instant::now(),
            ticked_ns: 0,
            plugins,
            events,
            launcher: None,
            listed: false,
            launcher_watch: supervise::Launcher::new(0),
            hung_told: false,
            requests: 0,
            halted,
            stopping: false,
        })
    }

    /// The body's clock.
    fn now(&self) -> i64 {
        i64::try_from(self.started.elapsed().as_nanos()).unwrap_or(i64::MAX)
    }

    /// Sends a request and returns its id, when there is a connection.
    fn ask(
        &mut self,
        request: core_to_launcher::Request,
        files: Vec<std::os::fd::OwnedFd>,
    ) -> Option<u64> {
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
        let request = core_to_launcher::Request::EndPlugin(EndPlugin {
            plugin: plugin.to_owned(),
            instance: instance.to_owned(),
            grace_ms,
        });
        self.ask(request, Vec::new());
    }

    /// Closes the sockets of a plugin and has it ended: it hangs, or it broke the contract.
    fn give_up_on(&mut self, name: &str, why: &str) {
        let Some(slot) = self.plugins.get_mut(name) else {
            return;
        };
        if let Some(Do::End { instance }) = slot.watch.end() {
            eprintln!("`{name}` is ended: {why}");
            slot.session = None;
            self.end_plugin(name, &instance, 0);
            self.connection_lost(name);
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
            eprintln!("the launcher does not answer");
        }
        self.hung_told = hung;
        self.take_out_overdue();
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
                    eprintln!("`{name}` is ended: it hangs");
                    slot.session = None;
                    self.end_plugin(&name, &instance, 0);
                    self.connection_lost(&name);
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
                eprintln!("no sockets for `{name}`: {error}");
                slot.watch.ended(&instance, now);
                return;
            }
        };
        slot.session = Some(session);
        slot.brain = Brain::default();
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
            Event::Launcher(message) => self.launcher_said(message),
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
                    Came::Main(message) => self.plugin_said(&plugin, *message),
                    Came::Halt(message) => self.halt_socket_said(&plugin, message.message),
                    Came::Closed => self.give_up_on(&plugin, "its socket closed"),
                }
            }
        }
    }

    fn launcher_said(&mut self, message: LauncherToCore) {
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
                eprintln!("`{}` was not started: {}", refused.plugin, refused.reason);
                self.ended(&refused.plugin, &refused.instance);
            }
            Some(launcher_to_core::Message::PluginEnded(end)) => {
                self.ended(&end.plugin, &end.instance);
            }
            Some(launcher_to_core::Message::UnitChecked(checked)) => {
                self.unit_checked(message.id, checked);
            }
            Some(launcher_to_core::Message::PluginStarted(_)) | None => {}
        }
    }

    fn plugin_said(&mut self, name: &str, message: PluginToCore) {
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
            // The rest has no way yet: actions, streams and reports.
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
            eprintln!("`{name}` is refused: {reason}");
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
        if hello.role() == Role::Brain {
            self.start_brain(name, hello.kinds.clone());
        }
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
            }
            Some(halt_to_core::Message::RequestHalt(request)) => {
                if slot.wanted.may_halt {
                    self.halt(name, &request.reason);
                } else {
                    eprintln!("`{name}` asked for a halt and may not");
                }
            }
            _ => {}
        }
    }

    /// Halts the body: the others are told at once, the state is written, and only then the one
    /// that asked, for whom the Halt is the answer.
    fn halt(&mut self, by: &str, reason: &str) {
        self.registry.raise_epochs();
        self.halted = Some(self.registry.epoch());
        let others: Vec<String> = self.plugins.keys().filter(|n| *n != by).cloned().collect();
        for name in others {
            self.send_halt(&name);
        }
        let now = self.now();
        let effects = match self.journal.halt(by, reason, now) {
            Ok((_, effects)) => effects,
            Err(error) => {
                // It stays halted. The one that asked gets no answer and asks again.
                eprintln!("the halt is not on the disk: {error}");
                Effects::default()
            }
        };
        if self.journal.halt_state().is_ok_and(|state| state.halted) {
            self.send_halt(by);
        }
        // A brain has the input about the halt before the new epochs and the word of it.
        self.deliver(effects);
        self.send_devices();
        self.send_body_state();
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
