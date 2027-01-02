//! The wrapper itself: it speaks with one launcher after another and reaps all that ends in its
//! container.

use std::future::Future;
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream as Blocking;
use std::path::Path;
use std::pin::{Pin, pin};
use std::sync::Arc;

use adam_box::{alone, end_all};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{frames, is_plugin_name};
use nix::sys::signal::{Signal, kill};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use prost::Message as _;
use rustix::net::{AddressFamily, SocketAddrUnix, SocketFlags, SocketType, sockopt};
use rustix::process::Rlimit;
use tokio::net::UnixStream;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc::{Receiver, channel};
use tokio::task::AbortHandle;
use tokio::time::{Instant, sleep_until, timeout};

use crate::enter::own_users;
use crate::start::{clean, start};
use crate::{Config, TOKEN_NAME, waits};

/// Why a wrapper does not go on.
#[derive(Debug, thiserror::Error)]
pub enum WrapperError {
    /// A setting that cannot be one.
    #[error("{0}")]
    Refused(String),
    /// What the wrapper needs of the system failed.
    #[error("{what}: {source}")]
    System {
        /// What was done.
        what: &'static str,
        /// Why it failed.
        source: io::Error,
    },
    /// It ends the container, so that the cluster starts it anew.
    #[error("a launcher is there and does not answer: something keeps this wrapper from it: {0}")]
    ShutOut(io::Error),
}

fn system(what: &'static str) -> impl Fn(io::Error) -> WrapperError {
    move |source| WrapperError::System { what, source }
}

