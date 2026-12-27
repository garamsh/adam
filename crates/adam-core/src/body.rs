//! The server of the Body contract on `<body folder>/body.sock`. It runs beside the core's task and
//! reaches it only by channels, so no caller of the contract holds the core up.

mod events;
mod listen;
mod service;
mod spec;

use std::io;
use std::path::Path;
use std::sync::Arc;

use adam_contract::body::v1alpha1::body_service_server::BodyServiceServer;
use adam_contract::body::v1alpha1::{CancelRequest, HaltState, SayRequest, Status as BodyStatus};
use bytes::Bytes;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tonic::Status;
use tonic::transport::Server;

pub use events::{EventLog, Read};

/// Most calls that wait for the core. A caller beyond that waits in its own handler.
pub const WAITING_CALLS: usize = 64;

/// Most bytes of a message of the contract.
const MAX_MESSAGE: usize = 16 << 20;

/// Where the core answers a call. It says in the status why it did not.
pub type Reply<T> = oneshot::Sender<Result<T, Status>>;

/// A call that only the core can answer.
pub enum Call {
    /// What the body is doing now.
    Status(Reply<BodyStatus>),
    /// A spec that holds by itself. The core answers its revision once it is on the disk.
    Configure {
        /// The spec as it came.
        spec: Bytes,
        /// The revision it is to replace, 0 for whatever is there.
        replaces: u64,
        /// The revision in force.
        reply: Reply<u64>,
    },
    /// Says something within the contract's limits. The core finds the brain and answers the
    /// input's number.
    Say(SayRequest, Reply<u64>),
    /// Stops a brain's task. The answer is as for `Say`.
    Cancel(CancelRequest, Reply<u64>),
    /// Ends the halt with this number and those before it.
    Resume(u64, Reply<HaltState>),
}

/// A halt. It has a channel of its own, so no other call is in front of it.
pub struct HaltCall {
    /// One plain sentence, maybe empty.
    pub reason: String,
    /// The number of the halt, once it is on the disk.
    pub reply: Reply<u64>,
}

/// The server, and what it asks of the core. The core takes `halts` before anything else.
pub struct Serving {
    /// The halts.
    pub halts: mpsc::Receiver<HaltCall>,
    /// All other calls.
    pub calls: mpsc::Receiver<Call>,
    server: JoinHandle<()>,
}

impl Drop for Serving {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// Serves the contract for the body in `dir` until the answer is dropped.
///
/// # Errors
///
/// When the socket cannot be made.
pub fn serve(dir: &Path, events: Arc<dyn EventLog>) -> io::Result<Serving> {
    let dir = dir.canonicalize()?;
    let incoming = listen::own_user_only(&dir.join("body.sock"))?;
    let (halt_sender, halts) = mpsc::channel(WAITING_CALLS);
    let (call_sender, calls) = mpsc::channel(WAITING_CALLS);
    let service =
        BodyServiceServer::new(service::Service::new(dir, halt_sender, call_sender, events))
            .max_decoding_message_size(MAX_MESSAGE)
            .max_encoding_message_size(MAX_MESSAGE);
    let server = tokio::spawn(async move {
        let served = Server::builder()
            .add_service(service)
            .serve_with_incoming(incoming)
            .await;
        if let Err(error) = served {
            eprintln!("body.sock is not served: {error}");
        }
    });
    Ok(Serving {
        halts,
        calls,
        server,
    })
}
