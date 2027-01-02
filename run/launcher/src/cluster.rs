//! The launcher of a Pod. Each plugin has a container of its own, which a wrapper stands first in:
//! the launcher listens for it in a folder that no other container but theirs has, and has it
//! start and end the plugin.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use prost::Message as _;
use rustix::rand::{GetRandomFlags, getrandom};
use sha2::{Digest as _, Sha256};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::{AbortHandle, JoinSet};

use crate::serve::{ACCEPT_AGAIN, Peer, listen_at};
use crate::service::{refused, waits};
use crate::{ServiceError, Tell, frames, is_plugin_name};

/// The name of the launcher's socket in the folder of each plugin container.
pub const SOCKET_NAME: &str = "launcher.sock";
/// The name of the file beside the socket with what the wrapper has to say. Another is written at
/// each start of the launcher, before it listens.
pub const TOKEN_NAME: &str = "token";

/// How many connections may be there that did not say the token yet. The wrapper says it at once,
/// so the more there are, the surer its own is read before others push it out.
const MOST_STRANGERS: usize = 128;
/// The most bytes of what a stranger says. All of them together so take little of the launcher's
/// memory, whatever length they name.
const MOST_HELLO: usize = 4 << 10;

/// What the connections of a [`Cluster`] bring it.
pub struct Events(Receiver<Event>);

impl Events {
    pub(crate) async fn next(&mut self) -> Option<Event> {
        self.0.recv().await
    }
}

pub(crate) enum Event {
    /// A wrapper said the token of its folder, and which start of its plugin runs.
    Came(String, UnixStream, Option<String>),
    /// Of the connection with this number. `None`: it is over.
    Frame(String, u64, Option<Vec<u8>>),
}

/// The launcher of a Pod.
pub struct Cluster {
    containers: BTreeMap<String, Container>,
    events: Sender<Event>,
    tells: Vec<Tell>,
    accepting: Vec<AbortHandle>,
    generation: u64,
}

#[derive(Default)]
struct Container {
    /// `None` while the wrapper is away.
    link: Option<Link>,
    /// `None` when no plugin runs.
    run: Option<Run>,
    /// How the plugin ended last.
    last: Option<wire::PluginEnded>,
    /// A start that the core was told is over. The wrapper ends it if it is not.
    unwanted: Option<String>,
}

struct Link {
    peer: Peer,
    /// The number of the last request.
    requests: u64,
}

impl Link {
    fn send(&mut self, request: wire::launcher_to_wrapper::Request, files: Vec<OwnedFd>) {
        self.requests += 1;
        let message = wire::LauncherToWrapper {
            id: self.requests,
            request: Some(request),
        };
        self.peer.send(&message, files);
    }
}

/// One start of a plugin.
struct Run {
    instance: String,
    phase: Phase,
    /// The end that the core asked for, and by when the wrapper has to tell it.
    asked: Option<(wire::EndPlugin, Instant)>,
    /// When it counts as lost, while its wrapper is away.
    lost_at: Option<Instant>,
}

enum Phase {
    /// Its wrapper is away.
    Waiting {
        start: Box<wire::StartPlugin>,
        sockets: Vec<OwnedFd>,
        until: Instant,
    },
    /// The wrapper has the start.
    Starting {
        until: Instant,
    },
    Running,
}

impl Run {
    fn new(instance: &str, phase: Phase) -> Self {
        Self {
            instance: instance.to_owned(),
            phase,
            asked: None,
            lost_at: None,
        }
    }

    fn deadline(&self) -> Option<Instant> {
        let phase = match self.phase {
            Phase::Waiting { until, .. } | Phase::Starting { until } => Some(until),
            Phase::Running => None,
        };
        let asked = self.asked.as_ref().map(|(_, until)| *until);
        phase.into_iter().chain(asked).chain(self.lost_at).min()
    }
}

fn lost(plugin: &str, instance: &str) -> wire::PluginEnded {
    wire::PluginEnded {
        plugin: plugin.to_owned(),
        instance: instance.to_owned(),
        end: Some(core::ProcessEnd {
            how: Some(core::process_end::How::Lost(core::Lost {})),
        }),
    }
}

fn not_started(plugin: &str, instance: &str, reason: &str) -> Tell {
    Tell::NotStarted(wire::PluginNotStarted {
        plugin: plugin.to_owned(),
        instance: instance.to_owned(),
        reason: reason.to_owned(),
    })
}

