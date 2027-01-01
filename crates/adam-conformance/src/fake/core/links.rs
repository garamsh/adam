//! The fake core's sockets. Each is read by a task of its own that passes on what comes to the core's
//! one loop.

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_server::BodyService;
use adam_contract::body::v1alpha1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, CancelRequest,
    CancelResponse, ConfigureRequest, ConfigureResponse, Expired, ForgetRequest, ForgetResponse,
    GetInfoRequest, GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest,
    HaltResponse, ReadEventsRequest, ReadEventsResponse, ResumeRequest, ResumeResponse, SayRequest,
    SayResponse, attach_halts_request, attach_request, read_events_response,
};
use adam_contract::launcher::v1alpha1::{CoreToLauncher, LauncherToCore};
use adam_contract::plugin::v1alpha1::{
    CoreToPlugin, HaltToCore, HaltToPlugin, PluginToCore, core_to_plugin, halt_to_plugin,
    plugin_to_core,
};
use adam_sdk::channel;
use adam_sdk::descriptors::{self, Reader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status, Streaming};

use crate::fake::core::attach::{Attached, Form, Halves};
use crate::fake::core::disk::Events;

/// What comes to the core's loop.
#[derive(Debug)]
pub enum Msg {
    /// From a plugin's main socket, with the open file of a message that has one.
    Plugin(String, String, PluginToCore, Option<OwnedFd>),
    /// From its halt socket.
    Halt(String, String, HaltToCore),
    /// Its main socket closed.
    Closed(String, String),
    /// A connection to the launcher is there.
    LauncherUp(mpsc::UnboundedSender<ToLauncher>),
    /// The launcher said something.
    Launcher(LauncherToCore, Vec<OwnedFd>),
    /// The connection to the launcher is gone.
    LauncherDown,
    /// A caller of the Body contract.
    Call(Call),
}

/// A request to the launcher with its open files.
#[derive(Debug)]
pub struct ToLauncher {
    /// The request.
    pub message: CoreToLauncher,
    /// The files.
    pub files: Vec<OwnedFd>,
}

/// Where the answer to a call goes.
pub type Reply<T> = oneshot::Sender<Result<T, Status>>;

/// A call of the Body contract.
#[derive(Debug)]
pub enum Call {
    /// GetInfo.
    Info(Reply<GetInfoResponse>),
    /// Configure.
    Configure(ConfigureRequest, Reply<ConfigureResponse>),
    /// Say.
    Say(SayRequest, Reply<SayResponse>),
    /// Cancel.
    Cancel(CancelRequest, Reply<CancelResponse>),
    /// Forget.
    Forget(ForgetRequest, Reply<ForgetResponse>),
    /// Halt.
    Halt(HaltRequest, Reply<HaltResponse>),
    /// Resume.
    Resume(ResumeRequest, Reply<ResumeResponse>),
    /// GetStatus.
    Status(Reply<GetStatusResponse>),
    /// Both calls of an attachment for this connection are there.
    Attach(String, Reply<Attached>),
}

/// The way to one plugin.
#[derive(Clone, Debug)]
pub struct Link {
    main: mpsc::UnboundedSender<(CoreToPlugin, Option<Arc<OwnedFd>>)>,
    halt: mpsc::UnboundedSender<HaltToPlugin>,
}

