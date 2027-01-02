//! What the commands do against a core that the test plays, one that keeps what it was told and
//! that can lose an answer, be late or be started anew.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use adam_cli::{App, Failure, Timing};
use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::{
    AttachHaltsRequest, AttachHaltsResponse, AttachRequest, AttachResponse, CancelRequest,
    CancelResponse, ConfigureRequest, ConfigureResponse, Erased, Event, Expired, ForgetRequest,
    ForgetResponse, Forgotten, GetInfoRequest, GetInfoResponse, GetStatusRequest,
    GetStatusResponse, HaltRequest, HaltResponse, InputTaken, ReadEventsRequest,
    ReadEventsResponse, ResumeRequest, ResumeResponse, Said, SayRequest, SayResponse,
    Status as Body, event::Data, read_events_response::Message,
};
use adam_contract::plugin::v1beta1::{HostSaid, Input, input};
use adam_contract::text::v1beta1::Say;
use rustix::fs::{FlockOperation, flock};
use tokio::time::{sleep, timeout};
use tokio_stream::Stream;
use tokio_stream::wrappers::{ReceiverStream, UnixListenerStream};
use tonic::{Request, Response, Status, Streaming};

/// What the played core keeps, and how it is to behave.
#[derive(Default)]
struct State {
    /// 0 until the core has its spec.
    revision: u64,
    /// The next answer to `say`, or to `forget`, is lost on its way.
    lose_say: bool,
    lose_forget: bool,
    /// `forget` takes longer than one attempt of most calls.
    slow: bool,
    /// Every event is sent twice.
    twice: bool,
    /// Events up to this one are kept no more.
    expired: u64,
    /// The units that `forget` names as left.
    left: Vec<String>,
    inputs: BTreeMap<String, u64>,
    forgets: Vec<String>,
    forget_calls: usize,
    events: Vec<Event>,
}

impl State {
    fn add(&mut self, data: Data) {
        self.events.push(Event {
            id: self.events.len() as u64 + 1,
            source: "core".to_owned(),
            data: Some(data),
            ..Event::default()
        });
    }
}

type Shared = Arc<Mutex<State>>;

struct Core(Shared);

type Answers<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn not_asked<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not asked"))
}

impl Core {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }
}

#[tonic::async_trait]
impl BodyService for Core {
    async fn get_status(
        &self,
        _: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        let state = self.state();
        Ok(Response::new(GetStatusResponse {
            status: Some(Body {
                revision: state.revision,
                last_event: state.events.len() as u64,
                idle: true,
                launcher_answers: true,
                ..Body::default()
            }),
        }))
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        let request = request.into_inner();
        let mut state = self.state();
        if state.revision == 0 {
            return Err(Status::unavailable(
                "the body is starting: it has no spec yet",
            ));
        }
        if let Some(&input) = state.inputs.get(&request.key) {
            return Ok(Response::new(SayResponse { input }));
        }
        let number = state.inputs.len() as u64 + 1;
        state.inputs.insert(request.key, number);
        let heard = request.heard.unwrap_or_default();
        let echo = format!("echo: {}", heard.text);
        state.add(Data::Input(InputTaken {
            brain: "llm".to_owned(),
            input: Some(Input {
                number,
                what: Some(input::What::Said(HostSaid {
                    heard: Some(heard),
                    ..HostSaid::default()
                })),
                ..Input::default()
            }),
        }));
        state.add(Data::Said(Said {
            say: Some(Say {
                text: echo,
                ..Say::default()
            }),
            ..Said::default()
        }));
        if std::mem::take(&mut state.lose_say) {
            return Err(Status::unavailable("the answer is lost"));
        }
        Ok(Response::new(SayResponse { input: number }))
    }

    async fn forget(
        &self,
        request: Request<ForgetRequest>,
    ) -> Result<Response<ForgetResponse>, Status> {
        let request = request.into_inner();
        if !["", "llm"].contains(&request.brain.as_str()) {
            return Err(Status::not_found("the body has no such brain"));
        }
        let (slow, lost, units_left) = {
            let mut state = self.state();
            state.forget_calls += 1;
            if !state.forgets.contains(&request.key) {
                state.forgets.push(request.key);
                for event in &mut state.events {
                    event.data = Some(Data::Erased(Erased {}));
                }
                state.add(Data::Forgotten(Forgotten {
                    brain: "llm".to_owned(),
                }));
            }
            let lost = std::mem::take(&mut state.lose_forget);
            (state.slow, lost, state.left.clone())
        };
        if lost {
            return Err(Status::unavailable("the answer is lost"));
        }
        if slow {
            sleep(Duration::from_millis(5500)).await;
        }
        Ok(Response::new(ForgetResponse { units_left }))
    }

