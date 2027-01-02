//! The calls of the contract. A call that changes something is answered when the change is on the disk.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, CancelRequest,
    CancelResponse, ConfigureRequest, ConfigureResponse, ForgetRequest, ForgetResponse,
    GetInfoRequest, GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest,
    HaltResponse, HaltState, ReadEventsRequest, ReadEventsResponse, ResumeRequest, ResumeResponse,
    SayRequest, SayResponse, Status as BodyStatus,
};
use tokio::sync::{Semaphore, SemaphorePermit, oneshot};
use tokio_stream::Stream;
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming};

use super::listen::{self, Busy};
use crate::way::Remote;

/// Most calls that wait for the core at once. A halt is none of them.
const CALLS: usize = 64;

/// Serves the contract on `socket` to the core's own user, until the server fails. `run` is [`crate::way::Run::id`].
///
/// # Errors
///
/// When the socket cannot be made, or the server fails.
pub async fn serve(socket: &Path, remote: Remote, run: u64) -> io::Result<()> {
    let incoming = listen::own_user_only(socket)?;
    let service = Service {
        remote,
        run_id: format!("{run:016x}"),
        calls: Arc::new(Semaphore::new(CALLS)),
    };
    Server::builder()
        .add_service(BodyServiceServer::new(service))
        .serve_with_incoming(incoming)
        .await
        .map_err(io::Error::other)
}

struct Service {
    remote: Remote,
    run_id: String,
    calls: Arc<Semaphore>,
}

impl Service {
    fn place(&self) -> Result<SemaphorePermit<'_>, Status> {
        self.calls
            .try_acquire()
            .map_err(|_| Status::unavailable("too many calls wait for the core"))
    }

    /// Whether the body is halted, and what of it may still do something.
    async fn state(&self) -> Result<(HaltState, bool), Status> {
        let (answer, is_answered) = oneshot::channel();
        self.remote.call(false, move |core| {
            let halted = core.halted();
            let state = HaltState {
                halted: halted.is_some(),
                number: halted.unwrap_or(0),
                ..HaltState::default()
            };
            // Who asked may have gone.
            let _ = answer.send((state, core.open().next().is_none()));
        });
        is_answered.await.map_err(|_| ended())
    }
}

fn ended() -> Status {
    Status::unavailable("the core ends")
}

fn not_yet() -> Status {
    Status::unimplemented("this core does not do this yet")
}

#[tonic::async_trait]
impl BodyService for Service {
    async fn get_info(
        &self,
        request: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        let _busy = Busy::of(&request);
        Ok(Response::new(GetInfoResponse {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            contracts: vec!["adam.body.v1beta1".to_owned()],
            features: Vec::new(),
            kinds: Vec::new(),
        }))
    }

    async fn halt(&self, request: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        let _busy = Busy::of(&request);
        // No limit of calls: a halt gets in.
        let (number, said) = oneshot::channel();
        let written = self.remote.write(true, move |core| {
            let ticket = core.halt();
            let _ = number.send(core.halted().unwrap_or(0));
            Some(ticket)
        });
        let number = said.await.map_err(|_| ended())?;
        written.await.map_err(|_| ended())?;
        Ok(Response::new(HaltResponse { number }))
    }

    async fn resume(
        &self,
        request: Request<ResumeRequest>,
    ) -> Result<Response<ResumeResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let number = request.into_inner().number;
        // A number that is not the last halt changes nothing, and the answer says how it is.
        let written = self.remote.write(false, move |core| core.resume(number));
        written.await.map_err(|_| ended())?;
        let (halt, _) = self.state().await?;
        Ok(Response::new(ResumeResponse { halt: Some(halt) }))
    }

    async fn get_status(
        &self,
        request: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let (halt, idle) = self.state().await?;
        let status = BodyStatus {
            run_id: self.run_id.clone(),
            halt: Some(halt),
            idle,
            ..BodyStatus::default()
        };
        Ok(Response::new(GetStatusResponse {
            status: Some(status),
        }))
    }

    async fn configure(
        &self,
        _: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        Err(not_yet())
    }

    async fn say(&self, _: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        Err(not_yet())
    }

    async fn cancel(&self, _: Request<CancelRequest>) -> Result<Response<CancelResponse>, Status> {
        Err(not_yet())
    }

    async fn forget(&self, _: Request<ForgetRequest>) -> Result<Response<ForgetResponse>, Status> {
        Err(not_yet())
    }

    type ReadEventsStream =
        Pin<Box<dyn Stream<Item = Result<ReadEventsResponse, Status>> + Send + 'static>>;

    async fn read_events(
        &self,
        _: Request<ReadEventsRequest>,
    ) -> Result<Response<Self::ReadEventsStream>, Status> {
        Err(not_yet())
    }

    type AttachStream =
        Pin<Box<dyn Stream<Item = Result<AttachResponse, Status>> + Send + 'static>>;

    async fn attach(
        &self,
        _: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        Err(not_yet())
    }

    type AttachHaltsStream =
        Pin<Box<dyn Stream<Item = Result<AttachHaltsResponse, Status>> + Send + 'static>>;

    async fn attach_halts(
        &self,
        _: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        Err(not_yet())
    }
}
