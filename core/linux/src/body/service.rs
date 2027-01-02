//! The calls of the contract. A call that changes something is answered when the change is on the disk.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, CancelRequest,
    CancelResponse, ConfigureRequest, ConfigureResponse, Expired, ForgetRequest, ForgetResponse,
    GetInfoRequest, GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest,
    HaltResponse, HaltState, Plugin, PluginState, ReadEventsRequest, ReadEventsResponse,
    ResumeRequest, ResumeResponse, SayRequest, SayResponse, Spec, Status as BodyStatus, UnitState,
    read_events_response::Message,
};
use adam_contract::core::v1beta1::{Device, DeviceLimits, KindVersion, UnconfirmedStop};
use adam_core_decide::{Core, Kind, NotResumed, NotTaken, Shown};
use prost::Message as _;
use tokio::sync::{Semaphore, SemaphorePermit, mpsc, oneshot};
use tokio_stream::Stream;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status, Streaming};

use super::listen::{self, Busy};
use super::spec;
use super::unknown::Unknown;
use crate::store::{Found, Keep, repeat_key};
use crate::way::{NotForgotten, Refused, Remote};

/// Most calls that wait for the core at once. A halt is none of them.
const CALLS: usize = 64;
/// Most streams of events at once.
const STREAMS: usize = 8;
/// Most events that wait to be sent on one stream.
const WAITING_EVENTS: usize = 16;
/// The largest request: a spec of 8 MiB, and what is around it.
const MOST_REQUEST: usize = (8 << 20) + 64;
/// Longest key of a call that forgets, in bytes.
const MOST_KEY: usize = 128;

/// Most bytes of what is said to be wrong with a spec.
const MOST_WRONG: usize = 4096;

/// The kinds that the spec on the disk brings, which [`crate::way::Run::open`] begins with.
///
/// # Errors
///
/// When the spec does not hold any more.
pub fn kinds(stored: Option<&[u8]>) -> Result<Vec<Kind>, String> {
    stored.map_or_else(|| Ok(Vec::new()), |bytes| Ok(spec::read(bytes)?.kinds))
}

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
        streams: Arc::new(Semaphore::new(STREAMS)),
    };
    Server::builder()
        .layer(Unknown::default())
        .add_service(BodyServiceServer::new(service).max_decoding_message_size(MOST_REQUEST))
        .serve_with_incoming(incoming)
        .await
        .map_err(io::Error::other)
}

struct Service {
    remote: Remote,
    run_id: String,
    calls: Arc<Semaphore>,
    streams: Arc<Semaphore>,
}

impl Service {
    fn place(&self) -> Result<SemaphorePermit<'_>, Status> {
        self.calls
            .try_acquire()
            .map_err(|_| Status::unavailable("too many calls wait for the core"))
    }

    /// The part that is meant by `brain`, which may be empty, and whether what `source` says is trusted.
    fn brain(&self, brain: String, source: &str) -> Result<(String, bool), Status> {
        let in_force = self.remote.configured().borrow().clone();
        let none = || Status::failed_precondition("the body has no brain that is spoken to");
        let in_force = in_force.ok_or_else(none)?;
        let body = spec::read(&in_force.spec).map_err(|wrong| Status::internal(cut(wrong)))?;
        let brain = if brain.is_empty() {
            body.talks.ok_or_else(none)?
        } else if body
            .parts
            .iter()
            .any(|part| part.name == brain && part.remembers)
        {
            brain
        } else {
            return Err(Status::not_found("the body has no such brain"));
        };
        let trusted = body.trusted_sources.iter().any(|one| one == source);
        Ok((brain, trusted))
    }

    async fn status(&self) -> Result<BodyStatus, Status> {
        status(&self.remote, &self.run_id).await
    }
}