impl Container {
    /// Takes the start away as one that did not come to run, and says why.
    fn give_up(&mut self, name: &str, why: &str, tells: &mut Vec<Tell>) {
        let Some(run) = self.run.take() else {
            return;
        };
        tells.push(not_started(name, &run.instance, why));
        if run.asked.is_some() {
            self.finish(lost(name, &run.instance), tells);
        }
    }

    /// Notes the end of what runs.
    fn finish(&mut self, ended: wire::PluginEnded, tells: &mut Vec<Tell>) {
        self.run = None;
        self.last = Some(ended.clone());
        tells.push(Tell::Ended(ended));
    }

    /// The wrapper went away.
    fn part(&mut self, name: &str, tells: &mut Vec<Tell>) {
        self.link = None;
        match self.run.as_mut() {
            Some(run) if matches!(run.phase, Phase::Running) => {
                run.lost_at = Some(Instant::now() + waits::AWAY_FOR);
            }
            // The wrapper may have the start. Should it come back with it, it ends it.
            Some(run) if matches!(run.phase, Phase::Starting { .. }) => {
                self.unwanted = Some(run.instance.clone());
                let why = "the wrapper of its container went away before it answered";
                self.give_up(name, why, tells);
            }
            _ => {}
        }
    }

    /// Takes up a wrapper that says which start of its plugin runs.
    fn meet(&mut self, name: &str, mut link: Link, running: Option<String>, tells: &mut Vec<Tell>) {
        use wire::launcher_to_wrapper::Request;
        link.send(Request::Welcome(Default::default()), Vec::new());
        // The container was started anew, and all of the one before went with it.
        if let Some(run) = &self.run
            && matches!(run.phase, Phase::Running)
            && running.as_ref() != Some(&run.instance)
        {
            let ended = lost(name, &run.instance);
            self.finish(ended, tells);
        }
        if let Some(instance) = running {
            if matches!(
                self.run.as_ref().map(|r| &r.phase),
                Some(Phase::Waiting { .. })
            ) {
                self.give_up(name, &format!("{name} still runs"), tells);
            }
            match self.run.as_mut() {
                Some(run) => {
                    run.lost_at = None;
                    if let Some((end, _)) = &run.asked {
                        link.send(Request::EndPlugin(end.clone()), Vec::new());
                    }
                }
                None if self.unwanted.as_ref() == Some(&instance) => {
                    let end = wire::EndPlugin {
                        plugin: name.to_owned(),
                        instance,
                        grace_ms: 0,
                    };
                    link.send(Request::EndPlugin(end), Vec::new());
                }
                // The launcher before this one started it.
                None => self.run = Some(Run::new(&instance, Phase::Running)),
            }
        } else if let Some(run) = self.run.as_mut() {
            let until = Instant::now() + waits::WRAPPED_START_WITHIN;
            match std::mem::replace(&mut run.phase, Phase::Starting { until }) {
                Phase::Waiting { start, sockets, .. } => {
                    link.send(Request::StartPlugin(*start), sockets);
                }
                other => run.phase = other,
            }
        }
        self.link = Some(link);
    }

    /// Acts on a message of the wrapper. `false`: it is none that it may send.
    fn hear(&mut self, name: &str, frame: &[u8], tells: &mut Vec<Tell>) -> bool {
        use wire::wrapper_to_launcher::Message;
        let Ok(message) = wire::WrapperToLauncher::decode(frame) else {
            return false;
        };
        let starting = |run: &Option<Run>, instance: &str| {
            run.as_ref().is_some_and(|r| {
                r.instance == instance && matches!(r.phase, Phase::Starting { .. })
            })
        };
        match message.message {
            Some(Message::PluginStarted(said)) => {
                if starting(&self.run, &said.instance)
                    && let Some(run) = self.run.as_mut()
                {
                    run.phase = Phase::Running;
                    tells.push(Tell::Started(wire::PluginStarted {
                        plugin: name.to_owned(),
                        instance: said.instance,
                    }));
                }
            }
            Some(Message::PluginNotStarted(said)) => {
                if starting(&self.run, &said.instance) {
                    self.give_up(name, &said.reason, tells);
                }
            }
            Some(Message::PluginEnded(said)) => {
                if starting(&self.run, &said.instance) {
                    let why = "it ended before the wrapper said that it started";
                    tells.push(not_started(name, &said.instance, why));
                }
                if self.run.as_ref().map(|r| &r.instance) == Some(&said.instance) {
                    let ended = wire::PluginEnded {
                        plugin: name.to_owned(),
                        instance: said.instance,
                        end: said.end,
                    };
                    self.finish(ended, tells);
                }
            }
            _ => return false,
        }
        true
    }

