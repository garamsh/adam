//! The calls of the contract. What can be judged without the core is judged here, so that only a
//! call that holds by itself waits for the core.

use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use adam_contract::body::v1alpha1::body_service_server::BodyService;
use adam_contract::body::v1alpha1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, CancelRequest,
    CancelResponse, ConfigureRequest, ConfigureResponse, ForgetRequest, ForgetResponse,
    GetInfoRequest, GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest,
    HaltResponse, ReadEventsRequest, ReadEventsResponse, ResumeRequest, ResumeResponse, SayRequest,
    SayResponse,
};
use adam_contract::kind::Package;
use adam_sdk::session::CONTRACT;
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio_stream::Stream;
use tonic::{Request, Response, Status, Streaming};

use super::attach;
use super::events;
use super::listen::Busy;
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
const MAX_SOURCE: usize = 256;
/// Most bytes of the sentence of a halt or a cancel. A longer one of a halt is cut: no halt is
/// refused for it.
const MAX_REASON: usize = 4 << 10;

pub(super) struct Service {
    dir: PathBuf,
    host: Host,
    readers: Arc<Semaphore>,
    calls: Arc<Semaphore>,
    attachments: Arc<attach::Attachments>,
    events: Arc<events::Shared>,
    /// One spec is checked at a time.
    checks: Semaphore,
}

impl Service {
    pub(super) fn new(dir: PathBuf, host: Host) -> Self {
        Self {
            dir,
            host,
            readers: Arc::new(Semaphore::new(READERS)),
            calls: Arc::new(Semaphore::new(CALLS)),
            attachments: Arc::default(),
            events: Arc::default(),
            checks: Semaphore::new(1),
        }
    }

    /// Has the core do a call, unless too many wait for it already.
    async fn ask<T>(&self, call: impl FnOnce(Answer<T>) -> Call + Send) -> Result<T, Status>
    where
        T: Send,
    {
        let _place = self.place()?;
        self.host.call(call).await.map_err(status_of)
    }

    /// Carries one half of an attachment. It has a place among the calls that wait until it is whole.
    fn carry<H: attach::Half>(
        &self,
        request: Request<Streaming<H>>,
    ) -> Result<attach::Answers<H::Answer>, Status> {
        let busy = Busy::of(&request);
        let place = Arc::clone(&self.calls)
            .try_acquire_owned()
            .map_err(|_| Status::unavailable("too many calls wait for the core"))?;
        let attachments = Arc::clone(&self.attachments);
        let host = self.host.clone();
        Ok(attachments.carry(host, request.into_inner(), place, busy))
    }

    /// A place among the calls that wait.
    fn place(&self) -> Result<SemaphorePermit<'_>, Status> {
        self.calls
            .try_acquire()
            .map_err(|_| Status::unavailable("too many calls wait for the core"))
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
    if request.source.len() > MAX_SOURCE {
        return Err(Status::invalid_argument(
            "the source has more than 256 bytes",
        ));
    }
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
        request: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        let _busy = Busy::of(&request);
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
        let _busy = Busy::of(&request);
        let ConfigureRequest { spec, replaces } = request.into_inner();
        if spec.len() > MAX_SPEC {
            return Err(Status::invalid_argument("the spec has more than 8 MiB"));
        }
        let _place = self.place()?;
        let checked = {
            let _one = self.checks.acquire().await;
            let (bytes, body) = (spec.clone(), self.dir.clone());
            // Off the core's thread: a large spec takes long to read.
            tokio::task::spawn_blocking(move || spec::check(&bytes, &body)).await
        };
        checked
            .map_err(|error| Status::internal(error.to_string()))?
            .map_err(Status::invalid_argument)?;
        let revision = self
            .host
            .call(|answer| Call::Configure {
                spec,
                replaces,
                answer,
            })
            .await
            .map_err(status_of)?;
        Ok(Response::new(ConfigureResponse { revision }))
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        let _busy = Busy::of(&request);
        let request = request.into_inner();
        check_said(&request)?;
        let input = self.ask(|answer| Call::Say { request, answer }).await?;
        Ok(Response::new(SayResponse { input }))
    }

    async fn cancel(
        &self,
        request: Request<CancelRequest>,
    ) -> Result<Response<CancelResponse>, Status> {
        let _busy = Busy::of(&request);
        let request = request.into_inner();
        check_key(&request.key)?;
        if request.reason.len() > MAX_REASON {
            return Err(Status::invalid_argument("the reason has more than 4 KiB"));
        }
        let input = self.ask(|answer| Call::Cancel { request, answer }).await?;
        Ok(Response::new(CancelResponse { input }))
    }

    async fn forget(
        &self,
        request: Request<ForgetRequest>,
    ) -> Result<Response<ForgetResponse>, Status> {
        let _busy = Busy::of(&request);
        let request = request.into_inner();
        check_key(&request.key)?;
        let units_left = self.ask(|answer| Call::Forget { request, answer }).await?;
        Ok(Response::new(ForgetResponse { units_left }))
    }

    async fn halt(&self, request: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        let _busy = Busy::of(&request);
        let mut reason = request.into_inner().reason;
        reason.truncate(reason.floor_char_boundary(MAX_REASON));
        let number = self.host.halt(reason).await.map_err(status_of)?;
        Ok(Response::new(HaltResponse { number }))
    }

    async fn resume(
        &self,
        request: Request<ResumeRequest>,
    ) -> Result<Response<ResumeResponse>, Status> {
        let _busy = Busy::of(&request);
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
        let busy = Busy::of(&request);
        let ReadEventsRequest { after, types } = request.into_inner();
        let place = Arc::clone(&self.readers)
            .try_acquire_owned()
            .map_err(|_| Status::unavailable("too many read the events"))?;
        let messages = events::follow(
            self.host.clone(),
            after,
            types,
            Arc::clone(&self.events),
            (place, busy),
        );
        Ok(Response::new(Box::pin(messages)))
    }

    async fn get_status(
        &self,
        request: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let _busy = Busy::of(&request);
        let status = self.ask(|answer| Call::Status { answer }).await?;
        Ok(Response::new(GetStatusResponse {
            status: Some(status),
        }))
    }

    type AttachStream = attach::Answers<AttachResponse>;

    async fn attach(
        &self,
        request: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        Ok(Response::new(self.carry(request)?))
    }

    type AttachHaltsStream = attach::Answers<AttachHaltsResponse>;

    async fn attach_halts(
        &self,
        request: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        Ok(Response::new(self.carry(request)?))
    }
}