fn check(config: &Config) -> Result<(), WrapperError> {
    if !is_plugin_name(&config.plugin) {
        return Err(WrapperError::Refused(format!(
            "{:?} is not the name of a plugin",
            config.plugin
        )));
    }
    let mut paths = vec![("the socket".to_owned(), &config.socket)];
    paths.extend(config.gateway.iter().map(|p| ("the gateway".to_owned(), p)));
    paths.extend(config.ca.iter().map(|p| ("the CA".to_owned(), p)));
    paths.extend(config.keys.iter().map(|(n, p)| (format!("the key {n}"), p)));
    for (what, path) in paths {
        if !path.to_str().is_some_and(clean) {
            return Err(WrapperError::Refused(format!(
                "{what}: {} is not a clean absolute path",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Does what the launcher says until `stop` ends. It has to be the first process of the container,
/// on a runtime of one thread.
pub async fn run(config: Config, stop: impl Future<Output = ()>) -> Result<(), WrapperError> {
    check(&config)?;
    if rustix::process::getuid().is_root() {
        return Err(WrapperError::Refused(
            "the wrapper does not run as root".to_owned(),
        ));
    }
    let open_files = alone().map_err(system("keep to itself"))?;
    if !own_users().map_err(system("look at the map of users"))? {
        eprintln!(
            "adam-wrapper: nothing but the node limits how many processes the plugin starts: its Pod has no user namespace (hostUsers: false)"
        );
    }
    let children = signal(SignalKind::child()).map_err(system("watch for ends"))?;
    Wrapper {
        config: Arc::new(config),
        open_files,
        running: None,
        last: None,
        untold: false,
        connection: None,
        stopping: None,
    }
    .serve(children, stop)
    .await
}

/// One start of the plugin, of which something is left.
struct Run {
    instance: String,
    process: Pid,
    /// The number of the EndPlugin that asked for the end. 0: nobody asked.
    request: u64,
    /// When what still runs gets SIGKILL.
    kill_at: Option<Instant>,
}

type Frame = (Vec<u8>, Vec<OwnedFd>);

struct Connection {
    stream: Arc<UnixStream>,
    frames: Receiver<Frame>,
    reader: AbortHandle,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// What came of one try to reach the launcher.
enum Met {
    Answered(UnixStream),
    /// Nobody listens.
    Nobody,
    Failed(io::Error),
}

struct Wrapper {
    config: Arc<Config>,
    open_files: Rlimit,
    running: Option<Run>,
    /// How the plugin ended last.
    last: Option<wire::PluginEnded>,
    /// Set while the launcher was not told of `last`.
    untold: bool,
    connection: Option<Connection>,
    /// Set when the container is to stop: by when the core may still end the plugin.
    stopping: Option<Instant>,
}

impl Wrapper {
    /// While no launcher is there, the plugin goes on, and the next one takes it up. The plugin
    /// could stand between the two, so only the answer of a launcher and the lack of one count as
    /// well: any other failure for [`Config::shut_out`] is an error.
    async fn serve(
        mut self,
        mut children: tokio::signal::unix::Signal,
        stop: impl Future<Output = ()>,
    ) -> Result<(), WrapperError> {
        let mut stop = pin!(stop);
        let mut meeting: Option<Pin<Box<dyn Future<Output = Met>>>> = None;
        let (mut next_try, mut failing) = (Instant::now(), None::<Instant>);
        loop {
            if self.stopping.is_some() && self.running.is_none() {
                return Ok(());
            }
            let ready = self.connection.is_none() && meeting.is_none();
            let forced = self.stopping.filter(|_| self.unforced());
            let kill_at = self.running.as_ref().and_then(|run| run.kill_at);
            tokio::select! {
                () = &mut stop, if self.stopping.is_none() => {
                    self.stopping = Some(Instant::now() + waits::STOP_WITHIN);
                }
                _ = children.recv() => self.reap().await?,
                () = at(forced), if forced.is_some() => self.signal(waits::STOP_GRACE),
                () = at(kill_at), if kill_at.is_some() => self.signal(std::time::Duration::ZERO),
                () = sleep_until(next_try), if ready => {
                    meeting = Some(Box::pin(meet(self.config.clone(), self.hello())));
                }
                met = async {
                    match meeting.as_mut() {
                        Some(meeting) => meeting.await,
                        None => std::future::pending().await,
                    }
                }, if meeting.is_some() => {
                    meeting = None;
                    next_try = Instant::now() + waits::TRY_AGAIN;
                    match met {
                        Met::Answered(stream) => {
                            failing = None;
                            self.talk(stream).await;
                        }
                        Met::Nobody => failing = None,
                        Met::Failed(error) => match failing {
                            None => {
                                eprintln!("adam-wrapper: the launcher does not answer: {error}");
                                failing = Some(Instant::now());
                            }
                            Some(since) if since.elapsed() > self.config.shut_out => {
                                // The plugin goes with this process, which is the first.
                                return Err(WrapperError::ShutOut(error));
                            }
                            Some(_) => {}
                        },
                    }
                }
                came = async {
                    match self.connection.as_mut() {
                        Some(connection) => connection.frames.recv().await,
                        None => std::future::pending().await,
                    }
                }, if self.connection.is_some() => match came {
                    Some((frame, files)) => self.asked(&frame, files).await,
                    None => {
                        self.connection = None;
                        next_try = Instant::now() + waits::TRY_AGAIN;
                    }
                },
            }
        }
    }

    /// Whether the plugin was not yet made to end because the container is to stop.
    fn unforced(&self) -> bool {
        self.running
            .as_ref()
            .is_some_and(|run| run.kill_at.is_none())
    }

    fn hello(&self) -> wire::WrapperHello {
        // One whose end was not told counts as running until it is.
        let instance = match (&self.running, &self.last) {
            (Some(run), _) => Some(run.instance.clone()),
            (None, Some(last)) if self.untold => Some(last.instance.clone()),
            _ => None,
        };
        wire::WrapperHello {
            plugin: self.config.plugin.clone(),
            running: instance.map(|instance| wire::RunningPlugin {
                plugin: self.config.plugin.clone(),
                instance,
            }),
            token: String::new(),
        }
    }

    async fn talk(&mut self, stream: UnixStream) {
        let stream = Arc::new(stream);
        let (came, frames) = channel(1);
        let from = stream.clone();
        let reader = tokio::spawn(async move {
            loop {
                match frames::read(&from).await {
                    Ok(Some(frame)) => {
                        if came.send(frame).await.is_err() {
                            return;
                        }
                    }
                    Ok(None) => return,
                    Err(error) => {
                        eprintln!("adam-wrapper: the connection broke off: {error}");
                        return;
                    }
                }
            }
        });
        self.connection = Some(Connection {
            stream,
            frames,
            reader: reader.abort_handle(),
        });
        if self.untold {
            self.tell_end(0).await;
        }
    }

    async fn asked(&mut self, frame: &[u8], files: Vec<OwnedFd>) {
        use wire::launcher_to_wrapper::Request;
        let Ok(message) = wire::LauncherToWrapper::decode(frame) else {
            eprintln!("adam-wrapper: the launcher said what is no message");
            self.connection = None;
            return;
        };
        match message.request {
            Some(Request::StartPlugin(request)) => {
                self.answer_start(message.id, &request, files).await;
            }
            Some(Request::EndPlugin(request)) => self.answer_end(message.id, request).await,
            _ => {
                eprintln!(
                    "adam-wrapper: the launcher asked for something this wrapper does not know"
                );
                self.connection = None;
            }
        }
    }

    async fn answer_start(&mut self, id: u64, request: &wire::StartPlugin, sockets: Vec<OwnedFd>) {
        use wire::wrapper_to_launcher::Message;
        let (plugin, instance) = (request.plugin.clone(), request.instance.clone());
        let message = match self.start(request, &sockets) {
            Ok(()) => Message::PluginStarted(wire::PluginStarted { plugin, instance }),
            Err(reason) => Message::PluginNotStarted(wire::PluginNotStarted {
                plugin,
                instance,
                reason,
            }),
        };
        self.send(id, message).await;
    }

    fn start(&mut self, request: &wire::StartPlugin, sockets: &[OwnedFd]) -> Result<(), String> {
        let own = &self.config.plugin;
        if request.plugin != *own {
            return Err(format!(
                "this container is for {own}, and not for {:?}",
                request.plugin
            ));
        }
        if request.instance.is_empty() {
            return Err("the start has no name".to_owned());
        }
        if sockets.len() != 2 {
            return Err(format!(
                "a plugin gets two sockets, and {} came",
                sockets.len()
            ));
        }
        if self.stopping.is_some() {
            return Err("the container is to stop".to_owned());
        }
        if self.running.is_some() {
            return Err(format!("{own} still runs"));
        }
        let process = start(&self.config, request, sockets, self.open_files)?;
        self.running = Some(Run {
            instance: request.instance.clone(),
            process,
            request: 0,
            kill_at: None,
        });
        Ok(())
    }

    async fn answer_end(&mut self, id: u64, request: wire::EndPlugin) {
        match self.running.as_mut() {
            Some(run) if run.instance == request.instance => {
                // Its end is the answer.
                run.request = id;
                self.signal(std::time::Duration::from_millis(request.grace_ms.into()));
            }
            _ => {
                let last = self.last.clone().filter(|l| l.instance == request.instance);
                let ended = last.unwrap_or_else(|| wire::PluginEnded {
                    plugin: request.plugin,
                    instance: request.instance,
                    end: Some(lost()),
                });
                self.send(id, wire::wrapper_to_launcher::Message::PluginEnded(ended))
                    .await;
            }
        }
    }

    /// Ends the plugin with all its processes: SIGTERM, and SIGKILL after `grace`.
    fn signal(&mut self, grace: std::time::Duration) {
        let Some(run) = self.running.as_mut() else {
            return;
        };
        let signal = if grace.is_zero() {
            run.kill_at = None;
            Signal::SIGKILL
        } else {
            let at = Instant::now() + grace;
            run.kill_at = Some(run.kill_at.map_or(at, |before| before.min(at)));
            Signal::SIGTERM
        };
        // To every process of the container but this one. None is left when all have just ended.
        let _ = kill(Pid::from_raw(-1), signal);
    }

    /// Reaps all that has ended. With the plugin goes all that it left, and its end is told.
    async fn reap(&mut self) -> Result<(), WrapperError> {
        loop {
            let (process, end) = match waitpid(None, Some(WaitPidFlag::WNOHANG)) {
                Ok(WaitStatus::Exited(process, code)) => {
                    (process, core::process_end::How::ExitStatus(code))
                }
                Ok(WaitStatus::Signaled(process, signal, _)) => {
                    (process, core::process_end::How::Signal(signal as i32))
                }
                Ok(WaitStatus::StillAlive) | Err(nix::errno::Errno::ECHILD) => return Ok(()),
                Ok(_) | Err(nix::errno::Errno::EINTR) => continue,
                Err(error) => return Err(system("wait for the plugin")(error.into())),
            };
            if self
                .running
                .as_ref()
                .is_none_or(|run| run.process != process)
            {
                continue;
            }
            let Some(run) = self.running.take() else {
                return Ok(());
            };
            end_all().map_err(system("end what the plugin left"))?;
            self.last = Some(wire::PluginEnded {
                plugin: self.config.plugin.clone(),
                instance: run.instance,
                end: Some(core::ProcessEnd { how: Some(end) }),
            });
            self.untold = true;
            self.tell_end(run.request).await;
        }
    }

    async fn tell_end(&mut self, request: u64) {
        let Some(last) = self.last.clone() else {
            return;
        };
        let message = wire::wrapper_to_launcher::Message::PluginEnded(last);
        self.untold = !self.send(request, message).await;
    }

    /// Writes to the launcher, if one is there, and reports whether that went well.
    async fn send(&mut self, id: u64, message: wire::wrapper_to_launcher::Message) -> bool {
        let Some(connection) = &self.connection else {
            return false;
        };
        let frame = framed(&wire::WrapperToLauncher {
            id,
            message: Some(message),
        });
        let sent = timeout(
            waits::WRITE_WITHIN,
            frames::write(&connection.stream, &frame, &[]),
        )
        .await;
        match sent.map_err(io::Error::from).and_then(|sent| sent) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("adam-wrapper: a message did not reach the launcher: {error}");
                self.connection = None;
                false
            }
        }
    }
}

async fn at(time: Option<Instant>) {
    match time {
        Some(time) => sleep_until(time).await,
        None => std::future::pending().await,
    }
}

fn lost() -> core::ProcessEnd {
    core::ProcessEnd {
        how: Some(core::process_end::How::Lost(core::Lost {})),
    }
}

fn framed(message: &wire::WrapperToLauncher) -> Vec<u8> {
    // A message of the wrapper is far below the limit of the length's four bytes.
    let length = u32::try_from(message.encoded_len()).unwrap_or(u32::MAX);
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend(message.encode_to_vec());
    frame
}

/// One try to reach the launcher: says who this is and returns when the launcher answered.
async fn meet(config: Arc<Config>, mut hello: wire::WrapperHello) -> Met {
    let tried = async {
        let folder = config.socket.parent().unwrap_or(&config.socket);
        hello.token = std::fs::read_to_string(folder.join(TOKEN_NAME))?;
        let path = config.socket.clone();
        let stream = tokio::task::spawn_blocking(move || dial(&path))
            .await
            .map_err(io::Error::other)??;
        let stream = UnixStream::from_std(stream)?;
        timeout(waits::WELCOME_WITHIN, greet(&stream, hello))
            .await
            .map_err(io::Error::from)??;
        Ok(stream)
    };
    match tried.await {
        Ok(stream) => Met::Answered(stream),
        Err(error) => {
            let error: io::Error = error;
            match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => Met::Nobody,
                _ => Met::Failed(error),
            }
        }
    }
}

/// Connects, and waits in line where others connect faster than the launcher takes them: a socket
/// that does not block fails at once there.
fn dial(path: &Path) -> io::Result<Blocking> {
    let socket = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC,
        None,
    )?;
    sockopt::set_socket_timeout(&socket, sockopt::Timeout::Send, Some(waits::WELCOME_WITHIN))?;
    let address = SocketAddrUnix::new(path.as_os_str().as_bytes())?;
    rustix::io::retry_on_intr(|| rustix::net::connect(&socket, &address))?;
    let stream = Blocking::from(socket);
    stream.set_nonblocking(true)?;
    Ok(stream)
}

async fn greet(stream: &UnixStream, hello: wire::WrapperHello) -> io::Result<()> {
    let hello = framed(&wire::WrapperToLauncher {
        id: 0,
        message: Some(wire::wrapper_to_launcher::Message::Hello(hello)),
    });
    frames::write(stream, &hello, &[]).await?;
    let (answer, _) = frames::read(stream)
        .await?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    match wire::LauncherToWrapper::decode(answer.as_slice()) {
        Ok(wire::LauncherToWrapper {
            request: Some(wire::launcher_to_wrapper::Request::Welcome(_)),
            ..
        }) => Ok(()),
        _ => Err(io::Error::other(
            "the launcher did not begin with an answer",
        )),
    }
}
