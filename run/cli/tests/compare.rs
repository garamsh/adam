//! The command line of before, in Go, and this one, against the same core that the test plays: what each
//! command prints, and how it ends, is the same.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Command;
use std::sync::OnceLock;

use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::{
    ActionEnded, ActionLearned, ActionPiece, ActionSent, AttachHaltsRequest, AttachHaltsResponse,
    AttachRequest, AttachResponse, BrainState, CancelRequest, CancelResponse, ConfigureRequest,
    ConfigureResponse, Erased, Event, Expired, ForgetRequest, ForgetResponse, Forgotten,
    GetInfoRequest, GetInfoResponse, GetStatusRequest, GetStatusResponse, HaltRequest,
    HaltResponse, HaltState, InputTaken, PluginState, ReadEventsRequest, ReadEventsResponse,
    ResumeRequest, ResumeResponse, Said, SayRequest, SayResponse, SpecChanged, Status as Body,
    UnitState, event::Data, read_events_response::Message,
};
use adam_contract::core::v1beta1::{ActionContent, BrainActivity, End, Outcome};
use adam_contract::plugin::v1beta1::{HostSaid, Input, OutputPiece, input};
use adam_contract::text::v1beta1::{Heard, Say};
use rustix::fs::{FlockOperation, flock};
use tokio_stream::Stream;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{Request, Response, Status, Streaming};

/// Text that would drive a terminal, were it shown as it is.
const ODD: &str = "one\ntwo \u{1b}[31m\u{9b}\u{7f} \u{202e}\u{200d} \u{a0}end";

fn halted() -> HaltState {
    HaltState {
        halted: true,
        number: 3,
        by: "person".to_owned(),
        reason: ODD.to_owned(),
        ..HaltState::default()
    }
}

fn status() -> Body {
    Body {
        halt: Some(halted()),
        revision: 4,
        last_event: 12,
        idle: true,
        disk_full: true,
        brains: vec![
            BrainState {
                brain: "brain".to_owned(),
                activity: BrainActivity::Working.into(),
                message: ODD.to_owned(),
                ..BrainState::default()
            },
            BrainState::default(),
        ],
        plugins: vec![
            PluginState {
                plugin: "sandbox".to_owned(),
                running: true,
                ..PluginState::default()
            },
            PluginState {
                plugin: "tools".to_owned(),
                running: false,
                reason: "it ended".to_owned(),
                ..PluginState::default()
            },
        ],
        units: vec![UnitState {
            unit: "sandbox/pc".to_owned(),
            registered: true,
            ..UnitState::default()
        }],
        open_actions: vec!["brain-1".to_owned()],
        ..Body::default()
    }
}

fn events() -> Vec<Event> {
    let said = Input {
        number: 2,
        at_ns: 1,
        what: Some(input::What::Said(HostSaid {
            heard: Some(Heard {
                text: ODD.to_owned(),
                ..Heard::default()
            }),
            ..HostSaid::default()
        })),
    };
    let data = vec![
        Data::Input(InputTaken {
            brain: "brain".to_owned(),
            input: Some(said),
        }),
        Data::Said(Said {
            say: Some(Say {
                text: ODD.to_owned(),
                ..Say::default()
            }),
            ..Said::default()
        }),
        Data::ActionSent(ActionSent {
            repeat_key: "k".to_owned(),
            content: Some(ActionContent {
                device: "pc.shell".to_owned(),
                r#type: "start".to_owned(),
                arguments: vec![1, 2, 3].into(),
                ..ActionContent::default()
            }),
            ..ActionSent::default()
        }),
        Data::ActionOutput(ActionPiece {
            repeat_key: "k".to_owned(),
            piece: Some(OutputPiece {
                stream: "output".to_owned(),
                data: vec![0; 5].into(),
                ..OutputPiece::default()
            }),
        }),
        Data::ActionEnded(ActionEnded {
            repeat_key: "k".to_owned(),
            end: Some(End {
                outcome: Outcome::Uncertain.into(),
                message: "nobody knows".to_owned(),
                ..End::default()
            }),
            ..ActionEnded::default()
        }),
        Data::ActionLearned(ActionLearned::default()),
        Data::Brain(BrainState {
            brain: "brain".to_owned(),
            activity: BrainActivity::Working.into(),
            ..BrainState::default()
        }),
        Data::Plugin(PluginState {
            plugin: "sandbox".to_owned(),
            running: true,
            ..PluginState::default()
        }),
        Data::Unit(UnitState {
            unit: "sandbox/pc".to_owned(),
            reason: "gone".to_owned(),
            ..UnitState::default()
        }),
        Data::Halt(halted()),
        Data::Halt(HaltState::default()),
        Data::Spec(SpecChanged { revision: 4 }),
        Data::Erased(Erased {}),
        Data::Forgotten(Forgotten {
            brain: "brain".to_owned(),
        }),
    ];
    (1_u64..)
        .zip(data)
        .map(|(id, data)| Event {
            id,
            source: "core".to_owned(),
            r#type: "kind".to_owned(),
            time: Some(prost_types::Timestamp {
                seconds: 1_790_000_000 + i64::try_from(id).unwrap(),
                nanos: 5_000_000,
            }),
            data: Some(data),
        })
        .collect()
}

