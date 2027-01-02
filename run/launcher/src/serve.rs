//! The launcher's side of its sockets: the core's, and that of the connection that may open boxes.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::future::Future;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adam_contract::launcher::v1beta2 as wire;
use prost::Message as _;
use rustix::net::{Shutdown, shutdown};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{Sender, UnboundedReceiver, UnboundedSender};
use tokio::task::AbortHandle;

use crate::cluster::{Event, NO_BOXES};
use crate::plugins::Begun;
use crate::service::{Served, Serving, waits};
use crate::{
    BOXES_SOCKET, Cluster, CommandError, Events, Happened, Held, Layout, Service, ServiceError,
    Tell, frames,
};

/// The longest path of a socket that also fits in the address of one on macOS.
const MOST_SOCKET_PATH: usize = 103;
/// How long the other side may take to read a message. One that does not read has the connection
/// closed, and asks for everything again when it comes back.
const WRITE_WITHIN: Duration = Duration::from_secs(10);
/// The pause after a connection could not be taken.
pub(crate) const ACCEPT_AGAIN: Duration = Duration::from_millis(50);

/// Which socket a connection came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Core,
    Boxes,
}

enum Incoming {
    Frame(Side, u64, Vec<u8>, Vec<OwnedFd>),
    Closed(Side, u64),
}

/// One request that is answered later: the connection it came on, and its number there.
type Asker = (u64, u64);

struct Outgoing {
    frame: Vec<u8>,
    files: Vec<OwnedFd>,
}

/// The present connection of one side.
pub(crate) struct Peer {
    pub(crate) generation: u64,
    stream: Arc<UnixStream>,
    out: UnboundedSender<Outgoing>,
    tasks: [AbortHandle; 2],
}