impl Link {
    /// Takes the core's ends of the two sockets.
    pub fn new(
        main: StdUnixStream,
        halt: StdUnixStream,
        name: &str,
        instance: &str,
        core: &mpsc::UnboundedSender<Msg>,
    ) -> std::io::Result<Self> {
        main.set_nonblocking(true)?;
        halt.set_nonblocking(true)?;
        let (mut main_out, mut main_in) =
            channel::channel::<CoreToPlugin, PluginToCore>(UnixStream::from_std(main)?);
        let (mut halt_out, mut halt_in) =
            channel::channel::<HaltToPlugin, HaltToCore>(UnixStream::from_std(halt)?);
        let (main, mut main_queue) =
            mpsc::unbounded_channel::<(CoreToPlugin, Option<Arc<OwnedFd>>)>();
        let (halt, mut halt_queue) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some((message, file)) = main_queue.recv().await {
                let sent = match file {
                    Some(file) => main_out.send_with(&message, file.as_fd()).await,
                    None => main_out.send(&message).await,
                };
                if sent.is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            while let Some(message) = halt_queue.recv().await {
                if halt_out.send(&message).await.is_err() {
                    break;
                }
            }
        });
        let (plugin, start, to_core) = (name.to_owned(), instance.to_owned(), core.clone());
        tokio::spawn(async move {
            while let Ok(Some(message)) = main_in.receive().await {
                let has_file =
                    matches!(message.message, Some(plugin_to_core::Message::OpenPool(_)));
                let file = has_file.then(|| main_in.claim()).flatten();
                let _ = to_core.send(Msg::Plugin(plugin.clone(), start.clone(), message, file));
            }
            let _ = to_core.send(Msg::Closed(plugin, start));
        });
        let (plugin, start, to_core) = (name.to_owned(), instance.to_owned(), core.clone());
        tokio::spawn(async move {
            while let Ok(Some(message)) = halt_in.receive().await {
                let _ = to_core.send(Msg::Halt(plugin.clone(), start.clone(), message));
            }
        });
        Ok(Self { main, halt })
    }

    /// Sends on the main socket.
    pub fn send(&self, message: core_to_plugin::Message) {
        self.send_with(message, None);
    }

    /// The same with an open file.
    pub fn send_with(&self, message: core_to_plugin::Message, file: Option<Arc<OwnedFd>>) {
        let message = CoreToPlugin {
            message: Some(message),
        };
        // It fails when the plugin is gone, which the launcher tells.
        let _ = self.main.send((message, file));
    }

    /// Sends on the halt socket.
    pub fn send_halt(&self, message: halt_to_plugin::Message) {
        let _ = self.halt.send(HaltToPlugin {
            message: Some(message),
        });
    }
}

