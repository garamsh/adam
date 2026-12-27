//! The calls of the contract. What can be judged without the core is judged here, so that only a
//! call that holds by itself waits for the core.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use adam_contract::body::v1alpha1::body_service_server::BodyService;
use adam_contract::body::v1alpha1::{
    CancelRequest, CancelResponse, ConfigureRequest, ConfigureResponse, GetInfoRequest,
    GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest, HaltResponse,
    ReadEventsRequest, ReadEventsResponse, ResumeRequest, ResumeResponse, SayRequest, SayResponse,
};
use adam_contract::kind::Package;
use adam_sdk::session::CONTRACT;
use tokio::sync::{Semaphore, mpsc};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};

use super::events::{self, WAITING_EVENTS};
use super::spec;
use crate::host::{Answer, Call, Failed, Host};

/// Most streams of events at once. Each holds events in memory.
const READERS: usize = 64;
/// Most calls that wait for the core at once. Each holds its request in memory. A halt is none of
/// them.
const CALLS: usize = 64;
const MAX_SPEC: usize = 8 << 20;
const MAX_KEY: usize = 128;
const MAX_TEXT: usize = 1 << 20;
const MAX_ATTACHMENTS: usize = 64;
const MAX_ATTACHED: usize = 8 << 20;
const MAX_LABEL: usize = 256;

pub(super) struct Service {
    dir: PathBuf,
    host: Host,
    readers: Arc<Semaphore>,
    calls: Semaphore,
}

impl Service {
    pub(super) fn new(dir: PathBuf, host: Host) -> Self {
        Self {
            dir,
            host,
            readers: Arc::new(Semaphore::new(READERS)),
            calls: Semaphore::new(CALLS),
        }
    }

    /// Has the core do a call, unless too many wait for it already.
    async fn ask<T>(&self, call: impl FnOnce(Answer<T>) -> Call + Send) -> Result<T, Status>
    where
        T: Send,
    {
        let _place = self
            .calls
            .try_acquire()
            .map_err(|_| Status::unavailable("too many calls wait for the core"))?;
        self.host.call(call).await.map_err(status_of)
    }
}

/// The status code of the contract for what the core says.
pub(super) fn status_of(failed: Failed) -> Status {
    let message = failed.to_string();
    match failed {
        Failed::Invalid(_) => Status::invalid_argument(message),
        Failed::Precondition(_) => Status::failed_precondition(message),
        Failed::DiskFull => Status::resource_exhausted(message),
        Failed::Unavailable(_) => Status::unavailable(message),
    }
}

fn check_key(key: &str) -> Result<(), Status> {
    if key.is_empty() || key.len() > MAX_KEY {
        return Err(Status::invalid_argument("the key has 1 to 128 bytes"));
    }
    Ok(())
}

fn check_said(request: &SayRequest) -> Result<(), Status> {
    check_key(&request.key)?;
    let Some(heard) = &request.heard else {
        return Ok(());
    };
    let attached: usize = heard.attachments.iter().map(|one| one.data.len()).sum();
    let long = heard
        .attachments
        .iter()
        .any(|one| one.media_type.len() > MAX_LABEL || one.name.len() > MAX_LABEL);
    let wrong = if heard.text.len() > MAX_TEXT {
        "the text has more than 1 MiB"
    } else if heard.attachments.len() > MAX_ATTACHMENTS {
        "there are more than 64 attachments"
    } else if attached > MAX_ATTACHED {
        "the attachments have more than 8 MiB together"
    } else if long {
        "a media type or a name has more than 256 bytes"
    } else {
        return Ok(());
    };
    Err(Status::invalid_argument(wrong))
}

#[tonic::async_trait]
impl BodyService for Service {
    async fn get_info(
        &self,
        _: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        let mut kinds: Vec<_> = Package::common()
            .map_err(|error| Status::internal(error.to_string()))?
            .into_iter()
            .map(|package| package.version)
            .collect();
        kinds.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Response::new(GetInfoResponse {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            contracts: vec!["adam.body.v1alpha1".to_owned(), CONTRACT.to_owned()],
            features: Vec::new(),
            kinds,
        }))
    }

    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        let ConfigureRequest { spec, replaces } = request.into_inner();
        if spec.len() > MAX_SPEC {
            return Err(Status::invalid_argument("the spec has more than 8 MiB"));
        }
        spec::check(&spec, &self.dir).map_err(Status::invalid_argument)?;
        let revision = self
            .ask(|answer| Call::Configure {
                spec,
                replaces,
                answer,
            })
            .await?;
        Ok(Response::new(ConfigureResponse { revision }))
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        let request = request.into_inner();
        check_said(&request)?;
        let input = self.ask(|answer| Call::Say { request, answer }).await?;
        Ok(Response::new(SayResponse { input }))
    }

    async fn cancel(
        &self,
        request: Request<CancelRequest>,
    ) -> Result<Response<CancelResponse>, Status> {
        let request = request.into_inner();
        check_key(&request.key)?;
        let input = self.ask(|answer| Call::Cancel { request, answer }).await?;
        Ok(Response::new(CancelResponse { input }))
    }

    async fn halt(&self, request: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        let reason = request.into_inner().reason;
        let number = self.host.halt(reason).await.map_err(status_of)?;
        Ok(Response::new(HaltResponse { number }))
    }

    async fn resume(
        &self,
        request: Request<ResumeRequest>,
    ) -> Result<Response<ResumeResponse>, Status> {
        let number = request.into_inner().number;
        let halt = self.ask(|answer| Call::Resume { number, answer }).await?;
        Ok(Response::new(ResumeResponse { halt: Some(halt) }))
    }

    type ReadEventsStream =
        Pin<Box<dyn Stream<Item = Result<ReadEventsResponse, Status>> + Send + 'static>>;

    async fn read_events(
        &self,
        request: Request<ReadEventsRequest>,
    ) -> Result<Response<Self::ReadEventsStream>, Status> {
        let ReadEventsRequest { after, types } = request.into_inner();
        let place = Arc::clone(&self.readers)
            .try_acquire_owned()
            .map_err(|_| Status::unavailable("too many read the events"))?;
        let (stream, messages) = mpsc::channel(WAITING_EVENTS);
        tokio::spawn(events::follow(
            self.host.clone(),
            after,
            types,
            stream,
            place,
        ));
        Ok(Response::new(Box::pin(ReceiverStream::new(messages))))
    }

    async fn get_status(
        &self,
        _: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let status = self.ask(|answer| Call::Status { answer }).await?;
        Ok(Response::new(GetStatusResponse {
            status: Some(status),
        }))
    }
}