impl Peer {
    /// Reads and writes `stream`. What comes goes to `incoming` as `came` makes it, and `None`
    /// once the connection is over.
    pub(crate) fn new<T: Send + 'static>(
        generation: u64,
        stream: UnixStream,
        incoming: Sender<T>,
        came: impl Fn(Option<(Vec<u8>, Vec<OwnedFd>)>) -> T + Send + 'static,
    ) -> Self {
        let stream = Arc::new(stream);
        let (out, queue) = tokio::sync::mpsc::unbounded_channel();
        let reader = tokio::spawn(read(stream.clone(), incoming, came));
        let writer = tokio::spawn(write(stream.clone(), queue));
        Self {
            generation,
            stream,
            out,
            tasks: [reader.abort_handle(), writer.abort_handle()],
        }
    }

    pub(crate) fn send(&self, message: &impl prost::Message, files: Vec<OwnedFd>) {
        let length = message.encoded_len();
        let mut frame = Vec::with_capacity(4 + length);
        // A message of the launcher is far below the limit of the length's four bytes.
        frame.extend(u32::try_from(length).unwrap_or(u32::MAX).to_be_bytes());
        frame.extend(message.encode_to_vec());
        // The writer is gone only with the connection.
        let _ = self.out.send(Outgoing { frame, files });
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        // It fails for a connection that is over already.
        let _ = shutdown(&self.stream, Shutdown::Both);
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn read<T>(
    stream: Arc<UnixStream>,
    incoming: Sender<T>,
    came: impl Fn(Option<(Vec<u8>, Vec<OwnedFd>)>) -> T,
) {
    loop {
        match frames::read(&stream).await {
            Ok(Some(frame)) => {
                if incoming.send(came(Some(frame))).await.is_err() {
                    return;
                }
            }
            Ok(None) => break,
            Err(error) => {
                eprintln!("a connection to the launcher broke off: {error}");
                break;
            }
        }
    }
    let _ = incoming.send(came(None)).await;
}

async fn write(stream: Arc<UnixStream>, mut queue: tokio::sync::mpsc::UnboundedReceiver<Outgoing>) {
    while let Some(message) = queue.recv().await {
        let sent = tokio::time::timeout(
            WRITE_WITHIN,
            frames::write(&stream, &message.frame, &message.files),
        )
        .await;
        let failed = match sent {
            Ok(Ok(())) => continue,
            Ok(Err(error)) => error,
            Err(_) => io::ErrorKind::TimedOut.into(),
        };
        eprintln!("a message did not go out: {failed}");
        // The reader sees the end and speaks for the connection.
        let _ = shutdown(&stream, Shutdown::Both);
        return;
    }
}

/// Opens a socket that only this user connects to, in place of the one that is there.
pub(crate) fn listen_at(path: &Path) -> io::Result<UnixListener> {
    if path.as_os_str().len() > MOST_SOCKET_PATH {
        return Err(io::Error::other(format!(
            "the path of a socket has at most {MOST_SOCKET_PATH} bytes: {}",
            path.display()
        )));
    }
    // The one of a launcher that ended. No other runs, or this one had not come so far.
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// What is served: a body on a computer, or a Pod.
trait Launch {
    /// What comes to it beside the requests.
    type Happened;

    fn core_back_within(&self) -> Duration;
    fn tells(&mut self) -> Vec<Tell>;
    fn on(&mut self, happened: Self::Happened);
    fn next_due(&self) -> Option<Instant>;
    fn due(&mut self, now: Instant);
    /// Does what is done from time to time.
    fn look(&mut self);
    /// The core connected, as the process `pid` when that is known.
    fn meet_core(&mut self, pid: Option<u32>) -> Result<(), String>;
    /// A start that waits for something that takes a while.
    type Starting;

    /// Starts a plugin, or returns what the start waits for, without which it goes no further.
    /// No other start begins meanwhile.
    fn begin_start(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<Option<(Self::Starting, Serving)>, ServiceError>;
    fn finish_start(
        &mut self,
        starting: Self::Starting,
        served: Served,
    ) -> Result<(), ServiceError>;
    /// As [`Launch::finish_start`], for a start that is not to be made after all.
    fn call_off_start(&mut self, starting: Self::Starting, served: Served);
    fn end_plugin(&mut self, end: &wire::EndPlugin);
    fn plugins(&self) -> Vec<wire::RunningPlugin>;
    fn check_unit(&self, reach: wire::Reach) -> Result<Option<Held>, ServiceError>;
    fn boxes_ask(
        &mut self,
        request: wire::sandbox_to_launcher::Request,
    ) -> Result<BoxAnswer, String>;
    fn end_all_plugins(&mut self);
}

/// The answer to a request about boxes.
enum BoxAnswer {
    Now(wire::launcher_to_sandbox::Message),
    /// Once nothing of the boxes of this beginning of keys is left.
    WhenErased(String),
}

impl Launch for Cluster {
    type Happened = Event;

    fn core_back_within(&self) -> Duration {
        waits::CORE_BACK_WITHIN
    }

    fn tells(&mut self) -> Vec<Tell> {
        Cluster::tells(self)
    }

    fn on(&mut self, event: Event) {
        Cluster::on(self, event);
    }

    fn next_due(&self) -> Option<Instant> {
        Cluster::next_due(self)
    }

    fn due(&mut self, now: Instant) {
        Cluster::due(self, now);
    }

    fn look(&mut self) {}

    /// No plugin container has a file of the core's.
    fn meet_core(&mut self, _: Option<u32>) -> Result<(), String> {
        Ok(())
    }

    /// A start in a Pod waits for nothing of this kind.
    type Starting = Infallible;

    fn begin_start(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<Option<(Infallible, Serving)>, ServiceError> {
        Cluster::start_plugin(self, start, sockets).map(|()| None)
    }

    fn finish_start(&mut self, starting: Infallible, _: Served) -> Result<(), ServiceError> {
        match starting {}
    }

    fn call_off_start(&mut self, starting: Infallible, _: Served) {
        match starting {}
    }

    fn end_plugin(&mut self, end: &wire::EndPlugin) {
        Cluster::end_plugin(self, end);
    }

    fn plugins(&self) -> Vec<wire::RunningPlugin> {
        Cluster::plugins(self)
    }

    fn check_unit(&self, reach: wire::Reach) -> Result<Option<Held>, ServiceError> {
        Cluster::check_unit(self, reach).map(|()| None)
    }

    fn boxes_ask(&mut self, _: wire::sandbox_to_launcher::Request) -> Result<BoxAnswer, String> {
        Err(NO_BOXES.into())
    }

    fn end_all_plugins(&mut self) {
        Cluster::end_all_plugins(self);
    }
}

impl Launch for Service {
    type Happened = Happened;

    fn core_back_within(&self) -> Duration {
        Service::core_back_within(self)
    }

    fn tells(&mut self) -> Vec<Tell> {
        Service::tells(self)
    }

    fn on(&mut self, happened: Happened) {
        Service::on(self, happened);
    }

    fn next_due(&self) -> Option<Instant> {
        Service::next_due(self)
    }

    fn due(&mut self, now: Instant) {
        Service::due(self, now);
    }

    fn look(&mut self) {
        Service::look(self);
    }

    fn meet_core(&mut self, pid: Option<u32>) -> Result<(), String> {
        let pid = pid.ok_or("its process is not known")?;
        self.core_runs(pid).map_err(|error| error.to_string())?;
        if let Err(error) = self.weigh_core(pid) {
            eprintln!("the core has no weight against the boxes: {error}");
        }
        Ok(())
    }

    type Starting = Begun;

    fn begin_start(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<Option<(Begun, Serving)>, ServiceError> {
        match Service::begin_start(self, start, sockets)? {
            (begun, Some(serving)) => Ok(Some((begun, serving))),
            (begun, None) => Service::finish_start(self, begun, None).map(|()| None),
        }
    }

    fn finish_start(&mut self, begun: Begun, served: Served) -> Result<(), ServiceError> {
        Service::finish_start(self, begun, Some(served))
    }

    fn call_off_start(&mut self, begun: Begun, served: Served) {
        Service::call_off_start(self, begun, served);
    }

    fn end_plugin(&mut self, end: &wire::EndPlugin) {
        Service::end_plugin(self, end);
    }

    fn plugins(&self) -> Vec<wire::RunningPlugin> {
        Service::plugins(self)
    }

    fn check_unit(&self, reach: wire::Reach) -> Result<Option<Held>, ServiceError> {
        Service::check_unit(self, reach)
    }

    fn end_all_plugins(&mut self) {
        Service::end_all_plugins(self);
    }

    fn boxes_ask(
        &mut self,
        request: wire::sandbox_to_launcher::Request,
    ) -> Result<BoxAnswer, String> {
        use wire::launcher_to_sandbox::Message;
        use wire::sandbox_to_launcher::Request;
        let failed = |error: ServiceError| error.to_string();
        let answer = match request {
            Request::GetUnit(_) => Message::Unit(self.unit().map_err(failed)?),
            Request::OpenBox(open) => match self.open_box(&open) {
                Ok(output_path) => Message::BoxOpened(wire::BoxOpened {
                    name: open.name,
                    output_path,
                }),
                Err(ServiceError::Commands(CommandError::Exists)) => {
                    Message::BoxExists(wire::BoxExists { name: open.name })
                }
                Err(error) => Message::BoxNotOpened(wire::BoxNotOpened {
                    name: open.name,
                    reason: error.to_string(),
                }),
            },
            Request::LookAtBox(look) => {
                Message::BoxState(self.look_at_box(look.name.as_ref()).map_err(failed)?)
            }
            Request::SignalBox(signal) => {
                Message::BoxState(self.signal_box(&signal).map_err(failed)?)
            }
            Request::ForgetBox(forget) => {
                self.forget_box(&forget.repeat_key).map_err(failed)?;
                Message::BoxForgotten(wire::BoxForgotten {
                    repeat_key: forget.repeat_key,
                })
            }
            Request::KeepMark(keep) => {
                self.keep_mark(keep.mark).map_err(failed)?;
                Message::MarkKept(wire::MarkKept {})
            }
            Request::ListBoxes(_) => Message::BoxListing(wire::BoxListing {
                boxes: self.boxes().map_err(failed)?,
            }),
            Request::EraseBoxes(erase) => {
                self.erase_boxes(&erase.key_prefix, erase.names_stay_free)
                    .map_err(failed)?;
                return Ok(BoxAnswer::WhenErased(erase.key_prefix));
            }
        };
        Ok(BoxAnswer::Now(answer))
    }
}

/// The sockets of the launcher of one body.
pub struct Server {
    core: UnixListener,
    /// `None` in a cluster, which has no boxes of commands.
    boxes: Option<UnixListener>,
}

impl Server {
    /// Listens for the body in `folder`. Only the launcher that holds the body, as a [`Service`]
    /// does, may, since it takes the place of the sockets that are there.
    pub fn listen(folder: &Path) -> io::Result<Self> {
        let boxes = listen_at(&Layout::of(folder).door().join(BOXES_SOCKET))?;
        // The last, since who waits for the launcher waits for this one.
        let core = listen_at(&folder.join("launcher.sock"))?;
        Ok(Self {
            core,
            boxes: Some(boxes),
        })
    }

    /// Listens for the core of a Pod in `folder`, as [`Server::listen`] does.
    pub fn listen_cluster(folder: &Path) -> io::Result<Self> {
        Ok(Self {
            core: listen_at(&folder.join("launcher.sock"))?,
            boxes: None,
        })
    }

    /// Answers until `stop` is done, and returns the service. It runs on a runtime with one thread.
    pub async fn serve(
        self,
        service: Service,
        mut happened: UnboundedReceiver<Happened>,
        stop: impl Future<Output = ()>,
    ) -> Service {
        self.answer(service, async || happened.recv().await, stop)
            .await
    }

    /// As [`Server::serve`], for a Pod.
    pub async fn serve_cluster(
        self,
        cluster: Cluster,
        mut events: Events,
        stop: impl Future<Output = ()>,
    ) -> Cluster {
        self.answer(cluster, async || events.next().await, stop)
            .await
    }

    async fn answer<L: Launch>(
        self,
        service: L,
        mut happened: impl AsyncFnMut() -> Option<L::Happened>,
        stop: impl Future<Output = ()>,
    ) -> L {
        let (sender, mut incoming) = tokio::sync::mpsc::channel(16);
        let mut desk = Desk {
            service,
            incoming: sender,
            core: None,
            boxes: None,
            generation: 0,
            waiting: VecDeque::new(),
            opening: None,
            starts: BTreeMap::new(),
            ends: BTreeMap::new(),
            erasing: BTreeMap::new(),
        };
        let mut look = tokio::time::interval(waits::LOOK_EVERY);
        let within = desk.service.core_back_within();
        // When the plugins end unless a core is connected before. Also from the start: a launcher
        // that took plugins up may never hear from a core.
        let mut alone = Some(Instant::now() + within);
        let mut had_core = false;
        tokio::pin!(stop);
        loop {
            desk.forsake();
            desk.start_next();
            desk.tell();
            if desk.core.is_some() {
                (alone, had_core) = (None, true);
            } else if had_core {
                (alone, had_core) = (Some(Instant::now() + within), false);
            }
            let due = desk.service.next_due();
            let wait = async {
                match due {
                    Some(due) => tokio::time::sleep_until(due.into()).await,
                    None => std::future::pending().await,
                }
            };
            let unheard = async {
                match alone {
                    Some(end) => tokio::time::sleep_until(end.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = &mut stop => break,
                came = self.core.accept() => desk.connect(Side::Core, came.map(|c| c.0)).await,
                came = accept(self.boxes.as_ref()) => desk.connect(Side::Boxes, came.map(|c| c.0)).await,
                Some(came) = incoming.recv() => desk.take(came),
                served = async {
                    match &mut desk.opening {
                        Some(opening) => opening.served.as_mut().await,
                        None => std::future::pending().await,
                    }
                } => desk.served(served),
                Some(came) = happened() => desk.service.on(came),
                () = wait => desk.service.due(Instant::now()),
                _ = look.tick() => desk.service.look(),
                () = unheard => {
                    alone = None;
                    desk.call_off(|_, _| true, Some("no core came back for it"));
                    desk.service.end_all_plugins();
                }
            }
        }
        // The gateway is not left in the middle of a change.
        if let Some(opening) = desk.opening.take() {
            let served = opening.served.await;
            desk.service.call_off_start(opening.starting, served);
        }
        desk.service
    }
}

/// A start of which nothing was done.
struct Waiting {
    asker: Asker,
    start: wire::StartPlugin,
    files: Vec<OwnedFd>,
}

struct InFlight<S> {
    asker: Asker,
    /// Plugin and instance.
    key: (String, String),
    starting: S,
    served: Serving,
    /// It is not to be made any more, and whoever asked has heard that.
    called_off: bool,
}

/// What the serving keeps beside the service: who is connected, and who waits for which answer.
struct Desk<L: Launch> {
    service: L,
    incoming: Sender<Incoming>,
    core: Option<Peer>,
    boxes: Option<Peer>,
    generation: u64,
    /// The starts that have not begun, since they are made one after another.
    waiting: VecDeque<Waiting>,
    /// The start that waits for its doors. The launcher goes on with all else meanwhile.
    opening: Option<InFlight<L::Starting>>,
    /// By plugin and instance.
    starts: BTreeMap<(String, String), Asker>,
    ends: BTreeMap<(String, String), Vec<Asker>>,
    /// By the beginning of the keys.
    erasing: BTreeMap<String, Vec<Asker>>,
}

impl<L: Launch> Desk<L> {
    fn peer(&mut self, side: Side) -> &mut Option<Peer> {
        match side {
            Side::Core => &mut self.core,
            Side::Boxes => &mut self.boxes,
        }
    }

    /// Takes a connection in the place of the one before, which means that the other side was
    /// started anew.
    async fn connect(&mut self, side: Side, came: io::Result<UnixStream>) {
        let stream = match came {
            Ok(stream) => stream,
            Err(error) => {
                eprintln!("a connection was not taken: {error}");
                tokio::time::sleep(ACCEPT_AGAIN).await;
                return;
            }
        };
        if side == Side::Core
            && let Err(error) = self.meet_core(&stream)
        {
            eprintln!("the core is not served: {error}");
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        let peer = Peer::new(
            generation,
            stream,
            self.incoming.clone(),
            move |came| match came {
                Some((frame, files)) => Incoming::Frame(side, generation, frame, files),
                None => Incoming::Closed(side, generation),
            },
        );
        *self.peer(side) = Some(peer);
    }

    fn meet_core(&mut self, stream: &UnixStream) -> Result<(), String> {
        let found = stream.peer_cred().map_err(|error| error.to_string())?;
        let pid = found.pid().and_then(|pid| u32::try_from(pid).ok());
        self.service.meet_core(pid)
    }

    fn take(&mut self, came: Incoming) {
        let (side, generation) = match &came {
            Incoming::Frame(side, generation, ..) | Incoming::Closed(side, generation) => {
                (*side, *generation)
            }
        };
        // What is left of a connection that another took the place of says nothing.
        if self.peer(side).as_ref().map(|p| p.generation) != Some(generation) {
            return;
        }
        let Incoming::Frame(_, _, frame, files) = came else {
            *self.peer(side) = None;
            return;
        };
        let taken = match side {
            Side::Core => self.core_asks(&frame, files),
            Side::Boxes => self.boxes_ask(&frame, &files),
        };
        if let Err(why) = taken {
            // There is no answer that says so. The other side asks again on a new connection.
            eprintln!("a request could not be answered: {why}");
            *self.peer(side) = None;
        }
    }

    fn to_core(&self, asker: Asker, message: wire::launcher_to_core::Message, files: Vec<OwnedFd>) {
        let (generation, id) = asker;
        if let Some(peer) = self.core.as_ref().filter(|p| p.generation == generation) {
            let answer = wire::LauncherToCore {
                id,
                message: Some(message),
            };
            peer.send(&answer, files);
        }
    }

    fn to_boxes(&self, asker: Asker, message: wire::launcher_to_sandbox::Message) {
        let (generation, id) = asker;
        if let Some(peer) = self.boxes.as_ref().filter(|p| p.generation == generation) {
            let answer = wire::LauncherToSandbox {
                id,
                message: Some(message),
            };
            peer.send(&answer, Vec::new());
        }
    }

    fn core_asks(&mut self, frame: &[u8], files: Vec<OwnedFd>) -> Result<(), String> {
        use wire::core_to_launcher::Request;
        use wire::launcher_to_core::Message;
        let request = wire::CoreToLauncher::decode(frame).map_err(|error| error.to_string())?;
        let Some(generation) = self.core.as_ref().map(|p| p.generation) else {
            return Ok(());
        };
        let asker = (generation, request.id);
        match request.request {
            Some(Request::StartPlugin(start)) => {
                self.waiting.push_back(Waiting {
                    asker,
                    start,
                    files,
                });
            }
            Some(Request::EndPlugin(end)) => {
                let key = (end.plugin.clone(), end.instance.clone());
                self.call_off(
                    |_, of| *of == key,
                    Some("it was asked to end before it started"),
                );
                self.ends.entry(key).or_default().push(asker);
                self.service.end_plugin(&end);
            }
            Some(Request::List(_)) => {
                let listing = wire::Listing {
                    plugins: self.service.plugins(),
                };
                self.to_core(asker, Message::Listing(listing), Vec::new());
            }
            Some(Request::CheckUnit(check)) => {
                let (reason, lock) = match self.service.check_unit(check.reach()) {
                    Ok(lock) => (String::new(), lock),
                    Err(error) => (error.to_string(), None),
                };
                let checked = wire::UnitChecked {
                    allowed: reason.is_empty(),
                    reason,
                };
                // The lock goes with the answer, and the launcher keeps no copy once it is sent.
                let files = lock.map(OwnedFd::from).into_iter().collect();
                self.to_core(asker, Message::UnitChecked(checked), files);
            }
            None => return Err("the core asked for something this launcher does not know".into()),
        }
        Ok(())
    }

    /// Begins starts until one has to wait.
    fn start_next(&mut self) {
        while self.opening.is_none() {
            let Some(Waiting {
                asker,
                start,
                files,
            }) = self.waiting.pop_front()
            else {
                return;
            };
            let key = (start.plugin.clone(), start.instance.clone());
            match self.service.begin_start(start, files) {
                Ok(None) => {
                    self.starts.insert(key, asker);
                }
                Ok(Some((starting, served))) => {
                    self.opening = Some(InFlight {
                        asker,
                        key,
                        starting,
                        served,
                        called_off: false,
                    });
                }
                Err(error) => self.not_started(asker, key, error.to_string()),
            }
        }
    }

    /// Goes on with the start that waited for `served`.
    fn served(&mut self, served: Served) {
        let Some(opening) = self.opening.take() else {
            return;
        };
        if opening.called_off {
            self.service.call_off_start(opening.starting, served);
        } else if let Err(error) = self.service.finish_start(opening.starting, served) {
            self.not_started(opening.asker, opening.key, error.to_string());
        } else {
            self.starts.insert(opening.key, opening.asker);
        }
    }

    /// Gives up the starts that `which` names and that are not made yet. With `why`, whoever asked
    /// hears it.
    fn call_off(&mut self, which: impl Fn(Asker, &(String, String)) -> bool, why: Option<&str>) {
        let mut off = Vec::new();
        self.waiting.retain(|w| {
            let key = (w.start.plugin.clone(), w.start.instance.clone());
            let keep = !which(w.asker, &key);
            if !keep {
                off.push((w.asker, key));
            }
            keep
        });
        if let Some(opening) = &mut self.opening
            && !opening.called_off
            && which(opening.asker, &opening.key)
        {
            opening.called_off = true;
            off.push((opening.asker, opening.key.clone()));
        }
        if let Some(why) = why {
            for (asker, key) in off {
                self.not_started(asker, key, why.to_owned());
            }
        }
    }

    /// A core that is gone got no answer to its starts, and asks again under a new name, so they are
    /// not made.
    fn forsake(&mut self) {
        let core = self.core.as_ref().map(|p| p.generation);
        self.call_off(|asker, _| Some(asker.0) != core, None);
    }

    fn not_started(&self, asker: Asker, (plugin, instance): (String, String), reason: String) {
        let not = wire::PluginNotStarted {
            plugin,
            instance,
            reason,
        };
        let not = wire::launcher_to_core::Message::PluginNotStarted(not);
        self.to_core(asker, not, Vec::new());
    }

    fn boxes_ask(&mut self, frame: &[u8], files: &[OwnedFd]) -> Result<(), String> {
        if !files.is_empty() {
            return Err("open files came with a request that takes none".into());
        }
        let request = wire::SandboxToLauncher::decode(frame).map_err(|error| error.to_string())?;
        let Some(generation) = self.boxes.as_ref().map(|p| p.generation) else {
            return Ok(());
        };
        let asker = (generation, request.id);
        let Some(request) = request.request else {
            return Err("the connection asked for something this launcher does not know".into());
        };
        match self.service.boxes_ask(request)? {
            BoxAnswer::Now(answer) => self.to_boxes(asker, answer),
            BoxAnswer::WhenErased(prefix) => self.erasing.entry(prefix).or_default().push(asker),
        }
        Ok(())
    }

    /// Sends what the service has to say to whoever waits for it.
    fn tell(&mut self) {
        use wire::launcher_to_core::Message;
        use wire::launcher_to_sandbox::Message as ToBoxes;
        for tell in self.service.tells() {
            match tell {
                Tell::Started(started) => {
                    let key = (started.plugin.clone(), started.instance.clone());
                    if let Some(asker) = self.starts.remove(&key) {
                        self.to_core(asker, Message::PluginStarted(started), Vec::new());
                    }
                }
                Tell::NotStarted(not) => {
                    let key = (not.plugin.clone(), not.instance.clone());
                    if let Some(asker) = self.starts.remove(&key) {
                        self.to_core(asker, Message::PluginNotStarted(not), Vec::new());
                    }
                }
                Tell::Ended(ended) => {
                    let key = (ended.plugin.clone(), ended.instance.clone());
                    if let Some(askers) = self.ends.remove(&key) {
                        for asker in askers {
                            let ended = Message::PluginEnded(ended.clone());
                            self.to_core(asker, ended, Vec::new());
                        }
                    } else if let Some(core) = &self.core {
                        // Without a core it is lost, and the core asks what runs when it comes.
                        let event = (core.generation, 0);
                        self.to_core(event, Message::PluginEnded(ended), Vec::new());
                    }
                }
                Tell::Box(state) => {
                    if let Some(boxes) = &self.boxes {
                        self.to_boxes((boxes.generation, 0), ToBoxes::BoxState(state));
                    }
                }
                Tell::Erased(prefix, result) => {
                    let askers = self.erasing.remove(&prefix).unwrap_or_default();
                    match result {
                        Ok(()) => {
                            for asker in askers {
                                let erased = wire::BoxesErased {
                                    key_prefix: prefix.clone(),
                                };
                                self.to_boxes(asker, ToBoxes::BoxesErased(erased));
                            }
                        }
                        Err(why) => {
                            eprintln!("{prefix} is not erased: {why}");
                            self.boxes = None;
                        }
                    }
                }
                Tell::Problem(what) => eprintln!("{what}"),
            }
        }
    }
}

async fn accept(
    listener: Option<&UnixListener>,
) -> io::Result<(UnixStream, tokio::net::unix::SocketAddr)> {
    match listener {
        Some(listener) => listener.accept().await,
        None => std::future::pending().await,
    }
}
