//! The launcher's side of its sockets: the core's, and that of the connection that may open boxes.
//!
//! A frame is four bytes of length, big-endian, and then the message. Open files come with the first
//! byte of theirs.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adam_contract::launcher::v1beta2 as wire;
use prost::Message as _;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, Shutdown, recvmsg, sendmsg, shutdown,
};
use tokio::io::Interest;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{Sender, UnboundedReceiver, UnboundedSender};
use tokio::task::AbortHandle;

use crate::service::waits;
use crate::{BOXES_SOCKET, CommandError, Happened, Layout, Service, ServiceError, Tell};

/// The most bytes of one message.
const MOST_FRAME: usize = 16 << 20;
/// The longest path of a socket that also fits in the address of one on macOS.
const MOST_SOCKET_PATH: usize = 103;
/// How long the other side may take to read a message. One that does not read has the connection
/// closed, and asks for everything again when it comes back.
const WRITE_WITHIN: Duration = Duration::from_secs(10);
/// The pause after a connection could not be taken.
const ACCEPT_AGAIN: Duration = Duration::from_millis(50);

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
struct Peer {
    generation: u64,
    stream: Arc<UnixStream>,
    out: UnboundedSender<Outgoing>,
    tasks: [AbortHandle; 2],
}

impl Peer {
    fn new(side: Side, generation: u64, stream: UnixStream, incoming: Sender<Incoming>) -> Self {
        let stream = Arc::new(stream);
        let (out, queue) = tokio::sync::mpsc::unbounded_channel();
        let reader = tokio::spawn(read(side, generation, stream.clone(), incoming));
        let writer = tokio::spawn(write(stream.clone(), queue));
        Self {
            generation,
            stream,
            out,
            tasks: [reader.abort_handle(), writer.abort_handle()],
        }
    }