struct Core;

type Events = Pin<Box<dyn Stream<Item = Result<ReadEventsResponse, Status>> + Send>>;

#[tonic::async_trait]
impl BodyService for Core {
    async fn get_info(
        &self,
        _: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        Err(Status::unimplemented("not asked"))
    }

    async fn configure(
        &self,
        _: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        Err(Status::unimplemented("not asked"))
    }

    async fn say(&self, request: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        let request = request.into_inner();
        if request.brain == "nobody" {
            return Err(Status::not_found(format!("there is no brain {ODD}")));
        }
        let text = request.heard.map(|heard| heard.text).unwrap_or_default();
        Ok(Response::new(SayResponse {
            input: text.len() as u64,
        }))
    }

    async fn cancel(&self, _: Request<CancelRequest>) -> Result<Response<CancelResponse>, Status> {
        Err(Status::unimplemented("not asked"))
    }

    async fn forget(&self, _: Request<ForgetRequest>) -> Result<Response<ForgetResponse>, Status> {
        Ok(Response::new(ForgetResponse {
            units_left: vec!["sandbox/pc".to_owned()],
        }))
    }

    async fn get_status(
        &self,
        _: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        Ok(Response::new(GetStatusResponse {
            status: Some(status()),
        }))
    }

    async fn halt(&self, _: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        Ok(Response::new(HaltResponse { number: 3 }))
    }

    async fn resume(
        &self,
        request: Request<ResumeRequest>,
    ) -> Result<Response<ResumeResponse>, Status> {
        let halt = match request.into_inner().number {
            1 => return Err(Status::failed_precondition("a newer halt stands")),
            2 => halted(),
            _ => HaltState::default(),
        };
        Ok(Response::new(ResumeResponse { halt: Some(halt) }))
    }

    type ReadEventsStream = Events;

    /// What is kept after the cursor, and then a refusal, so that a follower ends.
    async fn read_events(
        &self,
        request: Request<ReadEventsRequest>,
    ) -> Result<Response<Events>, Status> {
        let after = request.into_inner().after;
        let mut said = Vec::new();
        if after == 100 {
            said.push(Message::Expired(Expired {
                after: 12,
                status: Some(status()),
            }));
        }
        let kept = events().into_iter().filter(|event| event.id > after);
        said.extend(kept.map(Message::Event));
        let said = said.into_iter().map(|message| {
            Ok(ReadEventsResponse {
                message: Some(message),
            })
        });
        let end = Err(Status::failed_precondition("no more"));
        Ok(Response::new(Box::pin(tokio_stream::iter(
            said.chain([end]).collect::<Vec<_>>(),
        ))))
    }

    type AttachStream = Pin<Box<dyn Stream<Item = Result<AttachResponse, Status>> + Send>>;

    async fn attach(
        &self,
        _: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        Err(Status::unimplemented("not asked"))
    }

    type AttachHaltsStream =
        Pin<Box<dyn Stream<Item = Result<AttachHaltsResponse, Status>> + Send>>;

    async fn attach_halts(
        &self,
        _: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        Err(Status::unimplemented("not asked"))
    }
}

/// The Go program of this tree.
fn go() -> &'static Path {
    static BUILT: OnceLock<(tempfile::TempDir, PathBuf)> = OnceLock::new();
    let (_, program) = BUILT.get_or_init(|| {
        let folder = tempfile::tempdir().unwrap();
        let program = folder.path().join("adam");
        let built = Command::new("go")
            .args(["build", "-o"])
            .arg(&program)
            .arg("./cmd/adam")
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .status()
            .expect("go builds the command line of before");
        assert!(built.success());
        (folder, program)
    });
    program
}

