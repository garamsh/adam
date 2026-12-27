//! The plugin as a whole: the test is the core, on the two sockets, and the node API is the fake,
//! behind a switch that cuts it off or makes it refuse.

#[expect(
    dead_code,
    reason = "this file serves the fake itself, so what starts it is unused"
)]
mod fake_node;

use std::error::Error;
use std::os::unix::net::UnixStream as Blocking;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use adam_contract::command::v1alpha1::{Output, Start};
use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome, Secret};
use adam_contract::plugin::v1alpha1::action_report::Report;
use adam_contract::plugin::v1alpha1::{
    Act, AskOpen, CancelSending, CoreToPlugin, Envelope, FollowOutput, Halt, HaltToCore,
    HaltToPlugin, OpenSending, Ping, PluginToCore, RegisterUnit, UnitRegistered, UnitTakenOut,
    Welcome, core_to_plugin, halt_to_plugin, open_answer::Answer, plugin_to_core,
};
use adam_sdk::channel::{Receiver, Sender, channel};
use adam_sdk::start::Inherited;
use bytes::Bytes;
use http_body_util::{Either, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use prost::Message as _;
use prost_types::{Struct, Value, value::Kind};
use tempfile::TempDir;
use tokio::net::UnixStream;
use tokio::sync::mpsc;

use core_to_plugin::Message as ToPlugin;
use plugin_to_core::Message as FromPlugin;

type Test = Result<(), Box<dyn Error>>;
type Made<T> = Result<T, Box<dyn Error>>;

/// What the node does with a call.
const OK: u8 = 0;
/// The connection is cut.
const DOWN: u8 = 1;
/// A gateway's refusal, in plain text.
const BAD_GATEWAY: u8 = 2;
/// Only the token in the file `wanted` is taken.
const NEW_TOKEN: u8 = 3;

#[derive(Clone, Default)]
struct Switch(Arc<AtomicU8>);

impl Switch {
    fn set(&self, to: u8) {
        self.0.store(to, Ordering::SeqCst);
    }

    fn get(&self) -> u8 {
        self.0.load(Ordering::SeqCst)
    }
}

fn refusal(status: u16, of: &str, body: &str) -> Response<Either<Full<Bytes>, fake_node::Pieces>> {
    let mut response = Response::new(Either::Left(Full::new(Bytes::from(body.to_owned()))));
    *response.status_mut() = hyper::StatusCode::from_u16(status).unwrap_or_default();
    if let Ok(of) = of.parse() {
        response.headers_mut().insert("content-type", of);
    }
    response
}

/// The computer of one folder, for as many plugins as ask.
#[derive(Clone)]
struct Node {
    url: String,
    switch: Switch,
}

async fn node(folder: &Path) -> Made<Node> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let switch = Switch::default();
    let (folder, turned) = (folder.to_owned(), switch.clone());
    let execs = fake_node::Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, switch, execs) = (folder.clone(), turned.clone(), execs.clone());
            tokio::spawn(serve(stream, folder, switch, execs));
        }
    });
    Ok(Node { url, switch })
}

async fn serve(
    stream: tokio::net::TcpStream,
    folder: PathBuf,
    switch: Switch,
    execs: fake_node::Execs,
) {
    if switch.get() == DOWN {
        return;
    }
    let turned = switch.clone();
    let service = service_fn(move |request: Request<Incoming>| {
        let (folder, switch, execs) = (folder.clone(), turned.clone(), execs.clone());
        async move {
            let wanted = std::fs::read_to_string(folder.join("wanted")).unwrap_or_default();
            let bearer = request.headers().get("authorization");
            let bearer = bearer.and_then(|b| b.to_str().ok()).unwrap_or_default();
            Ok::<_, hyper::Error>(match switch.get() {
                BAD_GATEWAY => refusal(502, "text/plain", "the destination did not answer\n"),
                NEW_TOKEN if bearer != format!("Bearer {wanted}") => refusal(
                    401,
                    "application/problem+json",
                    r#"{"type":"tag:x/unauthenticated","detail":"no credential"}"#,
                ),
                _ => fake_node::serve(folder, execs, request)
                    .await?
                    .map(Either::Right),
            })
        }
    });
    let connection =
        hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    loop {
        tokio::select! {
            _ = &mut connection => return,
            () = tokio::time::sleep(Duration::from_millis(20)) => if switch.get() == DOWN {
                return;
            },
        }
    }
}