    fn send(&self, message: &impl prost::Message, files: Vec<OwnedFd>) {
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

async fn read(side: Side, generation: u64, stream: Arc<UnixStream>, incoming: Sender<Incoming>) {
    loop {
        match read_frame(&stream).await {
            Ok(Some((frame, files))) => {
                let came = Incoming::Frame(side, generation, frame, files);
                if incoming.send(came).await.is_err() {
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
    let _ = incoming.send(Incoming::Closed(side, generation)).await;
}

/// The next frame and the files that came with it, `None` at the end of the connection.
async fn read_frame(stream: &UnixStream) -> io::Result<Option<(Vec<u8>, Vec<OwnedFd>)>> {
    let mut files = Vec::new();
    let mut header = [0; 4];
    if !fill(stream, &mut header, &mut files).await? {
        return Ok(None);
    }
    let length = u32::from_be_bytes(header) as usize;
    if length > MOST_FRAME {
        return Err(io::Error::other(format!("a message of {length} bytes")));
    }
    // Grown as it comes, so that a length alone takes no memory.
    let mut body = Vec::new();
    let mut some = vec![0; length.min(64 << 10)];
    while body.len() < length {
        let next = some.len().min(length - body.len());
        let Some(next) = some.get_mut(..next) else {
            break;
        };
        if !fill(stream, next, &mut files).await? {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        body.extend_from_slice(next);
    }
    Ok(Some((body, files)))
}

/// Fills all of `into`, and no byte more, so that no file of the next frame comes along. `false`:
/// the connection ended before the first byte.
async fn fill(stream: &UnixStream, into: &mut [u8], files: &mut Vec<OwnedFd>) -> io::Result<bool> {
    let mut done = 0;
    while let Some(rest) = into.get_mut(done..).filter(|rest| !rest.is_empty()) {
        stream.readable().await?;
        match stream.try_io(Interest::READABLE, || receive(stream, rest, files)) {
            Ok(0) if done == 0 => return Ok(false),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => done += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

fn receive(stream: &UnixStream, into: &mut [u8], files: &mut Vec<OwnedFd>) -> io::Result<usize> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    // Without the flag a process that the launcher starts would have what came.
    let got = recvmsg(
        stream,
        &mut [IoSliceMut::new(into)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(came) = message {
            files.extend(came);
        }
    }
    if got.flags.contains(ReturnFlags::CTRUNC) || files.len() > 4 {
        return Err(io::Error::other("more open files than any message takes"));
    }
    Ok(got.bytes)
}

async fn write(stream: Arc<UnixStream>, mut queue: tokio::sync::mpsc::UnboundedReceiver<Outgoing>) {
    while let Some(message) = queue.recv().await {
        let sent = tokio::time::timeout(WRITE_WITHIN, write_one(&stream, &message)).await;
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

async fn write_one(stream: &UnixStream, message: &Outgoing) -> io::Result<()> {
    let mut done = 0;
    while let Some(rest) = message.frame.get(done..).filter(|rest| !rest.is_empty()) {
        stream.writable().await?;
        let files: &[OwnedFd] = if done == 0 { &message.files } else { &[] };
        match stream.try_io(Interest::WRITABLE, || transmit(stream, rest, files)) {
            Ok(count) => done += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn transmit(stream: &UnixStream, bytes: &[u8], files: &[OwnedFd]) -> io::Result<usize> {
    use std::os::fd::AsFd as _;
    let borrowed: Vec<_> = files.iter().map(|file| file.as_fd()).collect();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !borrowed.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&borrowed)) {
        return Err(io::Error::other("too many open files for one message"));
    }
    Ok(sendmsg(
        stream,
        &[IoSlice::new(bytes)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?)
}

/// Opens a socket that only this user connects to, in place of the one that is there.
fn listen_at(path: &Path) -> io::Result<UnixListener> {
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

/// The sockets of the launcher of one body.
pub struct Server {
    core: UnixListener,
    boxes: UnixListener,
}

impl Server {
    /// Listens for the body in `folder`. Only the launcher that holds the body, as a [`Service`]
    /// does, may, since it takes the place of the sockets that are there.
    pub fn listen(folder: &Path) -> io::Result<Self> {
        let boxes = listen_at(&Layout::of(folder).door().join(BOXES_SOCKET))?;
        // The last, since who waits for the launcher waits for this one.
        let core = listen_at(&folder.join("launcher.sock"))?;
        Ok(Self { core, boxes })
    }

    /// Answers until `stop` is done, and returns the service. It runs on a runtime with one thread.
    pub async fn serve(
        self,
        service: Service,
        mut happened: UnboundedReceiver<Happened>,
        stop: impl Future<Output = ()>,
    ) -> Service {
        let (sender, mut incoming) = tokio::sync::mpsc::channel(16);
        let mut desk = Desk {
            service,
            incoming: sender,
            core: None,
            boxes: None,
            generation: 0,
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
                came = self.boxes.accept() => desk.connect(Side::Boxes, came.map(|c| c.0)).await,
                Some(came) = incoming.recv() => desk.take(came).await,
                Some(came) = happened.recv() => desk.service.on(came),
                () = wait => desk.service.due(Instant::now()),
                _ = look.tick() => desk.service.look(),
                () = unheard => {
                    alone = None;
                    desk.service.end_all_plugins();
                }
            }
        }
        desk.service
    }
}

/// What the serving keeps beside the service: who is connected, and who waits for which answer.
struct Desk {
    service: Service,
    incoming: Sender<Incoming>,
    core: Option<Peer>,
    boxes: Option<Peer>,
    generation: u64,
    /// By plugin and instance.
    starts: BTreeMap<(String, String), Asker>,
    ends: BTreeMap<(String, String), Vec<Asker>>,
    /// By the beginning of the keys.
    erasing: BTreeMap<String, Vec<Asker>>,
}

impl Desk {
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
        let peer = Peer::new(side, self.generation, stream, self.incoming.clone());
        *self.peer(side) = Some(peer);
    }

    fn meet_core(&mut self, stream: &UnixStream) -> Result<(), String> {
        let found = stream.peer_cred().map_err(|error| error.to_string())?;
        let pid = found
            .pid()
            .and_then(|pid| u32::try_from(pid).ok())
            .ok_or("its process is not known")?;
        self.service
            .core_runs(pid)
            .map_err(|error| error.to_string())?;
        if let Err(error) = self.service.weigh_core(pid) {
            eprintln!("the core has no weight against the boxes: {error}");
        }
        Ok(())
    }

    async fn take(&mut self, came: Incoming) {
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
            Side::Core => self.core_asks(&frame, files).await,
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

    async fn core_asks(&mut self, frame: &[u8], files: Vec<OwnedFd>) -> Result<(), String> {
        use wire::core_to_launcher::Request;
        use wire::launcher_to_core::Message;
        let request = wire::CoreToLauncher::decode(frame).map_err(|error| error.to_string())?;
        let Some(generation) = self.core.as_ref().map(|p| p.generation) else {
            return Ok(());
        };
        let asker = (generation, request.id);
        match request.request {
            Some(Request::StartPlugin(start)) => {
                let key = (start.plugin.clone(), start.instance.clone());
                if let Err(error) = self.service.start_plugin(start, files).await {
                    let not = wire::PluginNotStarted {
                        plugin: key.0,
                        instance: key.1,
                        reason: error.to_string(),
                    };
                    self.to_core(asker, Message::PluginNotStarted(not), Vec::new());
                } else {
                    self.starts.insert(key, asker);
                }
            }
            Some(Request::EndPlugin(end)) => {
                let key = (end.plugin.clone(), end.instance.clone());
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

    fn boxes_ask(&mut self, frame: &[u8], files: &[OwnedFd]) -> Result<(), String> {
        use wire::launcher_to_sandbox::Message;
        use wire::sandbox_to_launcher::Request;
        if !files.is_empty() {
            return Err("open files came with a request that takes none".into());
        }
        let request = wire::SandboxToLauncher::decode(frame).map_err(|error| error.to_string())?;
        let Some(generation) = self.boxes.as_ref().map(|p| p.generation) else {
            return Ok(());
        };
        let asker = (generation, request.id);
        let failed = |error: ServiceError| error.to_string();
        let answer = match request.request {
            Some(Request::GetUnit(_)) => Message::Unit(self.service.unit().map_err(failed)?),
            Some(Request::OpenBox(open)) => match self.service.open_box(&open) {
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
            Some(Request::LookAtBox(look)) => Message::BoxState(
                self.service
                    .look_at_box(look.name.as_ref())
                    .map_err(failed)?,
            ),
            Some(Request::SignalBox(signal)) => {
                Message::BoxState(self.service.signal_box(&signal).map_err(failed)?)
            }
            Some(Request::ForgetBox(forget)) => {
                self.service
                    .forget_box(&forget.repeat_key)
                    .map_err(failed)?;
                Message::BoxForgotten(wire::BoxForgotten {
                    repeat_key: forget.repeat_key,
                })
            }
            Some(Request::ListBoxes(_)) => Message::BoxListing(wire::BoxListing {
                boxes: self.service.boxes().map_err(failed)?,
            }),
            Some(Request::EraseBoxes(erase)) => {
                self.erasing
                    .entry(erase.key_prefix.clone())
                    .or_default()
                    .push(asker);
                // Answered once nothing of them is left.
                return self.service.erase_boxes(&erase.key_prefix).map_err(failed);
            }
            None => {
                return Err(
                    "the connection asked for something this launcher does not know".into(),
                );
            }
        };
        self.to_boxes(asker, answer);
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