#[derive(PartialEq, Eq, Debug)]
struct Ran {
    status: Option<i32>,
    out: String,
    err: String,
}

fn ran(program: &Path, state: &Path, arguments: &[&str]) -> Ran {
    let output = Command::new(program)
        .args(arguments)
        .env("HOME", state)
        .env("XDG_STATE_HOME", state)
        .env("TZ", "Asia/Seoul")
        .output()
        .unwrap();
    Ran {
        status: output.status.code(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// A body whose core the test plays, held by an `adam run` when `held`.
fn body(state: &Path, runtime: &tokio::runtime::Runtime, held: bool) -> Option<File> {
    let folder = state.join("adam").join("demo");
    fs::create_dir_all(folder.join("cli")).unwrap();
    let socket = folder.join("body.sock");
    let _entered = runtime.enter();
    let listener = tokio::net::UnixListener::bind(socket).unwrap();
    runtime.spawn(
        tonic::transport::Server::builder()
            .add_service(BodyServiceServer::new(Core))
            .serve_with_incoming(UnixListenerStream::new(listener)),
    );
    held.then(|| {
        let lock = File::create(folder.join("cli").join("run.lock")).unwrap();
        flock(&lock, FlockOperation::LockExclusive).unwrap();
        lock
    })
}

#[test]
fn each_command_says_what_the_one_of_before_says() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let new = Path::new(env!("CARGO_BIN_EXE_adam"));
    let state = tempfile::tempdir().unwrap();
    let _held = body(state.path(), &runtime, true);
    let commands: &[&[&str]] = &[
        &[],
        &["help"],
        &["nothing"],
        &["version", "more"],
        &["status"],
        &["status", "demo"],
        &["status", "Demo"],
        &["status", "other"],
        &["status", "demo", "--x"],
        &["status", "-h"],
        &["say", "demo"],
        &["say", "demo", "hello", "there"],
        &["say", "--brain", "nobody", "demo", "hello"],
        &["say", "demo", "--", "-x", "--brain"],
        &["say", "demo", "--brain"],
        &["halt", "demo", "--reason=enough"],
        &["resume", "demo"],
        &["resume", "demo", "0"],
        &["resume", "demo", "1"],
        &["resume", "demo", "2"],
        &["resume", "demo", "3"],
        &["forget", "demo"],
        &["events", "demo", "--after", "0"],
        &["events", "demo", "--after", "100"],
        &["events", "demo", "--after", "no"],
        &["events", "--nothing"],
        &["stop", "other"],
        &["stop"],
    ];
    for arguments in commands {
        assert_eq!(
            ran(new, state.path(), arguments),
            ran(go(), state.path(), arguments),
            "{arguments:?}"
        );
    }

    // The JSON of the two need not be the same bytes, and says the same.
    let lines = |program: &Path| {
        let ran = ran(
            program,
            state.path(),
            &["events", "demo", "--after", "0", "--json"],
        );
        let values: Vec<serde_json::Value> = ran
            .out
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(!ran.out.contains(['\u{7f}', '\u{9b}']));
        (values, ran.status, ran.err)
    };
    assert_eq!(lines(new), lines(go()));

    // The place that is kept, and what follows from it.
    let cursor = state.path().join("adam/demo/cli/cursor");
    let followed = |program: &Path| {
        fs::write(&cursor, "3\n").unwrap();
        let first = ran(program, state.path(), &["events", "demo"]);
        let kept = fs::read_to_string(&cursor).unwrap();
        fs::write(&cursor, "many").unwrap();
        (first, kept, ran(program, state.path(), &["events", "demo"]))
    };
    assert_eq!(followed(new), followed(go()));
}

#[test]
fn a_core_without_its_run_is_reached_and_not_followed() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let new = Path::new(env!("CARGO_BIN_EXE_adam"));
    let state = tempfile::tempdir().unwrap();
    body(state.path(), &runtime, false);
    for arguments in [
        &["status", "demo"][..],
        &["events", "demo"],
        &["stop", "demo"],
    ] {
        // Who listens is another process for each program, and it is this one for both.
        assert_eq!(
            ran(new, state.path(), arguments),
            ran(go(), state.path(), arguments),
            "{arguments:?}"
        );
    }
}