/// The core's side of one plugin.
struct Core {
    out: Sender<CoreToPlugin>,
    from: mpsc::UnboundedReceiver<FromPlugin>,
    halt_out: Sender<HaltToPlugin>,
    halt_from: Receiver<HaltToCore>,
    plugin: tokio::task::JoinHandle<()>,
    epoch: u64,
}

impl Drop for Core {
    fn drop(&mut self) {
        self.plugin.abort();
    }
}

/// Starts a plugin for the computer at `node` and says welcome.
async fn core(node: &Node, token_file: &Path) -> Made<Core> {
    let (main, core_main) = Blocking::pair()?;
    let (halt, core_halt) = Blocking::pair()?;
    core_main.set_nonblocking(true)?;
    core_halt.set_nonblocking(true)?;
    let (out, mut incoming) =
        channel::<CoreToPlugin, PluginToCore>(UnixStream::from_std(core_main)?);
    let (halt_out, halt_from) = channel(UnixStream::from_std(core_halt)?);
    let token_file = token_file.to_string_lossy();
    let settings = [
        ("url", node.url.as_str()),
        ("namespace", "test"),
        ("sandbox", "computer"),
        ("token_file", &token_file),
    ];
    let fields = settings.into_iter().map(|(name, text)| {
        let kind = Some(Kind::StringValue(text.to_owned()));
        (name.to_owned(), Value { kind })
    });
    let info = adam_contract::plugin::v1alpha1::StartInfo {
        plugin: "mica".into(),
        settings: Some(Struct {
            fields: fields.collect(),
        }),
        secrets: Vec::<Secret>::new(),
        ..Default::default()
    };
    let inherited = Inherited {
        main,
        halt,
        info,
        key: None,
    };
    let plugin = tokio::spawn(async move {
        if let Err(error) = adam_mica::plugin::run(inherited).await {
            eprintln!("the plugin ended: {error}");
        }
    });
    let (send, from) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok(Some(message)) = incoming.receive().await {
            if let Some(message) = message.message
                && send.send(message).is_err()
            {
                break;
            }
        }
    });
    let mut core = Core {
        out,
        from,
        halt_out,
        halt_from,
        plugin,
        epoch: 1,
    };
    core.hear().await?;
    core.say(ToPlugin::Welcome(Welcome {
        run_id: "run".into(),
        now_ns: 1000,
        ping_every_ms: 2000,
        lost_after_ms: 8000,
        features: Vec::new(),
    }))
    .await?;
    Ok(core)
}

impl Core {
    async fn say(&mut self, message: ToPlugin) -> Test {
        let message = Some(message);
        Ok(self.out.send(&CoreToPlugin { message }).await?)
    }