    type ReadEventsStream = Answers<ReadEventsResponse>;

    async fn read_events(
        &self,
        request: Request<ReadEventsRequest>,
    ) -> Result<Response<Self::ReadEventsStream>, Status> {
        let mut after = request.into_inner().after;
        let state = self.0.clone();
        let (send, receive) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            let (kept, twice) = {
                let state = state.lock().unwrap();
                (state.expired, state.twice)
            };
            let mut messages = Vec::new();
            if after < kept {
                after = kept;
                messages.push(Message::Expired(Expired {
                    after: kept,
                    status: Some(Body::default()),
                }));
            }
            loop {
                for event in state.lock().unwrap().events.iter().skip(after as usize) {
                    let times = if twice { 2 } else { 1 };
                    messages.extend(std::iter::repeat_n(Message::Event(event.clone()), times));
                    after = event.id;
                }
                for message in messages.drain(..) {
                    let response = ReadEventsResponse {
                        message: Some(message),
                    };
                    if send.send(Ok(response)).await.is_err() {
                        return;
                    }
                }
                sleep(Duration::from_millis(10)).await;
            }
        });
        Ok(Response::new(Box::pin(ReceiverStream::new(receive))))
    }

    async fn get_info(
        &self,
        _: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        not_asked()
    }
    async fn configure(
        &self,
        _: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        not_asked()
    }
    async fn cancel(&self, _: Request<CancelRequest>) -> Result<Response<CancelResponse>, Status> {
        not_asked()
    }
    async fn halt(&self, _: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        not_asked()
    }
    async fn resume(&self, _: Request<ResumeRequest>) -> Result<Response<ResumeResponse>, Status> {
        not_asked()
    }

    type AttachStream = Answers<AttachResponse>;
    async fn attach(
        &self,
        _: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        not_asked()
    }

    type AttachHaltsStream = Answers<AttachHaltsResponse>;
    async fn attach_halts(
        &self,
        _: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        not_asked()
    }
}

/// The played core as it runs. Dropping it ends it with its connections, as a core that dies.
fn serve(socket: PathBuf, state: Shared) -> tokio::runtime::Runtime {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let _ = fs::remove_file(&socket);
    let listener = {
        let _entered = runtime.enter();
        tokio::net::UnixListener::bind(socket).unwrap()
    };
    runtime.spawn(
        tonic::transport::Server::builder()
            .add_service(BodyServiceServer::new(Core(state)))
            .serve_with_incoming(UnixListenerStream::new(listener)),
    );
    runtime
}

#[derive(Clone, Default)]
struct Output(Rc<RefCell<Vec<u8>>>);