/// Keeps a connection to the launcher for as long as the core lives.
pub async fn reach_launcher(path: PathBuf, core: mpsc::UnboundedSender<Msg>) {
    loop {
        if let Ok(socket) = UnixStream::connect(&path).await {
            let (sender, queue) = mpsc::unbounded_channel();
            if core.send(Msg::LauncherUp(sender)).is_err() {
                return;
            }
            let ended = talk(&socket, queue, &core).await;
            if core.send(Msg::LauncherDown).is_err() {
                return;
            }
            if let Err(error) = ended {
                eprintln!("fake core: the launcher's connection: {error}");
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn talk(
    socket: &UnixStream,
    mut queue: mpsc::UnboundedReceiver<ToLauncher>,
    core: &mpsc::UnboundedSender<Msg>,
) -> Result<(), channel::ChannelError> {
    let mut reader = Reader::default();
    loop {
        tokio::select! {
            next = queue.recv() => {
                let Some(next) = next else { return Ok(()) };
                let files: Vec<_> = next.files.iter().map(AsFd::as_fd).collect();
                descriptors::send(socket, &next.message, &files).await?;
            }
            message = reader.receive(socket) => {
                let Some((message, files)) = message? else { return Ok(()) };
                let _ = core.send(Msg::Launcher(message, files));
            }
        }
    }
}

/// The server of the Body contract.
#[derive(Debug)]
pub struct Server {
    /// The core's loop.
    pub core: mpsc::UnboundedSender<Msg>,
    /// The events.
    pub events: Arc<Events>,
    /// The calls of attachments that wait for their other one.
    pub halves: Halves,
}

impl Server {
    async fn call<T>(&self, call: impl FnOnce(Reply<T>) -> Call) -> Result<Response<T>, Status> {
        let (reply, answer) = oneshot::channel();
        let gone = || Status::unavailable("the core ends");
        self.core.send(Msg::Call(call(reply))).map_err(|_| gone())?;
        Ok(Response::new(answer.await.map_err(|_| gone())??))
    }
}

type EventStream = Pin<Box<dyn Stream<Item = Result<ReadEventsResponse, Status>> + Send>>;

#[tonic::async_trait]
impl BodyService for Server {
    async fn get_info(
        &self,
        _: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        self.call(Call::Info).await
    }

    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        self.call(|reply| Call::Configure(request.into_inner(), reply))
            .await
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        self.call(|reply| Call::Say(request.into_inner(), reply))
            .await
    }

    async fn cancel(
        &self,
        request: Request<CancelRequest>,
    ) -> Result<Response<CancelResponse>, Status> {
        self.call(|reply| Call::Cancel(request.into_inner(), reply))
            .await
    }

    async fn forget(
        &self,
        request: Request<ForgetRequest>,
    ) -> Result<Response<ForgetResponse>, Status> {
        self.call(|reply| Call::Forget(request.into_inner(), reply))
            .await
    }

    async fn halt(&self, request: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        self.call(|reply| Call::Halt(request.into_inner(), reply))
            .await
    }

    async fn resume(
        &self,
        request: Request<ResumeRequest>,
    ) -> Result<Response<ResumeResponse>, Status> {
        self.call(|reply| Call::Resume(request.into_inner(), reply))
            .await
    }

    async fn get_status(
        &self,
        _: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        self.call(Call::Status).await
    }

    type AttachStream = ReceiverStream<Result<AttachResponse, Status>>;

    async fn attach(
        &self,
        request: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        use attach_request::Message;
        let form = Form {
            is_halt: false,
            open: |said: &AttachRequest| match &said.message {
                Some(Message::Open(open)) => Some(open.clone()),
                _ => None,
            },
            take: |said| match said.message {
                Some(Message::FromConnection(message)) => Some(message),
                _ => None,
            },
            wrap: |message| AttachResponse {
                to_connection: Some(message),
            },
        };
        let answers = self
            .halves
            .serve(self.core.clone(), request.into_inner(), form);
        Ok(Response::new(answers))
    }

    type AttachHaltsStream = ReceiverStream<Result<AttachHaltsResponse, Status>>;

    async fn attach_halts(
        &self,
        request: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        use attach_halts_request::Message;
        let form = Form {
            is_halt: true,
            open: |said: &AttachHaltsRequest| match &said.message {
                Some(Message::Open(open)) => Some(open.clone()),
                _ => None,
            },
            take: |said| match said.message {
                Some(Message::FromConnection(message)) => Some(message),
                _ => None,
            },
            wrap: |message| AttachHaltsResponse {
                to_connection: Some(message),
            },
        };
        let answers = self
            .halves
            .serve(self.core.clone(), request.into_inner(), form);
        Ok(Response::new(answers))
    }

    type ReadEventsStream = EventStream;

    async fn read_events(
        &self,
        request: Request<ReadEventsRequest>,
    ) -> Result<Response<EventStream>, Status> {
        let request = request.into_inner();
        let mut cursor = request.after;
        let (sender, receiver) = mpsc::channel(64);
        if cursor > self.events.last() {
            let status = self.call(Call::Status).await?.into_inner().status;
            cursor = self.events.last();
            let expired = Expired {
                status,
                after: cursor,
            };
            let message = read_events_response::Message::Expired(expired);
            let _ = sender.try_send(Ok(ReadEventsResponse {
                message: Some(message),
            }));
        }
        let events = Arc::clone(&self.events);
        let mut news = events.watch();
        tokio::spawn(async move {
            loop {
                news.mark_unchanged();
                for event in events.after(cursor) {
                    cursor = event.id;
                    if !request.types.is_empty() && !request.types.contains(&event.r#type) {
                        continue;
                    }
                    let message = read_events_response::Message::Event(event);
                    let response = ReadEventsResponse {
                        message: Some(message),
                    };
                    if sender.send(Ok(response)).await.is_err() {
                        return;
                    }
                }
                tokio::select! {
                    changed = news.changed() => if changed.is_err() { return },
                    () = sender.closed() => return,
                }
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(receiver))))
    }
}