    /// The next message but a pong, within 20 s. Pings keep the plugin from taking the core as lost.
    async fn hear(&mut self) -> Made<FromPlugin> {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            match tokio::time::timeout(Duration::from_millis(1500), self.from.recv()).await {
                Ok(Some(FromPlugin::Pong(_))) => {}
                Ok(Some(message)) => return Ok(message),
                Ok(None) => return Err("the plugin ended".into()),
                Err(_) => {
                    let ping = Ping {
                        number: 1,
                        now_ns: 1000,
                    };
                    self.say(ToPlugin::Ping(ping)).await?;
                }
            }
        }
        Err("nothing was heard".into())
    }

    /// Takes the unit, and asks about `open`.
    async fn registered(&mut self, open: Vec<OpenSending>) -> Made<RegisterUnit> {
        let unit = loop {
            if let FromPlugin::RegisterUnit(unit) = self.hear().await? {
                break unit;
            }
        };
        self.say(ToPlugin::UnitRegistered(UnitRegistered {
            unit: "mica".into(),
            device_numbers: vec![7, 8],
            epoch: self.epoch,
        }))
        .await?;
        self.say(ToPlugin::AskOpen(AskOpen {
            unit: "mica".into(),
            sendings: open,
        }))
        .await?;
        Ok(unit)
    }

    async fn start(&mut self, key: &str, script: &str) -> Test {
        let start = Start {
            script: script.into(),
            ..Start::default()
        };
        let content = ActionContent {
            device: "mica.command".into(),
            r#type: "start".into(),
            arguments: start.encode_to_vec().into(),
            observation: 0,
        };
        let envelope = Envelope {
            run_id: "run".into(),
            device_number: 7,
            epoch: self.epoch,
            expires_ns: i64::MAX,
            repeat_key: key.into(),
            sending: 1,
        };
        self.say(ToPlugin::Act(Act {
            content: content.encode_to_vec().into(),
            envelope: Some(envelope),
        }))
        .await
    }

    /// Halts, and gives how long `HaltDone` took.
    async fn halt(&mut self) -> Made<Duration> {
        self.epoch += 1;
        let halt = halt_to_plugin::Message::Halt(Halt { epoch: self.epoch });
        let started = Instant::now();
        self.halt_out
            .send(&HaltToPlugin {
                message: Some(halt),
            })
            .await?;
        tokio::time::timeout(Duration::from_secs(10), self.halt_from.receive()).await??;
        Ok(started.elapsed())
    }

    /// Reads up to the report that `key` runs.
    async fn runs(&mut self, key: &str) -> Test {
        loop {
            if let FromPlugin::ActionReport(report) = self.hear().await?
                && report.repeat_key == key
            {
                match report.report {
                    Some(Report::Running(_)) => return Ok(()),
                    Some(Report::Output(_)) => {}
                    other => return Err(format!("{key} did not run: {other:?}").into()),
                }
            }
        }
    }

    /// Reads up to the end of `key`, and gives its output and the end.
    async fn ended(&mut self, key: &str) -> Made<(String, End)> {
        let mut output = Vec::new();
        loop {
            let FromPlugin::ActionReport(report) = self.hear().await? else {
                continue;
            };
            if report.repeat_key != key {
                continue;
            }
            match report.report {
                Some(Report::Output(piece)) => {
                    output.extend_from_slice(&Output::decode(piece.data)?.data);
                }
                Some(Report::Ended(end)) => {
                    return Ok((String::from_utf8(output)?, end));
                }
                Some(Report::Running(_)) => {}
                other => return Err(format!("{key}: {other:?}").into()),
            }
        }
    }

    /// Reads up to the word that the unit is or is not reached, and gives the output on the way.
    async fn reach(&mut self, reachable: bool) -> Made<String> {
        let mut output = Vec::new();
        loop {
            match self.hear().await? {
                FromPlugin::UnitReach(reach) if reach.reachable == reachable => {
                    return Ok(String::from_utf8(output)?);
                }
                FromPlugin::ActionReport(report) => match report.report {
                    Some(Report::Ended(end)) => {
                        return Err(format!("an end before the reach: {end:?}").into());
                    }
                    Some(Report::Output(piece)) => {
                        output.extend_from_slice(&Output::decode(piece.data)?.data);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    /// Whether an end or a "not started" of any sending is heard for `time`.
    async fn ends_within(&mut self, time: Duration) -> bool {
        let heard = async {
            loop {
                match self.hear().await {
                    Ok(FromPlugin::ActionReport(report)) => {
                        if !matches!(report.report, Some(Report::Output(_) | Report::Running(_))) {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        };
        tokio::time::timeout(time, heard).await.is_ok()
    }
}

struct Computer {
    keep: TempDir,
    node: Node,
}

impl Computer {
    async fn new() -> Made<Self> {
        // On a disk: the connection refuses a state folder in memory.
        let keep = TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
        std::fs::write(keep.path().join("token"), "first")?;
        let node = node(keep.path()).await?;
        Ok(Self { keep, node })
    }

    fn folder(&self) -> &Path {
        self.keep.path()
    }

    async fn core(&self) -> Made<Core> {
        core(&self.node, &self.folder().join("token")).await
    }

    fn mark(&self) -> Made<String> {
        let mark = std::fs::read_to_string(self.folder().join(".adam/mark"))?;
        Ok(mark.trim().to_owned())
    }

    /// Waits until the command made the file.
    async fn made(&self, name: &str) -> Test {
        let until = Instant::now() + Duration::from_secs(10);
        while !self.folder().join(name).exists() {
            if Instant::now() > until {
                return Err(format!("no file {name}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
}

fn mark_of(unit: &RegisterUnit) -> String {
    let mark = unit.identity.as_ref().map(|identity| identity.mark.clone());
    String::from_utf8_lossy(&mark.unwrap_or_default()).into_owned()
}

fn open(key: &str) -> OpenSending {
    OpenSending {
        repeat_key: key.into(),
        sending: 1,
        r#type: "start".into(),
        ..OpenSending::default()
    }
}

#[tokio::test]
async fn a_command_is_done_under_the_identity_of_the_computers_mark() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;

    let unit = core.registered(Vec::new()).await?;
    core.start("a-1", "echo out; echo err >&2").await?;
    let (output, end) = core.ended("a-1").await?;

    assert_eq!(mark_of(&unit), computer.mark()?);
    assert_eq!(output, "out\nerr\n");
    assert_eq!(end.outcome(), Outcome::Done);
    Ok(())
}

#[tokio::test]
async fn a_cancel_and_a_halt_end_commands() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "sleep 60").await?;
    core.runs("a-1").await?;

    core.say(ToPlugin::CancelSending(CancelSending {
        unit: "mica".into(),
        repeat_key: "a-1".into(),
        sending: 1,
        halt: false,
    }))
    .await?;
    let (_, cancelled) = core.ended("a-1").await?;
    core.start("a-2", "sleep 60").await?;
    core.runs("a-2").await?;
    let done = core.halt().await?;
    let (_, halted) = core.ended("a-2").await?;

    assert_eq!(cancelled.reason(), EndReason::Cancel);
    assert!(done < Duration::from_secs(3), "{done:?}");
    assert_eq!(halted.reason(), EndReason::Halt);
    Ok(())
}

#[tokio::test]
async fn a_halt_reaches_more_commands_than_the_computer_runs_execs() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    let keys: Vec<String> = (0..20).map(|n| format!("a-{n}")).collect();
    for key in &keys {
        core.start(key, "sleep 60").await?;
        core.runs(key).await?;
    }

    let done = core.halt().await?;
    let mut halted = 0;
    while halted < keys.len() {
        if let FromPlugin::ActionReport(report) = core.hear().await?
            && let Some(Report::Ended(end)) = report.report
        {
            assert_eq!(end.reason(), EndReason::Halt);
            halted += 1;
        }
    }

    assert!(done < Duration::from_secs(1), "{done:?}");
    Ok(())
}

#[tokio::test]
async fn a_gateways_refusal_is_a_loss_and_the_output_goes_on_after_it() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start(
        "a-1",
        "echo one; until [ -e go ]; do sleep 0.1; done; echo two",
    )
    .await?;
    core.runs("a-1").await?;

    computer.node.switch.set(DOWN);
    tokio::time::sleep(Duration::from_millis(100)).await;
    computer.node.switch.set(BAD_GATEWAY);
    let mut output = core.reach(false).await?;
    std::fs::write(computer.folder().join("go"), "")?;
    computer.node.switch.set(OK);
    output += &core.reach(true).await?;
    let (rest, end) = core.ended("a-1").await?;
    output += &rest;

    assert!(output.ends_with("two\n"), "{output:?}");
    assert_eq!(end.outcome(), Outcome::Done);
    Ok(())
}

#[tokio::test]
async fn a_token_that_ran_out_is_a_loss_until_its_file_holds_the_next() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    std::fs::write(computer.folder().join("wanted"), "second")?;
    computer.node.switch.set(NEW_TOKEN);

    core.start("a-1", "echo hi").await?;
    core.reach(false).await?;
    std::fs::write(computer.folder().join("token"), "second\n")?;
    core.reach(true).await?;

    let mut ran = false;
    loop {
        if let FromPlugin::ActionReport(report) = core.hear().await? {
            match report.report {
                Some(Report::Ended(end)) => {
                    assert!(ran && end.outcome() == Outcome::Done, "{end:?}");
                    return Ok(());
                }
                Some(Report::NotStarted(_)) => return Ok(()),
                _ => ran = true,
            }
        }
    }
}

#[tokio::test]
async fn a_halt_while_away_is_answered_and_a_later_command_runs() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "sleep 60").await?;
    core.runs("a-1").await?;
    computer.node.switch.set(DOWN);
    core.reach(false).await?;

    let done = core.halt().await?;
    computer.node.switch.set(OK);
    core.reach(true).await?;
    core.start("a-2", "sleep 3; echo ok").await?;
    let (output, end) = core.ended("a-2").await?;

    assert!(done < Duration::from_secs(1), "{done:?}");
    assert_eq!((output.as_str(), end.outcome()), ("ok\n", Outcome::Done));
    Ok(())
}

#[tokio::test]
async fn another_computer_is_registered_anew_and_nothing_is_said_of_the_old_work() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    let first = core.registered(Vec::new()).await?;
    core.start("a-1", "sleep 30").await?;
    core.runs("a-1").await?;
    computer.node.switch.set(DOWN);
    core.reach(false).await?;

    std::fs::remove_dir_all(computer.folder().join(".adam"))?;
    computer.node.switch.set(OK);
    let second = core.registered(Vec::new()).await?;

    assert_ne!(mark_of(&first), mark_of(&second));
    assert_eq!(mark_of(&second), computer.mark()?);
    assert!(!core.ends_within(Duration::from_secs(3)).await);
    Ok(())
}

#[tokio::test]
async fn a_memory_that_changed_unseen_runs_nothing_and_is_registered_anew() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    let first = core.registered(Vec::new()).await?;

    std::fs::remove_dir_all(computer.folder().join(".adam"))?;
    core.start("a-1", "echo x >ran").await?;
    let second = core.registered(Vec::new()).await?;

    assert_ne!(mark_of(&first), mark_of(&second));
    assert!(!computer.folder().join("ran").exists());
    assert!(!core.ends_within(Duration::from_secs(2)).await);
    Ok(())
}

#[tokio::test]
async fn a_unit_taken_out_is_registered_again_and_asked_about() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    let first = core.registered(Vec::new()).await?;

    core.say(ToPlugin::UnitTakenOut(UnitTakenOut {
        unit: "mica".into(),
    }))
    .await?;
    let second = core.registered(vec![open("a-never")]).await?;

    assert_eq!(mark_of(&first), mark_of(&second));
    loop {
        if let FromPlugin::OpenAnswer(answer) = core.hear().await? {
            assert!(matches!(answer.answer, Some(Answer::NotStarted(_))));
            return Ok(());
        }
    }
}

#[tokio::test]
async fn a_plugin_started_again_answers_for_a_running_command_and_follows_it() -> Test {
    let computer = Computer::new().await?;
    let mut first = computer.core().await?;
    first.registered(Vec::new()).await?;
    first
        .start(
            "a-1",
            "echo one; until [ -e go ]; do sleep 0.1; done; echo two",
        )
        .await?;
    first.runs("a-1").await?;
    drop(first);

    let mut second = computer.core().await?;
    second.registered(vec![open("a-1")]).await?;
    loop {
        if let FromPlugin::OpenAnswer(answer) = second.hear().await? {
            assert!(matches!(answer.answer, Some(Answer::Running(_))));
            break;
        }
    }
    std::fs::write(computer.folder().join("go"), "")?;
    let (output, end) = second.ended("a-1").await?;

    assert_eq!(
        (output.as_str(), end.outcome()),
        ("one\ntwo\n", Outcome::Done)
    );
    Ok(())
}

#[tokio::test]
async fn output_is_sent_again_and_the_end_only_once() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo hello").await?;
    core.ended("a-1").await?;

    core.say(ToPlugin::FollowOutput(FollowOutput {
        unit: "mica".into(),
        repeat_key: "a-1".into(),
        sending: 1,
        from_offset: 2,
    }))
    .await?;
    let again = loop {
        if let FromPlugin::ActionReport(report) = core.hear().await?
            && let Some(Report::Output(piece)) = report.report
        {
            break Output::decode(piece.data)?.data;
        }
    };

    assert_eq!(&again[..], b"llo\n");
    assert!(!core.ends_within(Duration::from_secs(2)).await);
    Ok(())
}

#[tokio::test]
async fn an_output_asked_for_again_of_a_command_nobody_watches_ends_it_once() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo $$ >shell; sleep 5").await?;
    core.runs("a-1").await?;
    computer.made("shell").await?;
    let supervisor =
        std::fs::read_to_string(computer.folder().join(".adam/commands/a-1.1/supervisor"))?;
    let number = supervisor.split(' ').next().unwrap_or_default();
    std::process::Command::new("kill")
        .args(["-9", number])
        .status()?;

    core.say(ToPlugin::FollowOutput(FollowOutput {
        unit: "mica".into(),
        repeat_key: "a-1".into(),
        sending: 1,
        from_offset: 0,
    }))
    .await?;
    let (_, end) = core.ended("a-1").await?;

    assert_eq!(end.outcome(), Outcome::Uncertain);
    assert!(!core.ends_within(Duration::from_secs(2)).await);
    Ok(())
}