    /// Ends the waits that are over at `now`.
    fn due(&mut self, name: &str, now: Instant, tells: &mut Vec<Tell>) {
        let Some(run) = &self.run else {
            return;
        };
        let instance = run.instance.clone();
        if run.asked.as_ref().is_some_and(|(_, until)| *until <= now) {
            if !matches!(run.phase, Phase::Running) {
                let why = "the wrapper of its container does not answer";
                tells.push(not_started(name, &instance, why));
            }
            tells.push(Tell::Problem(format!(
                "the wrapper of {name} does not end its plugin"
            )));
            self.unwanted = Some(instance.clone());
            self.finish(lost(name, &instance), tells);
        } else if run.lost_at.is_some_and(|until| until <= now) {
            self.unwanted = Some(instance.clone());
            self.finish(lost(name, &instance), tells);
        } else {
            match run.phase {
                Phase::Waiting { until, .. } if until <= now => {
                    let why = "the wrapper of its container is not there";
                    self.give_up(name, why, tells);
                }
                // The end of the connection is the answer.
                Phase::Starting { until } if until <= now => self.part(name, tells),
                _ => {}
            }
        }
    }
}

impl Cluster {
    /// Listens for the wrapper of each plugin container, and waits a while for them to come. Each
    /// has a folder in `wrappers` with the plugin's name, which no other container but the
    /// launcher's has. It runs on a runtime with one thread.
    pub async fn open(wrappers: &Path) -> Result<(Self, Events), ServiceError> {
        let io = |what: &'static str| move |source| ServiceError::Io { what, source };
        let mut names = Vec::new();
        for entry in fs::read_dir(wrappers).map_err(io("read the folder of the wrappers"))? {
            let entry = entry.map_err(io("read the folder of the wrappers"))?;
            let folder = entry
                .file_type()
                .map_err(io("look at a folder of a wrapper"))?
                .is_dir();
            let name = entry.file_name().into_string();
            match name {
                Ok(name) if folder && is_plugin_name(&name) => names.push(name),
                _ => {
                    return refused(format!(
                        "{} is not the folder of a plugin",
                        entry.path().display()
                    ));
                }
            }
        }
        if names.is_empty() {
            return refused(format!("{} has no folder of a plugin", wrappers.display()));
        }
        let (events, incoming) = channel(16);
        let mut cluster = Self {
            containers: BTreeMap::new(),
            events,
            tells: Vec::new(),
            accepting: Vec::new(),
            generation: 0,
        };
        for name in names {
            let folder = wrappers.join(&name);
            let token = new_token(&folder).map_err(io("write the token of a wrapper"))?;
            let socket = folder.join(SOCKET_NAME);
            let listener = listen_at(&socket).map_err(io("listen for a wrapper"))?;
            // The wrapper runs as another user of the Pod's group.
            fs::set_permissions(&socket, fs::Permissions::from_mode(0o660))
                .map_err(io("open the socket of a wrapper to its group"))?;
            let accept = accept(listener, name.clone(), token, cluster.events.clone());
            cluster.accepting.push(tokio::spawn(accept).abort_handle());
            cluster.containers.insert(name, Container::default());
        }
        let mut incoming = Events(incoming);
        let late = tokio::time::sleep(waits::MET_WITHIN);
        tokio::pin!(late);
        while cluster.containers.values().any(|c| c.link.is_none()) {
            tokio::select! {
                Some(came) = incoming.next() => cluster.on(came),
                () = &mut late => {
                    eprintln!("the wrapper of a plugin did not come yet");
                    break;
                }
            }
        }
        Ok((cluster, incoming))
    }

