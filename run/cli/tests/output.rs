//! What each command prints, and how it ends, against a core that the test plays.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::fs::{self, File};
use std::path::Path;
use std::pin::Pin;
use std::process::Command;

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

#[derive(PartialEq, Eq, Debug)]
struct Ran {
    status: Option<i32>,
    out: String,
    err: String,
}

fn ran(state: &Path, arguments: &[&str]) -> Ran {
    let output = Command::new(env!("CARGO_BIN_EXE_adam"))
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

fn done(out: &str) -> Ran {
    Ran {
        status: Some(0),
        out: out.to_owned(),
        err: String::new(),
    }
}

fn failed(err: &str) -> Ran {
    Ran {
        status: Some(1),
        out: String::new(),
        err: err.to_owned(),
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

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
}

const USAGE: &str = "adam runs one body on this machine and talks to it.

  adam run <spec.yaml> [--key <name>=<file>]...   run a body until it is stopped
  adam say <body> <text>...                       say something to its brain
  adam events <body> [--after <n>] [--json]       follow what happens, from where it was left
  adam status <body>                              what the body is doing
  adam halt <body> [--reason <text>]              stop all it does
  adam resume <body> <halt number>                end the halt you were shown
  adam forget <body>                              delete the conversation with its brain, for good
  adam stop <body>                                end its processes; run starts it again
  adam version                                    which release this is

run takes each key and secret the spec names from a file. --core, --launcher and --bwrap
name other programs than those that came with adam; --bwrap is the bubblewrap that makes
its boxes. forget leaves the files that the brain made, and say and forget take
--brain <name> where a body has several.
";

const WRONG: &str = "adam: wrong arguments; `adam help` shows the commands\n";

/// `ODD` as a terminal gets it.
const SHOWN: &str = "one\ntwo \u{fffd}[31m\u{fffd}\u{fffd} \u{fffd}\u{200d} \u{a0}end";

const EVENTS_USAGE: &str = "Usage of events:
  -after uint
    \tshow the events after this one, and leave the kept place alone
  -json
    \tone event of protobuf's JSON form on each line
";

fn status_of(name: &str) -> String {
    format!(
        "{name}: halted by person, halt 3: {SHOWN}
spec revision 4, last event 12
idle
the disk is full: nothing new is taken
the launcher does not answer
brain brain: working {SHOWN}
plugin sandbox: running 
plugin tools: not running it ended
unit sandbox/pc: registered 
open action brain-1
"
    )
}

/// The lines of the events after `after`.
fn lines_after(after: usize) -> String {
    let shown = SHOWN.replace('\n', "\n    ");
    let events = [
        format!("input 2 to brain: {shown}"),
        format!("said: {shown}"),
        "action k: start on pc.shell".to_owned(),
        "output of k: 5 bytes of output".to_owned(),
        "end of k: uncertain nobody knows".to_owned(),
        "more is known of ".to_owned(),
        "brain is working ".to_owned(),
        "plugin sandbox runs ".to_owned(),
        "unit sandbox/pc is away gone".to_owned(),
        format!("halted by person, halt 3: {shown}"),
        "not halted".to_owned(),
        "revision 4 of the spec is in force".to_owned(),
        "part of a conversation that is forgotten".to_owned(),
        "the conversation of brain is forgotten".to_owned(),
    ];
    (1..)
        .zip(events)
        .skip(after)
        .map(|(id, what)| format!("{id} 23:13:{} core {what}\n", 20 + id))
        .collect()
}

#[test]
fn each_command_prints_its_answer_and_ends_by_it() {
    let runtime = runtime();
    let state = tempfile::tempdir().unwrap();
    let _held = body(state.path(), &runtime, true);
    let usage_and_wrong = format!("{USAGE}{WRONG}");
    let status = status_of("demo");
    let expired = format!(
        "adam: events after 100 are missing; they go on after 12\n{}adam: no more\n",
        status_of("the body now")
    );
    let commands: Vec<(&[&str], Ran)> = vec![
        (&[], failed(&usage_and_wrong)),
        (&["help"], done(USAGE)),
        (
            &["nothing"],
            failed(
                "adam: no command \"nothing\": wrong arguments; `adam help` shows the commands\n",
            ),
        ),
        (&["version", "more"], failed(WRONG)),
        (&["status"], failed(WRONG)),
        (&["status", "demo"], done(&status)),
        (
            &["status", "Demo"],
            failed("adam: \"Demo\" is not the name of a body: want `[a-z0-9-]`\n"),
        ),
        (
            &["status", "other"],
            failed("adam: other does not run; `adam run <spec.yaml>` starts it\n"),
        ),
        (
            &["status", "demo", "--x"],
            failed(
                "flag provided but not defined: -x\nUsage of status:\nadam: flag provided but not defined: -x\n",
            ),
        ),
        (
            &["status", "-h"],
            failed("Usage of status:\nadam: flag: help requested\n"),
        ),
        (&["say", "demo"], failed(WRONG)),
        // The played core answers with the length of the text it got.
        (
            &["say", "demo", "hello", "there"],
            done("taken as input 11\n"),
        ),
        (
            &["say", "--brain", "nobody", "demo", "hello"],
            failed(&format!("adam: there is no brain {SHOWN}\n")),
        ),
        (
            &["say", "demo", "--", "-x", "--brain"],
            done("taken as input 10\n"),
        ),
        (
            &["say", "demo", "--brain"],
            failed(
                "flag needs an argument: -brain\nUsage of say:\n  -brain string\n    \tthe brain, where the body has several\nadam: flag needs an argument: -brain\n",
            ),
        ),
        (
            &["halt", "demo", "--reason=enough"],
            done("demo is halted by halt 3; `adam resume demo 3` ends it\n"),
        ),
        (
            &["resume", "demo"],
            failed(
                "adam: name the halt, as `adam status` shows it: wrong arguments; `adam help` shows the commands\n",
            ),
        ),
        (
            &["resume", "demo", "0"],
            failed("adam: \"0\" is not the number of a halt\n"),
        ),
        (
            &["resume", "demo", "1"],
            failed(&format!(
                "adam: halt 1 is not the newest, so demo stays halted: halted by person, halt 3: {SHOWN}\n"
            )),
        ),
        (
            &["resume", "demo", "2"],
            done(&format!(
                "halt 2 is over, and demo is halted since: halted by person, halt 3: {SHOWN}\n"
            )),
        ),
        (&["resume", "demo", "3"], done("demo goes on\n")),
        (
            &["forget", "demo"],
            done(
                "demo has forgotten the conversation\nsandbox/pc still keeps what its commands printed, and deletes it once it answers\n",
            ),
        ),
        (
            &["events", "demo", "--after", "0"],
            Ran {
                status: Some(1),
                out: lines_after(0),
                err: "adam: no more\n".to_owned(),
            },
        ),
        (&["events", "demo", "--after", "100"], failed(&expired)),
        (
            &["events", "demo", "--after", "no"],
            failed(&format!(
                "invalid value \"no\" for flag -after: parse error\n{EVENTS_USAGE}adam: invalid value \"no\" for flag -after: parse error\n"
            )),
        ),
        (
            &["events", "--nothing"],
            failed(&format!(
                "flag provided but not defined: -nothing\n{EVENTS_USAGE}adam: flag provided but not defined: -nothing\n"
            )),
        ),
        (&["stop", "other"], done("other does not run\n")),
        (&["stop"], failed(WRONG)),
    ];
    for (arguments, expected) in commands {
        assert_eq!(ran(state.path(), arguments), expected, "{arguments:?}");
    }
}

#[test]
fn events_as_json_are_one_event_on_each_line_with_the_names_of_the_proto() {
    let runtime = runtime();
    let state = tempfile::tempdir().unwrap();
    let _held = body(state.path(), &runtime, true);

    let ran = ran(state.path(), &["events", "demo", "--after", "0", "--json"]);

    // JSON escapes the controls below U+0020 itself; these it would leave as they are.
    assert!(!ran.out.contains(['\u{7f}', '\u{9b}']), "{}", ran.out);
    let lines: Vec<serde_json::Value> = ran
        .out
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let event = |id: u32, what: &str, value: serde_json::Value| {
        let mut event = serde_json::json!({
            "id": id.to_string(),
            "source": "core",
            "type": "kind",
            "time": format!("2026-09-21T14:13:{}.005Z", 20 + id),
        });
        event[what] = value;
        event
    };
    let halt = serde_json::json!({"by": "person", "halted": true, "number": "3", "reason": ODD});
    let expected = vec![
        event(
            1,
            "input",
            serde_json::json!({"brain": "brain", "input": {
                "at_ns": "1", "number": "2", "said": {"heard": {"text": ODD}},
            }}),
        ),
        event(2, "said", serde_json::json!({"say": {"text": ODD}})),
        event(
            3,
            "action_sent",
            serde_json::json!({"repeat_key": "k", "content": {
                "arguments": "AQID", "device": "pc.shell", "type": "start",
            }}),
        ),
        event(
            4,
            "action_output",
            serde_json::json!({"repeat_key": "k", "piece": {"data": "AAAAAAA=", "stream": "output"}}),
        ),
        event(
            5,
            "action_ended",
            serde_json::json!({"repeat_key": "k", "end": {
                "message": "nobody knows", "outcome": "OUTCOME_UNCERTAIN",
            }}),
        ),
        event(6, "action_learned", serde_json::json!({})),
        event(
            7,
            "brain",
            serde_json::json!({"activity": "BRAIN_ACTIVITY_WORKING", "brain": "brain"}),
        ),
        event(
            8,
            "plugin",
            serde_json::json!({"plugin": "sandbox", "running": true}),
        ),
        event(
            9,
            "unit",
            serde_json::json!({"reason": "gone", "unit": "sandbox/pc"}),
        ),
        event(10, "halt", halt),
        event(11, "halt", serde_json::json!({})),
        event(12, "spec", serde_json::json!({"revision": "4"})),
        event(13, "erased", serde_json::json!({})),
        event(14, "forgotten", serde_json::json!({"brain": "brain"})),
    ];
    assert_eq!(lines, expected);
    assert_eq!((ran.status, ran.err.as_str()), (Some(1), "adam: no more\n"));
}

#[test]
fn events_go_on_from_the_kept_place_and_keep_the_new_one() {
    let runtime = runtime();
    let state = tempfile::tempdir().unwrap();
    let _held = body(state.path(), &runtime, true);
    let cursor = state.path().join("adam/demo/cli/cursor");

    fs::write(&cursor, "3\n").unwrap();
    let first = ran(state.path(), &["events", "demo"]);

    assert_eq!(first.out, lines_after(3));
    assert_eq!(fs::read_to_string(&cursor).unwrap(), "14\n");

    fs::write(&cursor, "many").unwrap();
    assert_eq!(
        ran(state.path(), &["events", "demo"]),
        failed(&format!(
            "adam: the kept place in {} is not a number; delete the file to read from the oldest event\n",
            cursor.display()
        ))
    );
}

#[test]
fn a_core_without_its_run_is_reached_and_not_followed() {
    let runtime = runtime();
    let state = tempfile::tempdir().unwrap();
    body(state.path(), &runtime, false);
    let socket = state.path().join("adam/demo/body.sock");
    // Who listens on the socket is this process.
    let this = std::process::id();

    assert_eq!(
        ran(state.path(), &["status", "demo"]),
        done(&status_of("demo"))
    );
    assert_eq!(
        ran(state.path(), &["events", "demo"]),
        failed(
            "adam: no `adam run` holds demo, but its core still answers: `adam status`, `say`, `halt`, `resume` and `forget` reach it\n"
        )
    );
    let how = if cfg!(target_os = "linux") {
        format!(
            "end that program, process {this}, with `kill {this}`, or with `kill -9 {this}` if it stays"
        )
    } else {
        "end that program".to_owned()
    };
    assert_eq!(
        ran(state.path(), &["stop", "demo"]),
        failed(&format!(
            "adam: no `adam run` holds demo, so there is none to stop, but a program still answers on {}; {how}\n",
            socket.display()
        ))
    );
}