#[tokio::test]
async fn a_halt_of_one_body_leaves_the_commands_of_another_in_the_same_folder() -> Test {
    let computer = Computer::new().await?;
    let mut one = computer.core().await?;
    let mut other = computer.core().await?;
    one.registered(Vec::new()).await?;
    other.registered(Vec::new()).await?;
    one.start("one-1", "sleep 60").await?;
    one.runs("one-1").await?;
    other
        .start("other-1", "until [ -e go ]; do sleep 0.1; done; echo on")
        .await?;
    other.runs("other-1").await?;

    one.halt().await?;
    let (_, halted) = one.ended("one-1").await?;
    std::fs::write(computer.folder().join("go"), "")?;
    let (output, end) = other.ended("other-1").await?;

    assert_eq!(halted.reason(), EndReason::Halt);
    assert_eq!((output.as_str(), end.outcome()), ("on\n", Outcome::Done));
    Ok(())
}

/// Two commands of a plugin that is gone, each of which leaves a file if it is not stopped.
async fn left_running(computer: &Computer) -> Made<Core> {
    let mut first = computer.core().await?;
    first.registered(Vec::new()).await?;
    for key in ["a-1", "a-2"] {
        let script = format!("until [ -e go ]; do sleep 0.1; done; touch ran-{key}");
        first.start(key, &script).await?;
        first.runs(key).await?;
    }
    drop(first);
    let mut second = computer.core().await?;
    second.registered(vec![open("a-1"), open("a-2")]).await?;
    let mut running = 0;
    while running < 2 {
        if let FromPlugin::OpenAnswer(answer) = second.hear().await? {
            assert!(matches!(answer.answer, Some(Answer::Running(_))));
            running += 1;
        }
    }
    Ok(second)
}