    pub(crate) fn on(&mut self, event: Event) {
        match event {
            Event::Came(name, stream, running) => {
                let Some(container) = self.containers.get_mut(&name) else {
                    return;
                };
                // The end of the wrapper's last connection was not seen yet. It comes again.
                if container.link.is_some() {
                    return;
                }
                self.generation += 1;
                let (generation, plugin) = (self.generation, name.clone());
                let peer = Peer::new(generation, stream, self.events.clone(), move |came| {
                    Event::Frame(plugin.clone(), generation, came.map(|(frame, _)| frame))
                });
                let link = Link { peer, requests: 0 };
                container.meet(&name, link, running, &mut self.tells);
            }
            Event::Frame(name, generation, frame) => {
                let Some(container) = self.containers.get_mut(&name) else {
                    return;
                };
                if container.link.as_ref().map(|l| l.peer.generation) != Some(generation) {
                    return;
                }
                match frame {
                    Some(frame) if container.hear(&name, &frame, &mut self.tells) => {}
                    Some(_) => {
                        self.tells.push(Tell::Problem(format!(
                            "the wrapper of {name} said something this launcher does not know"
                        )));
                        container.part(&name, &mut self.tells);
                    }
                    None => container.part(&name, &mut self.tells),
                }
            }
        }
    }

