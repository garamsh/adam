//! Devices that a host holds. A host attaches them over the Body contract, whose two calls carry what
//! the two sockets of a plugin carry. [`attach`] gives the host those sockets, so that a
//! [`Session`](crate::session::Session) works on them as in a plugin, the receiver's check with it.

use std::io;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::pin::pin;
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, Attachment,
    attach_halts_request, attach_request,
};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Channel;
use tonic::{Status, Streaming};

use crate::carry::{Over, carry};

/// Most bytes of a message of the Body contract.
const MAX_MESSAGE: usize = 16 << 20;
/// How long a host that closed its sockets waits until the core has read what it said.
const LAST_WORDS: Duration = Duration::from_secs(10);

/// The host's ends of an attachment.
#[derive(Debug)]
pub struct Attached {
    /// The main socket, for a session.
    pub main: StdUnixStream,
    /// The halt socket.
    pub halt: StdUnixStream,
    /// Why it is over. Both sockets are closed then.
    pub over: Ending,
}

/// Tells why an attachment is over.
#[derive(Debug)]
pub struct Ending(oneshot::Receiver<Status>);

impl Ending {
    /// Waits for the end. The status is that of the contract, and `CANCELLED` when the host closed
    /// its sockets. A host that exits before this returns can lose what it said last.
    pub async fn reason(self) -> Status {
        let closed = || Status::cancelled("the host closed its sockets");
        self.0.await.unwrap_or_else(|_| closed())
    }
}

/// Attaches the devices of `connection`, a connection that the spec gives to the host. The two clients
/// have a gRPC connection each, so that a halt does not wait behind the sound. A refusal is told like
/// every other end, by [`Attached::over`].
///
/// # Errors
///
/// When there are no sockets or no random bytes.
pub fn attach(
    main: BodyServiceClient<Channel>,
    halts: BodyServiceClient<Channel>,
    connection: &str,
) -> io::Result<Attached> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    let open = Attachment {
        connection: connection.to_owned(),
        attachment: format!("{:032x}", u128::from_be_bytes(bytes)),
    };
    let (main_here, main_there) = StdUnixStream::pair()?;
    let (halt_here, halt_there) = StdUnixStream::pair()?;
    let (tell, over) = oneshot::channel();
    tokio::spawn(async move {
        let mut main = pin!(carry_main(main, open.clone(), main_there));
        // One that is over takes the other with it.
        let ended = tokio::select! {
            ended = &mut main => ended,
            ended = carry_halts(halts, open, halt_there) => match ended {
                // A host closes both sockets, and this call must not end before what it said on the
                // other has arrived.
                Ok((Over::Socket, _still_open)) => {
                    let _ = tokio::time::timeout(LAST_WORDS, main).await;
                    Ok(Over::Socket)
                }
                ended => ended.map(|(over, _)| over),
            },
        };
        let status = match ended {
            Ok(Over::Call(Some(status))) | Err(status) => Some(status),
            Ok(Over::Call(None)) => Some(Status::unavailable("the core ended the call")),
            Ok(Over::Wrong) => Some(Status::internal("the core sent an empty message")),
            Ok(Over::Socket) => None,
        };
        if let Some(status) = status {
            // Nobody may ask why.
            let _ = tell.send(status);
        }
    });
    Ok(Attached {
        main: main_here,
        halt: halt_here,
        over: Ending(over),
    })
}

/// What keeps the host's side of a call open.
type Open<I, O> = (mpsc::Sender<O>, Streaming<I>);

async fn carry_main(
    client: BodyServiceClient<Channel>,
    open: Attachment,
    socket: StdUnixStream,
) -> Result<Over, Status> {
    let request = |message| AttachRequest {
        message: Some(message),
    };
    let (sent, sending) = mpsc::channel(1);
    let _ = sent.try_send(request(attach_request::Message::Open(open)));
    let mut client = client
        .max_decoding_message_size(MAX_MESSAGE)
        .max_encoding_message_size(MAX_MESSAGE);
    let mut brought = client
        .attach(ReceiverStream::new(sending))
        .await?
        .into_inner();
    let take = |answer: AttachResponse| answer.to_connection;
    let wrap = |message| request(attach_request::Message::FromConnection(message));
    let over = carry(&mut brought, take, &sent, wrap, socket).await?;
    if matches!(over, Over::Socket) {
        // The core has read all of it when it ends its side too.
        drop(sent);
        let ends = async { while let Ok(Some(_)) = brought.message().await {} };
        let _ = tokio::time::timeout(LAST_WORDS, ends).await;
    }
    Ok(over)
}

async fn carry_halts(
    mut client: BodyServiceClient<Channel>,
    open: Attachment,
    socket: StdUnixStream,
) -> Result<(Over, Open<AttachHaltsResponse, AttachHaltsRequest>), Status> {
    let request = |message| AttachHaltsRequest {
        message: Some(message),
    };
    let (sent, sending) = mpsc::channel(1);
    let _ = sent.try_send(request(attach_halts_request::Message::Open(open)));
    let mut brought = client
        .attach_halts(ReceiverStream::new(sending))
        .await?
        .into_inner();
    let take = |answer: AttachHaltsResponse| answer.to_connection;
    let wrap = |message| request(attach_halts_request::Message::FromConnection(message));
    let over = carry(&mut brought, take, &sent, wrap, socket).await?;
    Ok((over, (sent, brought)))
}