#[tokio::test]
async fn a_cancel_that_comes_to_a_plugin_started_again_stops_the_command() -> Test {
    let computer = Computer::new().await?;
    let mut core = left_running(&computer).await?;

    core.say(ToPlugin::CancelSending(CancelSending {
        unit: "mica".into(),
        repeat_key: "a-1".into(),
        sending: 1,
        halt: false,
    }))
    .await?;
    let (_, cancelled) = core.ended("a-1").await?;
    std::fs::write(computer.folder().join("go"), "")?;
    let (_, other) = core.ended("a-2").await?;

    assert_eq!(cancelled.reason(), EndReason::Cancel);
    assert_eq!(other.outcome(), Outcome::Done);
    assert!(!computer.folder().join("ran-a-1").exists());
    Ok(())
}

#[tokio::test]
async fn a_halt_that_comes_to_a_plugin_started_again_stops_the_commands() -> Test {
    let computer = Computer::new().await?;
    let mut core = left_running(&computer).await?;

    core.halt().await?;
    let mut reasons = Vec::new();
    while reasons.len() < 2 {
        if let FromPlugin::ActionReport(report) = core.hear().await?
            && let Some(Report::Ended(end)) = report.report
        {
            reasons.push(end.reason());
        }
    }
    std::fs::write(computer.folder().join("go"), "")?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(reasons, [EndReason::Halt, EndReason::Halt]);
    assert!(!computer.folder().join("ran-a-1").exists());
    assert!(!computer.folder().join("ran-a-2").exists());
    Ok(())
}

