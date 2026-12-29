//! The server of the Body contract on `<body folder>/body.sock`. It runs beside the core's task and
//! reaches it only by channels, so no caller of the contract holds the core up.

mod attach;
mod events;
mod listen;
mod service;
mod spec;

use std::io;
use std::path::Path;

use adam_contract::body::v1alpha1::body_service_server::BodyServiceServer;
use tokio::task::JoinHandle;
use tonic::transport::Server;

use crate::host::Host;

/// Most bytes of a message of the contract.
const MAX_MESSAGE: usize = 16 << 20;

/// The contract while it is served. Dropping it ends the serving.
pub struct Serving(JoinHandle<()>);

impl Drop for Serving {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Serves the contract for the body in `dir`, for the core behind `host`.
///
/// # Errors
///
/// When the socket cannot be made.
pub fn serve(dir: &Path, host: Host) -> io::Result<Serving> {
    let dir = dir.canonicalize()?;
    let incoming = listen::own_user_only(&dir.join("body.sock"))?;
    let service = BodyServiceServer::new(service::Service::new(dir, host))
        .max_decoding_message_size(MAX_MESSAGE)
        .max_encoding_message_size(MAX_MESSAGE);
    let server = tokio::spawn(async move {
        let served = Server::builder()
            .add_service(service)
            .serve_with_incoming(incoming)
            .await;
        if let Err(error) = served {
            crate::log::line(format_args!("body.sock is not served: {error}"));
        }
    });
    Ok(Serving(server))
}