/// Whether the body is halted, and whether nothing of it may still do something.
fn halt_of(core: &mut Core) -> (HaltState, bool) {
    let halted = core.halted();
    let (listed, more_unconfirmed) = core.unconfirmed();
    let unconfirmed = listed
        .into_iter()
        .map(|(id, why)| UnconfirmedStop {
            repeat_key: repeat_key(id),
            reason: why.to_owned(),
        })
        .collect();
    let (by, reason) = core.halted_by();
    let state = HaltState {
        halted: halted.is_some(),
        by: by.to_owned(),
        reason: reason.to_owned(),
        number: core.last_halt(),
        unconfirmed,
        more_unconfirmed,
    };
    (state, core.is_idle())
}

/// [`halt_of`], asked of the loop.
async fn state(remote: &Remote) -> Result<(HaltState, bool), Status> {
    let (answer, is_answered) = oneshot::channel();
    remote.call(false, move |core| {
        // Who asked may have gone.
        let _ = answer.send(halt_of(core));
    });
    is_answered.await.map_err(|_| ended())
}

/// The units: those that are registered, as the deciding part has them, and those that are not, with why.
fn units(core: &Core, remote: &Remote, plugins: &[Plugin]) -> Vec<UnitState> {
    let registered = core.units().map(|(unit, devices)| {
        let devices = devices.into_iter().map(|shown| shown_device(unit, shown));
        let reason = if core.is_away(unit) {
            "its connection is away"
        } else {
            ""
        };
        UnitState {
            unit: unit.to_owned(),
            registered: true,
            devices: devices.collect(),
            reason: reason.to_owned(),
        }
    });
    let mut units: Vec<UnitState> = registered.collect();
    let not = |unit: &str, reason: &str| UnitState {
        unit: unit.to_owned(),
        registered: false,
        devices: Vec::new(),
        reason: reason.to_owned(),
    };
    for (unit, why) in core.refused() {
        if !units.iter().any(|one| one.unit == unit) {
            units.push(not(unit, why));
        }
    }
    // A part that is to give devices and of which there is no unit. One that remembers is a brain.
    for plugin in plugins.iter().filter(|plugin| !plugin.remembers) {
        let name = &plugin.name;
        let of_it = |unit: &str| {
            let rest = unit.strip_prefix(name.as_str());
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if units.iter().any(|one| of_it(&one.unit)) {
            continue;
        }
        let ran = remote.ran(name);
        let reason = match ran.reason.as_str() {
            "" if ran.is_running => "it is attached and has registered nothing",
            "" => "it is not attached yet",
            reason => reason,
        };
        units.push(not(name, reason));
    }
    units
}

fn shown_device(unit: &str, shown: Shown<'_>) -> Device {
    let limits = DeviceLimits {
        watchdog_ms: shown.limits.watchdog_ms.into(),
        must_rearm: shown.limits.must_rearm,
        max_open_actions: shown.limits.max_open,
        max_ahead: shown.limits.max_ahead.into(),
        ..DeviceLimits::default()
    };
    Device {
        number: shown.number.into(),
        name: format!("{unit}.{}", shown.name),
        unit: unit.to_owned(),
        kind: Some(KindVersion {
            name: shown.kind.name.clone(),
            minor: shown.kind.minor,
            digest: shown
                .digest
                .map(|it| it.to_vec().into())
                .unwrap_or_default(),
        }),
        values: shown.values.to_vec().into(),
        limits: Some(limits),
        more_lasting: shown
            .more_lasting
            .iter()
            .map(|&one| one.to_owned())
            .collect(),
        epoch: shown.epoch.into(),
        reachable: shown.reachable,
        ..Device::default()
    }
}

/// The plugins of the spec in force.
fn named(remote: &Remote) -> Vec<Plugin> {
    let configured = remote.configured();
    let in_force = configured.borrow();
    let spec = in_force
        .as_ref()
        .and_then(|it| Spec::decode(&*it.spec).ok());
    spec.map(|spec| spec.plugins).unwrap_or_default()
}

/// Each of them, and how it has run.
fn plugins(remote: &Remote, named: &[Plugin]) -> Vec<PluginState> {
    let states = named.iter().map(|plugin| {
        let ran = remote.ran(&plugin.name);
        PluginState {
            plugin: plugin.name.clone(),
            running: ran.is_running,
            end: ran.end,
            starts: ran.starts,
            reason: ran.reason,
        }
    });
    states.collect()
}

async fn status(remote: &Remote, run_id: &str) -> Result<BodyStatus, Status> {
    let (answer, is_answered) = oneshot::channel();
    let (of_parts, run_id) = (remote.clone(), run_id.to_owned());
    // All of it is read in one turn of the loop, so that no part is said to be gone while its unit is still said to
    // be reachable.
    remote.call(false, move |core| {
        let (halt, idle) = halt_of(core);
        let named = named(&of_parts);
        let status = BodyStatus {
            run_id,
            revision: of_parts
                .configured()
                .borrow()
                .as_ref()
                .map_or(0, |in_force| in_force.revision),
            halt: Some(halt),
            idle,
            last_event: *of_parts.last_event().borrow(),
            plugins: plugins(&of_parts, &named),
            units: units(core, &of_parts, &named),
            disk_full: of_parts.disk_full(),
            open_actions: core.unended().map(repeat_key).collect(),
            launcher_answers: of_parts.launcher_answers(),
            ..BodyStatus::default()
        };
        // Who asked may have gone.
        let _ = answer.send(status);
    });
    is_answered.await.map_err(|_| ended())
}

/// Sends the events after `after` to `stream` until the host is gone or the core is.
async fn follow(
    remote: Remote,
    run_id: String,
    mut after: u64,
    types: Vec<String>,
    stream: mpsc::Sender<Result<ReadEventsResponse, Status>>,
) {
    let mut last = remote.last_event();
    loop {
        last.borrow_and_update();
        let Ok(found) = remote.events(after).await else {
            return;
        };
        let messages = match found {
            Found::Kept(events) if events.is_empty() => {
                tokio::select! {
                    changed = last.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                    () = stream.closed() => return,
                }
                continue;
            }
            Found::Kept(events) => {
                after = events.last().map_or(after, |event| event.id);
                events
                    .into_iter()
                    .filter(|event| types.is_empty() || types.contains(&event.r#type))
                    .map(Message::Event)
                    .collect()
            }
            Found::Expired { after: next } => {
                after = next;
                let Ok(status) = status(&remote, &run_id).await else {
                    return;
                };
                vec![Message::Expired(Expired {
                    status: Some(status),
                    after,
                })]
            }
        };
        for message in messages {
            let response = ReadEventsResponse {
                message: Some(message),
            };
            if stream.send(Ok(response)).await.is_err() {
                return;
            }
        }
    }
}

fn cut(mut wrong: String) -> String {
    wrong.truncate(wrong.floor_char_boundary(MOST_WRONG));
    wrong
}

fn refused(why: Refused) -> Status {
    match why {
        Refused::Stale(revision) => {
            Status::failed_precondition(format!("revision {revision} is in force"))
        }
        Refused::Full => Status::resource_exhausted("the disk is full"),
    }
}

fn not_taken(why: NotTaken) -> Status {
    match why {
        NotTaken::TooLarge => {
            Status::invalid_argument("what is said, its key or its source is too long")
        }
        NotTaken::OtherUnderKey => Status::invalid_argument("its key was used for something else"),
        NotTaken::Full => Status::resource_exhausted("there is no room for it now"),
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
        let reason = request.into_inner().reason;
        let written = self.remote.write(true, move |core| {
            let ticket = core.halt("host", &reason);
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
        let (holds, said) = oneshot::channel();
        let written = self.remote.write(false, move |core| {
            // Who asked may have gone.
            let _ = holds.send(core.may_resume(number));
            // A number that is not the last halt changes nothing, and the answer says how it is.
            core.resume(number)
        });
        match said.await.map_err(|_| ended())? {
            Ok(()) => {}
            Err(NotResumed::NoSuchHalt) => {
                return Err(Status::invalid_argument("no halt has had this number"));
            }
            Err(NotResumed::NewerHalt) => {
                return Err(Status::failed_precondition("a newer halt is in force"));
            }
        }
        written.await.map_err(|_| ended())?;
        let (halt, _) = state(&self.remote).await?;
        Ok(Response::new(ResumeResponse { halt: Some(halt) }))
    }

    async fn get_status(
        &self,
        request: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let status = self.status().await?;
        Ok(Response::new(GetStatusResponse {
            status: Some(status),
        }))
    }

    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let ConfigureRequest { spec, replaces } = request.into_inner();
        let body = spec::read(&spec).map_err(|wrong| Status::invalid_argument(cut(wrong)))?;
        let kinds = body.kinds;
        let keep = Keep {
            max_bytes: body.events.max_bytes,
            max_age_ms: body.events.max_age_ms,
        };
        let done = self.remote.configure(spec.into(), replaces, kinds, keep);
        let revision = done.await.map_err(|_| ended())?.map_err(refused)?;
        Ok(Response::new(ConfigureResponse { revision }))
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let SayRequest {
            key,
            brain,
            source,
            heard,
        } = request.into_inner();
        if key.is_empty() {
            return Err(Status::invalid_argument("its key is empty"));
        }
        let heard = heard.ok_or_else(|| Status::invalid_argument("nothing is said"))?;
        let (brain, trusted) = self.brain(brain, &source)?;
        let said = heard.encode_to_vec();
        let taken = self.remote.take(false, move |core| {
            core.said(&brain, &key, &source, trusted, said)
        });
        let input = taken.await.map_err(|_| ended())?.map_err(not_taken)?;
        Ok(Response::new(SayResponse { input }))
    }

    async fn cancel(
        &self,
        request: Request<CancelRequest>,
    ) -> Result<Response<CancelResponse>, Status> {
        let _busy = Busy::of(&request);
        // No limit of calls: it stops a task, and so it gets in.
        let CancelRequest { brain, key, .. } = request.into_inner();
        let (brain, _) = self.brain(brain, "")?;
        let taken = self
            .remote
            .take(true, move |core| core.cancel(&brain, &key, "host"));
        let input = taken.await.map_err(|_| ended())?.map_err(not_taken)?;
        Ok(Response::new(CancelResponse { input }))
    }

    async fn forget(
        &self,
        request: Request<ForgetRequest>,
    ) -> Result<Response<ForgetResponse>, Status> {
        let _busy = Busy::of(&request);
        let _place = self.place()?;
        let ForgetRequest { key, brain } = request.into_inner();
        if key.is_empty() || key.len() > MOST_KEY {
            return Err(Status::invalid_argument(
                "its key is empty or longer than 128 bytes",
            ));
        }
        // The same call goes on after a spec that leaves the brain out, so this need not find one.
        let named = self.brain(brain.clone(), "");
        let named = named.map(|(name, _)| name);
        let forgotten = self.remote.forget(key, brain, named.as_ref().ok().cloned());
        match forgotten.await.map_err(|_| ended())? {
            Ok(units_left) => Ok(Response::new(ForgetResponse { units_left })),
            Err(NotForgotten::OtherBrain) => Err(Status::invalid_argument(
                "its key was used for another brain",
            )),
            Err(NotForgotten::NoBrain) => Err(named
                .err()
                .unwrap_or_else(|| Status::not_found("the body has no such brain"))),
            Err(NotForgotten::Full) => Err(Status::resource_exhausted("the disk is full")),
        }
    }

    type ReadEventsStream =
        Pin<Box<dyn Stream<Item = Result<ReadEventsResponse, Status>> + Send + 'static>>;

    async fn read_events(
        &self,
        request: Request<ReadEventsRequest>,
    ) -> Result<Response<Self::ReadEventsStream>, Status> {
        let busy = Busy::of(&request);
        let place = Arc::clone(&self.streams)
            .try_acquire_owned()
            .map_err(|_| Status::unavailable("too many streams of events"))?;
        let ReadEventsRequest { after, types } = request.into_inner();
        let (stream, messages) = mpsc::channel(WAITING_EVENTS);
        let following = follow(
            self.remote.clone(),
            self.run_id.clone(),
            after,
            types,
            stream,
        );
        tokio::spawn(async move {
            following.await;
            drop((place, busy));
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(messages))))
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