/// The plugin's clock is moved, so that nothing waits 20 minutes. What runs on the computer keeps its
/// own time.
#[tokio::test]
async fn after_a_cut_of_20_minutes_a_command_that_still_runs_is_answered_as_running() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start(
        "a-1",
        "echo one; until [ -e go ]; do sleep 0.1; done; echo two",
    )
    .await?;
    core.runs("a-1").await?;
    computer.node.switch.set(DOWN);
    core.reach(false).await?;

    tokio::time::pause();
    let began = tokio::time::Instant::now();
    while began.elapsed() < Duration::from_secs(20 * 60) {
        tokio::time::advance(Duration::from_secs(1)).await;
        core.say(ToPlugin::Ping(Ping {
            number: 1,
            now_ns: 1000,
        }))
        .await?;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    computer.node.switch.set(OK);
    let mut output = core.reach(true).await?;
    core.say(ToPlugin::AskOpen(AskOpen {
        unit: "mica".into(),
        sendings: vec![open("a-1")],
    }))
    .await?;
    let answer = loop {
        match core.hear().await? {
            FromPlugin::OpenAnswer(answer) => break answer.answer,
            FromPlugin::ActionReport(report) => match report.report {
                Some(Report::Output(piece)) => {
                    output.push_str(std::str::from_utf8(&Output::decode(piece.data)?.data)?);
                }
                Some(Report::Ended(end)) => return Err(format!("ended: {end:?}").into()),
                _ => {}
            },
            _ => {}
        }
    };
    std::fs::write(computer.folder().join("go"), "")?;
    let (rest, end) = core.ended("a-1").await?;

    assert!(matches!(answer, Some(Answer::Running(_))), "{answer:?}");
    assert_eq!(end.outcome(), Outcome::Done);
    assert!((output + &rest).ends_with("two\n"));
    Ok(())
}