impl Output {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }

    /// The numbers of the events shown with `--json`, of the lines that are written in full.
    fn ids(&self) -> Vec<u64> {
        let text = self.text();
        let lines = text.split_inclusive('\n');
        lines
            .filter(|line| line.ends_with('\n'))
            .map(|line| {
                let event: serde_json::Value = serde_json::from_str(line).unwrap();
                event["id"].as_str().unwrap().parse().unwrap()
            })
            .collect()
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A body that an `adam run` holds, with the played core.
struct Machine {
    dir: tempfile::TempDir,
    state: Shared,
    core: Option<tokio::runtime::Runtime>,
    timing: Timing,
    _held: File,
}

impl Machine {
    fn new() -> Self {
        // Short, since the path of a socket has at most 103 bytes.
        let dir = tempfile::Builder::new().prefix("a").tempdir().unwrap();
        let folder = dir.path().join("adam/demo");
        fs::create_dir_all(folder.join("cli")).unwrap();
        let held = File::create(folder.join("cli/run.lock")).unwrap();
        flock(&held, FlockOperation::LockExclusive).unwrap();
        let state = Shared::default();
        state.lock().unwrap().revision = 1;
        let core = Some(serve(folder.join("body.sock"), state.clone()));
        Self {
            dir,
            state,
            core,
            timing: Timing::default(),
            _held: held,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    fn folder(&self) -> PathBuf {
        self.dir.path().join("adam/demo")
    }

    fn start_core_anew(&mut self) {
        // It is called from a future, where a runtime cannot be waited for.
        if let Some(core) = self.core.take() {
            core.shutdown_background();
        }
        self.core = Some(serve(self.folder().join("body.sock"), self.state.clone()));
    }

    fn app(&self, out: &Output, err: &Output) -> App {
        App {
            out: Box::new(out.clone()),
            err: Box::new(err.clone()),
            home: self.dir.path().to_owned(),
            state_home: self.dir.path().to_owned(),
            executable: self.dir.path().join("bin/adam"),
            bubblewrap: self.dir.path().join("no-bwrap"),
            version: "test",
            timing: self.timing,
        }
    }

    /// Runs one command to its end and gives what it printed.
    async fn command(&self, arguments: &[&str]) -> Result<String, Failure> {
        let out = Output::default();
        let arguments: Vec<String> = arguments.iter().map(ToString::to_string).collect();
        let mut app = self.app(&out, &Output::default());
        let ran = timeout(Duration::from_secs(20), app.run(&arguments)).await;
        ran.expect("the command ends").map(|()| out.text())
    }

    fn call(&self, arguments: &[&str]) -> Result<String, Failure> {
        block_on(self.command(arguments))
    }

    fn say(&self, text: &str) -> String {
        self.call(&["say", "demo", text]).unwrap()
    }
}

/// An `adam events` that follows until `seen`.
async fn follow(
    machine: &Machine,
    json: bool,
    out: &Output,
    err: &Output,
    seen: impl Fn() -> bool,
) {
    let mut arguments = vec!["events".to_owned(), "demo".to_owned()];
    if json {
        arguments.push("--json".to_owned());
    }
    let mut app = machine.app(out, err);
    let until = Instant::now() + Duration::from_secs(20);
    let waited = async {
        while !seen() {
            assert!(
                Instant::now() < until,
                "not seen:\n{}\n{}",
                out.text(),
                err.text()
            );
            sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::select! {
        ended = app.run(&arguments) => panic!("the following ended: {ended:?}\n{}", err.text()),
        () = waited => {}
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

#[test]
fn a_say_whose_answer_is_lost_is_one_input() {
    let machine = Machine::new();
    machine.state().lose_say = true;

    assert_eq!(machine.say("once"), "taken as input 1\n");

    assert!(!machine.state().lose_say, "no answer was lost");
    assert_eq!(machine.say("twice"), "taken as input 2\n");
}

#[test]
fn a_say_to_a_body_that_is_starting_waits_and_is_one_input() {
    let machine = Machine::new();
    machine.state().revision = 0;
    let status = machine.call(&["status", "demo"]).unwrap();
    assert!(status.contains("starting: it has no spec yet"), "{status}");
    assert!(!status.contains("idle"), "{status}");

    block_on(async {
        let said = machine.command(&["say", "demo", "early"]);
        tokio::pin!(said);
        tokio::select! {
            said = &mut said => panic!("say did not wait: {said:?}"),
            () = sleep(Duration::from_millis(500)) => {}
        }
        machine.state().revision = 1;
        assert_eq!(said.await.unwrap(), "taken as input 1\n");
    });

    assert_eq!(machine.say("later"), "taken as input 2\n");
}

#[test]
fn a_say_to_a_body_that_gets_no_spec_gives_up_and_says_why() {
    let mut machine = Machine::new();
    machine.state().revision = 0;
    machine.timing.call_wait = Duration::from_secs(1);

    let why = machine.call(&["say", "demo", "early"]).unwrap_err();

    assert_eq!(
        why.to_string(),
        "gave up on the core after 1s: the body is starting: it has no spec yet"
    );
}

#[test]
fn a_forget_whose_answer_is_lost_is_one_and_names_what_is_left() {
    let machine = Machine::new();
    machine.say("one");
    machine.state().lose_forget = true;
    machine.state().left = vec!["desk\u{1b}".to_owned()];

    let shown = machine.call(&["forget", "demo", "--brain", "llm"]).unwrap();

    assert_eq!(
        shown,
        "demo has forgotten the conversation\n\
         desk\u{fffd} still keeps what its commands printed, and deletes it once it answers\n"
    );
    assert!(!machine.state().lose_forget, "no answer was lost");
    // A second forgetting would erase the event of the first, so the core is asked how many there were.
    assert_eq!(machine.state().forgets.len(), 1);
    // What is said afterwards comes after the forgetting.
    machine.say("two");
    let (out, err) = (Output::default(), Output::default());
    block_on(follow(&machine, false, &out, &err, || {
        out.text().contains("said: echo: two")
    }));
    let followed = out.text();
    assert_eq!(
        followed
            .matches("the conversation of llm is forgotten")
            .count(),
        1,
        "{followed}"
    );
    assert!(!followed.contains("echo: one"), "{followed}");

    let none = machine
        .call(&["forget", "demo", "--brain", "none"])
        .unwrap_err();
    assert_eq!(none.to_string(), "the body has no such brain");
    let bare = machine.call(&["forget"]).unwrap_err();
    assert!(bare.to_string().contains("wrong arguments"), "{bare}");
}

#[test]
fn a_forget_waits_for_the_units_in_one_call() {
    let machine = Machine::new();
    machine.state().slow = true;

    let shown = machine.call(&["forget", "demo"]);

    assert_eq!(shown.unwrap(), "demo has forgotten the conversation\n");
    assert_eq!(machine.state().forget_calls, 1);
}

#[test]
fn an_event_that_is_sent_twice_is_shown_once() {
    let machine = Machine::new();
    machine.state().twice = true;
    machine.say("one");
    let (out, err) = (Output::default(), Output::default());

    block_on(follow(&machine, true, &out, &err, || {
        // The last one is awaited, which is sent after each of the others was sent twice.
        if out.ids().len() >= 2 && machine.state().events.len() == 2 {
            let mut state = machine.state();
            state.add(Data::Forgotten(Forgotten::default()));
        }
        out.ids().last() == Some(&3)
    }));

    assert_eq!(out.ids(), [1, 2, 3]);
}

#[test]
fn events_go_on_when_the_place_cannot_be_kept() {
    let machine = Machine::new();
    // A folder where the new place is written keeps it from being written.
    let next = machine.folder().join("cli/cursor.new");
    fs::create_dir(&next).unwrap();
    assert!(next.is_dir());
    machine.say("one");
    let (out, err) = (Output::default(), Output::default());

    block_on(follow(&machine, true, &out, &err, || {
        if out.ids().len() == 2 && machine.state().events.len() == 2 {
            machine.state().add(Data::Forgotten(Forgotten::default()));
        }
        out.ids().len() == 3
    }));

    assert_eq!(out.ids(), [1, 2, 3]);
    let said = err.text();
    assert_eq!(said.matches("keep the place").count(), 1, "{said}");
}

#[test]
fn events_go_on_after_the_core_was_started_anew() {
    let mut machine = Machine::new();
    machine.say("one");
    let (out, err) = (Output::default(), Output::default());
    let mut app = machine.app(&out, &err);
    let arguments = ["events", "demo", "--json"].map(str::to_owned);
    let shown = |count: usize| {
        let out = out.clone();
        async move {
            let end = Instant::now() + Duration::from_secs(20);
            while out.ids().len() < count {
                assert!(Instant::now() < end, "not seen:\n{}", out.text());
                sleep(Duration::from_millis(10)).await;
            }
        }
    };

    block_on(async {
        let following = app.run(&arguments);
        tokio::pin!(following);
        tokio::select! {
            ended = &mut following => panic!("the following ended: {ended:?}"),
            () = shown(2) => {}
        }
        machine.start_core_anew();
        machine.state().add(Data::Forgotten(Forgotten::default()));
        tokio::select! {
            ended = &mut following => panic!("the following ended: {ended:?}"),
            () = shown(3) => {}
        }
    });

    assert_eq!(out.ids(), [1, 2, 3]);
}

#[test]
fn events_that_are_kept_no_more_are_named() {
    let machine = Machine::new();
    machine.say("one");
    machine.say("two");
    machine.state().expired = 2;
    let (out, err) = (Output::default(), Output::default());

    block_on(follow(&machine, true, &out, &err, || out.ids().len() == 2));

    assert_eq!(out.ids(), [3, 4]);
    let said = err.text();
    assert!(
        said.contains("adam: events after 0 are missing; they go on after 2\n"),
        "{said}"
    );
}