    /// Has the wrapper of the plugin's container start it. That it runs, or why not, is said by a
    /// [`Tell`].
    pub fn start_plugin(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<(), ServiceError> {
        let Some(container) = self.containers.get_mut(&start.plugin) else {
            return refused(format!(
                "this Pod has no container for a plugin {:?}",
                start.plugin
            ));
        };
        if start.instance.is_empty() {
            return refused("the start has no name");
        }
        if start.command_box.is_some() {
            return refused(NO_BOXES);
        }
        if container.run.is_some() {
            return refused(format!("{} still runs", start.plugin));
        }
        let instance = start.instance.clone();
        let now = Instant::now();
        let phase = match container.link.as_mut() {
            Some(link) => {
                link.send(
                    wire::launcher_to_wrapper::Request::StartPlugin(start),
                    sockets,
                );
                Phase::Starting {
                    until: now + waits::WRAPPED_START_WITHIN,
                }
            }
            None => Phase::Waiting {
                start: Box::new(start),
                sockets,
                until: now + waits::MET_WITHIN,
            },
        };
        container.run = Some(Run::new(&instance, phase));
        Ok(())
    }

    /// Has the wrapper end its plugin. That it ended is said by a [`Tell::Ended`].
    pub fn end_plugin(&mut self, end: &wire::EndPlugin) {
        let Some(container) = self.containers.get_mut(&end.plugin) else {
            self.tells
                .push(Tell::Ended(lost(&end.plugin, &end.instance)));
            return;
        };
        let current = container
            .run
            .as_ref()
            .is_some_and(|r| r.instance == end.instance);
        if !current {
            let last = container.last.clone();
            let ended = last.filter(|l| l.instance == end.instance);
            let ended = ended.unwrap_or_else(|| lost(&end.plugin, &end.instance));
            self.tells.push(Tell::Ended(ended));
            return;
        }
        if matches!(
            container.run.as_ref().map(|r| &r.phase),
            Some(Phase::Waiting { .. })
        ) {
            // No wrapper has it, so nothing of it is there.
            container.run = None;
            let why = "it was ended before it started";
            self.tells
                .push(not_started(&end.plugin, &end.instance, why));
            container.finish(lost(&end.plugin, &end.instance), &mut self.tells);
            return;
        }
        let grace = Duration::from_millis(end.grace_ms.into());
        let until = Instant::now() + grace + waits::AWAY_FOR + waits::LATE_END;
        if let Some(run) = container.run.as_mut() {
            run.asked = Some((end.clone(), until));
        }
        if let Some(link) = container.link.as_mut() {
            link.send(
                wire::launcher_to_wrapper::Request::EndPlugin(end.clone()),
                Vec::new(),
            );
        }
    }

    /// Ends every plugin, as when no core came back for them.
    pub(crate) fn end_all_plugins(&mut self) {
        let grace_ms = u32::try_from(waits::UNASKED_END_GRACE.as_millis()).unwrap_or(u32::MAX);
        for running in self.plugins() {
            self.end_plugin(&wire::EndPlugin {
                plugin: running.plugin,
                instance: running.instance,
                grace_ms,
            });
        }
    }

    /// What runs.
    #[must_use]
    pub fn plugins(&self) -> Vec<wire::RunningPlugin> {
        self.containers
            .iter()
            .filter_map(|(name, c)| {
                let run = c.run.as_ref()?;
                matches!(run.phase, Phase::Running).then(|| wire::RunningPlugin {
                    plugin: name.clone(),
                    instance: run.instance.clone(),
                })
            })
            .collect()
    }

    /// Why a unit may not be here: one that acts outside every box has no place on the node of a
    /// cluster.
    pub fn check_unit(&self, reach: wire::Reach) -> Result<(), ServiceError> {
        match reach {
            wire::Reach::InBox | wire::Reach::Elsewhere => Ok(()),
            wire::Reach::ThisMachine => {
                refused("a unit that acts outside every box has no place on the node of a cluster")
            }
            wire::Reach::Unspecified => refused("it is not said where the unit acts"),
        }
    }

    /// What there is to say since this was asked last.
    pub fn tells(&mut self) -> Vec<Tell> {
        std::mem::take(&mut self.tells)
    }

    pub(crate) fn next_due(&self) -> Option<Instant> {
        self.containers
            .values()
            .filter_map(|c| c.run.as_ref()?.deadline())
            .min()
    }

    pub(crate) fn due(&mut self, now: Instant) {
        for (name, container) in &mut self.containers {
            container.due(name, now, &mut self.tells);
        }
    }
}

impl Drop for Cluster {
    /// Lets go of the wrappers. What runs goes on.
    fn drop(&mut self) {
        for task in &self.accepting {
            task.abort();
        }
    }
}

/// A cluster has no boxes of commands.
pub(crate) const NO_BOXES: &str = "a cluster has no boxes of commands: a computer runs them";

/// Writes another token into `folder`, and returns its digest.
fn new_token(folder: &Path) -> io::Result<[u8; 32]> {
    let mut random = [0; 32];
    getrandom(&mut random, GetRandomFlags::empty())?;
    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let path = folder.join(TOKEN_NAME);
    // Made anew, so that nothing is written through what is at that name.
    match fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(token.as_bytes())?;
    file.set_permissions(fs::Permissions::from_mode(0o640))?;
    Ok(Sha256::digest(token.as_bytes()).into())
}

/// Takes the connections of one folder. The plugin runs as the same user as its wrapper and can
/// connect too, as often as it likes. So a connection counts for nothing before it said the token,
/// and of those that did not, the oldest makes room for a new one.
async fn accept(listener: UnixListener, plugin: String, token: [u8; 32], events: Sender<Event>) {
    let mut hearing = JoinSet::new();
    let mut strangers: VecDeque<AbortHandle> = VecDeque::new();
    // Said once, since the plugin decides how often it happens.
    let mut warned = false;
    loop {
        tokio::select! {
            came = listener.accept() => match came {
                Ok((stream, _)) => {
                    if strangers.len() >= MOST_STRANGERS
                        && let Some(oldest) = strangers.pop_front()
                    {
                        oldest.abort();
                    }
                    let heard = hear(stream, plugin.clone(), token);
                    strangers.push_back(hearing.spawn(heard));
                }
                Err(error) => {
                    eprintln!("a connection of the wrapper of {plugin} was not taken: {error}");
                    tokio::time::sleep(ACCEPT_AGAIN).await;
                }
            },
            Some(heard) = hearing.join_next() => {
                strangers.retain(|stranger| !stranger.is_finished());
                match heard {
                    Ok(Some((stream, running))) => {
                        let came = Event::Came(plugin.clone(), stream, running);
                        if events.send(came).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) if !warned => {
                        warned = true;
                        eprintln!("who connected is not the wrapper of {plugin}");
                    }
                    // Or it made room for another.
                    _ => {}
                }
            }
        }
    }
}

/// The connection of the wrapper and the start that it says runs, `None` for whoever does not say
/// the token.
async fn hear(
    stream: UnixStream,
    plugin: String,
    token: [u8; 32],
) -> Option<(UnixStream, Option<String>)> {
    let first = tokio::time::timeout(
        waits::HELLO_WITHIN,
        frames::read_at_most(&stream, MOST_HELLO),
    );
    let (frame, _) = first.await.ok()?.ok()??;
    let message = wire::WrapperToLauncher::decode(frame.as_slice()).ok()?;
    let Some(wire::wrapper_to_launcher::Message::Hello(hello)) = message.message else {
        return None;
    };
    // The digests are compared, so that the time it takes says nothing of the token.
    let said: [u8; 32] = Sha256::digest(hello.token.as_bytes()).into();
    if said != token || hello.plugin != plugin {
        return None;
    }
    Some((stream, hello.running.map(|r| r.instance)))
}
