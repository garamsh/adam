//! The plugin as a whole: the test is the core, on the two sockets, and the node API is the fake,
//! behind a switch that cuts it off or makes it refuse.

#[expect(
    dead_code,
    reason = "this file serves the fake itself, so what starts it is unused"
)]
mod fake_node;
#[path = "shared/scratch.rs"]
mod scratch;

use std::collections::BTreeMap;
use std::error::Error;
use std::os::unix::net::UnixStream as Blocking;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use adam_contract::command::v1alpha1::{Output, Signal, Start, StartEnd};
use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome, Secret};
use adam_contract::plugin::v1alpha1::action_report::Report;
use adam_contract::plugin::v1alpha1::{
    Act, AskOpen, CancelSending, CoreToPlugin, Envelope, EraseActions, FollowOutput, ForgetActions,
    Halt, HaltDone, HaltToCore, HaltToPlugin, OpenSending, Ping, PluginToCore, RegisterUnit,
    Release, UnitRegistered, UnitTakenOut, Welcome, core_to_plugin, halt_to_core, halt_to_plugin,
    open_answer::Answer, plugin_to_core,
};
use adam_mica::command::MAX_OUTPUT_BYTES;
use adam_sdk::channel::{Receiver, Sender, channel};
use adam_sdk::start::Inherited;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Either, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use prost::Message as _;
use prost_types::{Struct, Value, value::Kind};
use scratch::Scratch;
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
/// Its refusal for a time, and for too much.
const FORBIDDEN: u8 = 4;
const TOO_MANY: u8 = 5;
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

/// What the node does with an `exec` whose script holds a text, in place of running it.
#[derive(Clone)]
enum Instead {
    /// No answer until the rule is gone, then what it would have done.
    Held,
    /// This on standard output, and the end.
    Said(String),
    /// Standard output that never ends and has no line in it.
    Endless,
    /// The same as ever, this much later.
    Later(Duration),
    /// A gateway's refusal in place of an answer: the `exec` is lost.
    Lost,
}

/// Words that only one of the connection's scripts holds.
const CHECK: &str = "refuses a computer";
const START: &str = "A script's `pkill -f`";
const ASK: &str = "what became of a sending";
const STOP: &str = "# stop <cancel|halt>";
const FOLLOW: &str = "follows several commands";
const SIGNAL: &str = "# signal <state folder>";
const ERASE: &str = "# erase <state folder>";

/// What is done instead for which script, and the scripts that came.
type Ruling = (Vec<(&'static str, Instead)>, Vec<String>);

/// The rules of the `exec`s, and the scripts that came.
#[derive(Clone, Default)]
struct Rules(Arc<Mutex<Ruling>>);

impl Rules {
    fn set(&self, word: &'static str, instead: Instead) {
        self.lock().0.push((word, instead));
    }

    fn drop_of(&self, word: &str) {
        self.lock().0.retain(|(known, _)| *known != word);
    }

    fn lock(&self) -> MutexGuard<'_, Ruling> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn of(&self, script: &str) -> Option<Instead> {
        let rules = self.lock();
        let rule = rules.0.iter().find(|(word, _)| script.contains(word));
        rule.map(|(_, instead)| instead.clone())
    }

    /// How many `exec`s came whose script holds `word`.
    fn came(&self, word: &str) -> usize {
        self.lock().1.iter().filter(|s| s.contains(word)).count()
    }
}

/// An `exec`'s answer of one output, whose end the node makes up.
fn said(output: String) -> Response<fake_node::Pieces> {
    let (send, receive) = mpsc::channel(2);
    let data = STANDARD.encode(output);
    let out = serde_json::json!({"stream": "stdout", "data": data});
    let _ = send.try_send(Bytes::from(format!("{out}\n")));
    let _ = send.try_send(Bytes::from("{\"exit\":{\"code\":0}}\n"));
    Response::new(fake_node::Pieces(receive))
}

fn endless() -> Response<fake_node::Pieces> {
    let (send, receive) = mpsc::channel(2);
    tokio::spawn(async move {
        let data = STANDARD.encode([b'a'; 3000]);
        let line = serde_json::json!({"stream": "stdout", "data": data});
        let line = Bytes::from(format!("{line}\n"));
        while send.send(line.clone()).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    });
    Response::new(fake_node::Pieces(receive))
}

fn lost() -> Response<fake_node::Pieces> {
    let (send, receive) = mpsc::channel(1);
    let _ = send.try_send(Bytes::from("the destination did not answer\n"));
    let mut response = Response::new(fake_node::Pieces(receive));
    *response.status_mut() = hyper::StatusCode::BAD_GATEWAY;
    response
}

/// An `exec` or a file call, by the rules.
async fn ruled(
    folder: PathBuf,
    execs: fake_node::Execs,
    rules: Rules,
    request: Request<Incoming>,
) -> Result<Response<fake_node::Pieces>, hyper::Error> {
    let exec = request.uri().path().ends_with("/exec");
    let (head, body) = request.into_parts();
    let body = body.collect().await?.to_bytes();
    if exec {
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let script = request["command"][2]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        rules.lock().1.push(script.clone());
        loop {
            match rules.of(&script) {
                Some(Instead::Lost) => return Ok(lost()),
                Some(Instead::Held) => tokio::time::sleep(Duration::from_millis(20)).await,
                Some(Instead::Said(output)) => return Ok(said(output)),
                Some(Instead::Endless) => return Ok(endless()),
                Some(Instead::Later(wait)) => {
                    tokio::time::sleep(wait).await;
                    break;
                }
                None => break,
            }
        }
    }
    let request = Request::from_parts(head, Full::new(body));
    Ok(fake_node::serve(folder, execs, request)
        .await
        .unwrap_or_else(|never| match never {}))
}

/// The computer of one folder, for as many plugins as ask.
#[derive(Clone)]
struct Node {
    url: String,
    switch: Switch,
    rules: Rules,
}

async fn node(folder: &Path) -> Made<Node> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let switch = Switch::default();
    let rules = Rules::default();
    let (folder, turned, ruling) = (folder.to_owned(), switch.clone(), rules.clone());
    let execs = fake_node::Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, switch, execs) = (folder.clone(), turned.clone(), execs.clone());
            tokio::spawn(serve(stream, folder, switch, execs, ruling.clone()));
        }
    });
    Ok(Node { url, switch, rules })
}

async fn serve(
    stream: tokio::net::TcpStream,
    folder: PathBuf,
    switch: Switch,
    execs: fake_node::Execs,
    rules: Rules,
) {
    if switch.get() == DOWN {
        return;
    }
    let turned = switch.clone();
    let service = service_fn(move |request: Request<Incoming>| {
        let (folder, switch, execs) = (folder.clone(), turned.clone(), execs.clone());
        let rules = rules.clone();
        async move {
            let wanted = std::fs::read_to_string(folder.join("wanted")).unwrap_or_default();
            let bearer = request.headers().get("authorization");
            let bearer = bearer.and_then(|b| b.to_str().ok()).unwrap_or_default();
            Ok::<_, hyper::Error>(match switch.get() {
                BAD_GATEWAY => refusal(502, "text/plain", "the destination did not answer\n"),
                FORBIDDEN => refusal(403, "text/plain", "not now\n"),
                TOO_MANY => refusal(429, "text/plain", "slow down\n"),
                NEW_TOKEN if bearer != format!("Bearer {wanted}") => refusal(
                    401,
                    "application/problem+json",
                    r#"{"type":"tag:x/unauthenticated","detail":"no credential"}"#,
                ),
                _ => ruled(folder, execs, rules, request)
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
    out: Arc<tokio::sync::Mutex<Sender<CoreToPlugin>>>,
    from: mpsc::UnboundedReceiver<FromPlugin>,
    halt_out: Sender<HaltToPlugin>,
    halt_from: Receiver<HaltToCore>,
    plugin: tokio::task::JoinHandle<()>,
    pings: tokio::task::JoinHandle<()>,
    epoch: u64,
}

impl Drop for Core {
    fn drop(&mut self) {
        self.plugin.abort();
        self.pings.abort();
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
    let out = Arc::new(tokio::sync::Mutex::new(out));
    let mut core = Core {
        out: Arc::clone(&out),
        from,
        halt_out,
        halt_from,
        plugin,
        pings: tokio::spawn(pings(out)),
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

/// Pings as the core does, whatever the test waits for: a plugin that gets none for 8 s takes the core
/// as lost and ends.
async fn pings(out: Arc<tokio::sync::Mutex<Sender<CoreToPlugin>>>) {
    let ping = CoreToPlugin {
        message: Some(ToPlugin::Ping(Ping {
            number: 1,
            now_ns: 1000,
        })),
    };
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        if out.lock().await.send(&ping).await.is_err() {
            return;
        }
    }
}

impl Core {
    async fn say(&mut self, message: ToPlugin) -> Test {
        let message = Some(message);
        Ok(self
            .out
            .lock()
            .await
            .send(&CoreToPlugin { message })
            .await?)
    }

    /// The next message but a pong, within 20 s.
    async fn hear(&mut self) -> Made<FromPlugin> {
        let next = async {
            loop {
                match self.from.recv().await {
                    Some(FromPlugin::Pong(_)) => {}
                    Some(message) => return Ok(message),
                    None => return Err("the plugin ended".into()),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), next)
            .await
            .map_err(|_| "nothing was heard")?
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
            slot_readers: 1,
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
        self.act(key, "start", start.encode_to_vec()).await
    }

    /// Any action on the commands.
    async fn act(&mut self, key: &str, r#type: &str, arguments: Vec<u8>) -> Test {
        let content = ActionContent {
            device: "mica.command".into(),
            r#type: r#type.into(),
            arguments: arguments.into(),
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

    /// Waits for the `HaltDone` of the latest epoch. A closed socket is no answer.
    async fn halt_done(&mut self) -> Made<HaltDone> {
        let said =
            tokio::time::timeout(Duration::from_secs(10), self.halt_from.receive()).await??;
        match said.and_then(|said| said.message) {
            Some(halt_to_core::Message::HaltDone(done)) if done.epoch == self.epoch => Ok(done),
            other => Err(format!("no HaltDone: {other:?}").into()),
        }
    }

    /// Says that the holder of the devices is gone, and waits for the answer.
    async fn release(&mut self) -> Test {
        self.epoch += 1;
        let release = halt_to_plugin::Message::Release(Release {
            device_numbers: vec![7, 8],
            epoch: self.epoch,
            handed_over: false,
        });
        self.halt_out
            .send(&HaltToPlugin {
                message: Some(release),
            })
            .await?;
        self.halt_done().await?;
        Ok(())
    }

    /// Halts, and gives how long `HaltDone` took and the commands that it names.
    async fn halt(&mut self) -> Made<(Duration, Vec<String>)> {
        self.epoch += 1;
        let halt = halt_to_plugin::Message::Halt(Halt { epoch: self.epoch });
        let started = Instant::now();
        self.halt_out
            .send(&HaltToPlugin {
                message: Some(halt),
            })
            .await?;
        let done = self.halt_done().await?;
        let named = done.unconfirmed.into_iter().map(|stop| stop.repeat_key);
        Ok((started.elapsed(), named.collect()))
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
    keep: Scratch,
    node: Node,
}

impl Computer {
    async fn new() -> Made<Self> {
        // On a disk: the connection refuses a state folder in memory.
        let keep = Scratch::new()?;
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
    let (done, named) = core.halt().await?;
    let (_, halted) = core.ended("a-2").await?;

    assert_eq!(cancelled.reason(), EndReason::Cancel);
    assert!(done < Duration::from_secs(3), "{done:?}");
    assert_eq!(halted.reason(), EndReason::Halt);
    assert!(!named.contains(&"a-1".to_owned()), "{named:?}");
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

    let (done, named) = core.halt().await?;
    let mut halted = 0;
    while halted < keys.len() {
        if let FromPlugin::ActionReport(report) = core.hear().await?
            && let Some(Report::Ended(end)) = report.report
        {
            assert_eq!(end.reason(), EndReason::Halt);
            halted += 1;
        }
    }

    assert!(done < Duration::from_secs(3), "{done:?}");
    assert!(named.iter().all(|key| keys.contains(key)), "{named:?}");
    Ok(())
}

#[tokio::test]
async fn a_gateways_refusal_is_a_loss_and_the_output_goes_on_after_it() -> Test {
    for refusal in [BAD_GATEWAY, FORBIDDEN, TOO_MANY] {
        a_refusal_is_a_loss(refusal).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_start_that_is_refused_is_a_loss_and_not_an_end() -> Test {
    for refusal in [BAD_GATEWAY, FORBIDDEN, TOO_MANY] {
        let computer = Computer::new().await?;
        let mut core = computer.core().await?;
        core.registered(Vec::new()).await?;

        computer.node.switch.set(refusal);
        core.start("a-1", "echo hi").await?;
        core.reach(false).await?;
        computer.node.switch.set(OK);
        core.reach(true).await?;
        let report = loop {
            if let FromPlugin::ActionReport(report) = core.hear().await? {
                break report.report;
            }
        };

        assert!(matches!(report, Some(Report::NotStarted(_))), "{report:?}");
    }
    Ok(())
}

async fn a_refusal_is_a_loss(refused: u8) -> Test {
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
    computer.node.switch.set(refused);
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

    let (done, named) = core.halt().await?;
    computer.node.switch.set(OK);
    core.reach(true).await?;
    core.start("a-2", "sleep 3; echo ok").await?;
    let (output, end) = core.ended("a-2").await?;

    assert!(done < Duration::from_secs(1), "{done:?}");
    assert_eq!(named, ["a-1"]);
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

/// Writes a status that is none into the folder of the command that runs it.
const BAD_STATUS: &str = "echo 'exit x 0 0 -' >.adam/commands/a-1.1/status; sleep 30";
/// Puts a folder where its output is.
const BAD_OUTPUT: &str = "rm .adam/commands/a-1.1/out; mkdir .adam/commands/a-1.1/out; sleep 30";

/// Gives each end that comes, with the output before it, until all of `keys` have theirs.
async fn ends(core: &mut Core, keys: &[&str]) -> Made<BTreeMap<String, (Vec<u8>, End)>> {
    let mut output: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut ended = BTreeMap::new();
    let until = Instant::now() + Duration::from_secs(20);
    while !keys.iter().all(|key| ended.contains_key(*key)) {
        if Instant::now() > until {
            return Err(format!("only {:?} ended", ended.keys()).into());
        }
        let FromPlugin::ActionReport(report) = core.hear().await? else {
            continue;
        };
        match report.report {
            Some(Report::Output(piece)) => {
                let data = Output::decode(piece.data)?.data;
                output
                    .entry(report.repeat_key)
                    .or_default()
                    .extend_from_slice(&data);
            }
            Some(Report::Ended(end)) => {
                let said = output.remove(&report.repeat_key).unwrap_or_default();
                ended.insert(report.repeat_key, (said, end));
            }
            _ => {}
        }
    }
    Ok(ended)
}

#[tokio::test]
async fn a_command_that_cannot_be_read_ends_alone() -> Test {
    for script in [BAD_STATUS, BAD_OUTPUT] {
        let computer = Computer::new().await?;
        let mut core = computer.core().await?;
        core.registered(Vec::new()).await?;
        core.start("a-1", script).await?;
        core.runs("a-1").await?;
        core.start("b-1", "sleep 2; echo on").await?;

        let ended = ends(&mut core, &["a-1", "b-1"]).await?;

        assert_eq!(ended["a-1"].1.outcome(), Outcome::Uncertain, "{script}");
        let (output, end) = &ended["b-1"];
        assert_eq!((&output[..], end.outcome()), (&b"on\n"[..], Outcome::Done));
    }
    Ok(())
}

#[tokio::test]
async fn a_follow_that_is_never_a_line_is_given_up() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    computer.node.rules.set(FOLLOW, Instead::Endless);

    core.start("a-1", "sleep 30").await?;
    let ended = ends(&mut core, &["a-1"]).await?;

    assert_eq!(ended["a-1"].1.outcome(), Outcome::Uncertain);
    assert!(computer.node.rules.came(FOLLOW) >= 5);
    Ok(())
}

#[tokio::test]
async fn an_answer_far_too_long_is_an_end_the_core_gets() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    let long = "a".repeat(18_000_000);
    computer.node.rules.set(START, Instead::Said(long.clone()));
    computer.node.rules.set(ASK, Instead::Said(long));

    core.start("a-1", "true").await?;
    let ended = ends(&mut core, &["a-1"]).await?;

    let end = &ended["a-1"].1;
    assert_eq!(end.outcome(), Outcome::Uncertain);
    assert!(end.message.len() < 1000, "{}", end.message.len());
    Ok(())
}

#[tokio::test]
async fn an_output_made_longer_than_the_most_is_sent_up_to_the_most() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;

    core.start(
        "a-1",
        "truncate -s 60000000 .adam/commands/a-1.1/out; sleep 3",
    )
    .await?;
    let ended = ends(&mut core, &["a-1"]).await?;

    let (output, end) = &ended["a-1"];
    assert_eq!(end.outcome(), Outcome::Done);
    assert!(output.len() as u64 <= MAX_OUTPUT_BYTES, "{}", output.len());
    let detail = StartEnd::decode(end.detail.clone())?;
    assert_eq!(detail.output_bytes, MAX_OUTPUT_BYTES);
    Ok(())
}

/// Whether the process whose number is in the file runs, a moment from now at the latest.
async fn gone(computer: &Computer, file: &str) -> Made<bool> {
    let number = std::fs::read_to_string(computer.folder().join(file))?;
    let stat = format!("/proc/{}/stat", number.trim());
    for _ in 0..150 {
        match std::fs::read_to_string(&stat) {
            Ok(stat) if !stat.contains(") Z ") => {}
            _ => return Ok(true),
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(false)
}

#[tokio::test]
async fn a_halt_reaches_a_command_that_ended_uncertain_and_runs_on() -> Test {
    for restarted in [false, true] {
        let computer = Computer::new().await?;
        let mut core = computer.core().await?;
        core.registered(Vec::new()).await?;
        core.start("a-1", "echo $$ >shell; sleep 60").await?;
        core.runs("a-1").await?;
        computer.made("shell").await?;
        let supervisor =
            std::fs::read_to_string(computer.folder().join(".adam/commands/a-1.1/supervisor"))?;
        std::process::Command::new("kill")
            .args(["-9", supervisor.split(' ').next().unwrap_or_default()])
            .status()?;
        let ended = ends(&mut core, &["a-1"]).await?;
        assert_eq!(ended["a-1"].1.outcome(), Outcome::Uncertain);
        if restarted {
            drop(core);
            core = computer.core().await?;
            core.registered(vec![open("a-1")]).await?;
            while !matches!(core.hear().await?, FromPlugin::OpenAnswer(_)) {}
        }

        let (_, named) = core.halt().await?;

        assert_eq!(named, ["a-1"], "restarted: {restarted}");
        assert!(gone(&computer, "shell").await?, "restarted: {restarted}");
        let (_, named) = core.halt().await?;
        assert_eq!(named, Vec::<String>::new(), "restarted: {restarted}");
    }
    Ok(())
}

#[tokio::test]
async fn a_halt_names_a_signal_that_has_begun_until_the_core_lets_go_of_it() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    computer.node.rules.set(SIGNAL, Instead::Held);
    for (key, start_key) in [("s-1", "a-1"), ("s-2", "a-2")] {
        let signal = Signal {
            start_key: start_key.into(),
            signal: "TERM".into(),
        };
        core.act(key, "signal", signal.encode_to_vec()).await?;
    }
    while computer.node.rules.came(SIGNAL) < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let (_, both) = core.halt().await?;
    core.say(ToPlugin::ForgetActions(ForgetActions {
        unit: "mica".into(),
        repeat_keys: vec!["s-1".into()],
    }))
    .await?;
    while !matches!(core.hear().await?, FromPlugin::ActionsForgotten(_)) {}
    let (_, one) = core.halt().await?;
    computer.node.rules.drop_of(SIGNAL);
    ends(&mut core, &["s-2"]).await?;
    let (_, none) = core.halt().await?;

    assert_eq!(both, ["s-1", "s-2"]);
    assert_eq!(one, ["s-2"]);
    assert_eq!(none, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_halt_that_the_computer_cannot_take_is_answered_with_the_commands() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "sleep 60").await?;
    core.runs("a-1").await?;
    computer.node.rules.set(STOP, Instead::Endless);

    let (took, named) = core.halt().await?;

    assert_eq!(named, ["a-1"]);
    assert!(took < Duration::from_secs(3), "{took:?}");
    computer.node.rules.drop_of(STOP);
    core.halt().await?;
    let (_, end) = core.ended("a-1").await?;
    assert_eq!(end.reason(), EndReason::Halt);
    Ok(())
}

#[tokio::test]
async fn a_halt_goes_out_while_every_place_of_a_short_exec_is_taken() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    computer.node.rules.set(START, Instead::Held);
    for n in 0..40 {
        core.start(&format!("a-{n}"), "true").await?;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let held = computer.node.rules.came(START);

    core.halt().await?;

    assert_eq!(held, 8);
    assert_eq!(computer.node.rules.came(STOP), 1);
    Ok(())
}

#[tokio::test]
async fn a_release_keeps_what_has_not_started_from_starting_and_leaves_what_runs() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "until [ -e go ]; do sleep 0.1; done; echo on")
        .await?;
    core.runs("a-1").await?;
    computer.node.rules.set(START, Instead::Held);
    core.start("a-2", "echo x >ran").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    core.release().await?;
    computer.node.rules.drop_of(START);
    std::fs::write(computer.folder().join("go"), "")?;

    let mut not_started = false;
    let mut output = None;
    while !not_started || output.is_none() {
        if let FromPlugin::ActionReport(report) = core.hear().await? {
            match (report.repeat_key.as_str(), report.report) {
                ("a-2", Some(Report::NotStarted(_))) => not_started = true,
                ("a-1", Some(Report::Ended(end))) => output = Some(end.outcome()),
                _ => {}
            }
        }
    }
    assert_eq!(output, Some(Outcome::Done));
    assert!(!computer.folder().join("ran").exists());
    Ok(())
}

#[tokio::test]
async fn a_command_halted_before_its_start_mark_is_cancelled() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    computer.node.rules.set(START, Instead::Held);
    core.start("a-1", "echo x >ran").await?;
    tokio::time::sleep(Duration::from_millis(300)).await;

    core.halt().await?;
    computer.node.rules.drop_of(START);
    let ended = ends(&mut core, &["a-1"]).await?;

    let end = &ended["a-1"].1;
    assert_eq!(
        (end.outcome(), end.reason()),
        (Outcome::Cancelled, EndReason::Halt)
    );
    assert!(!computer.folder().join("ran").exists());
    Ok(())
}

#[tokio::test]
async fn what_became_of_a_lost_start_is_told_after_the_word_that_the_computer_is_back() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    // The start's answer is none, and the look that follows the loss takes its time.
    computer.node.rules.set(START, Instead::Lost);
    computer
        .node
        .rules
        .set(CHECK, Instead::Later(Duration::from_millis(500)));

    core.start("a-1", "true").await?;
    let mut back = false;
    loop {
        match core.hear().await? {
            FromPlugin::UnitReach(reach) => back = reach.reachable,
            FromPlugin::ActionReport(report) => {
                assert!(back, "{report:?}");
                return Ok(());
            }
            _ => {}
        }
    }
}

fn erase(key_prefix: &str) -> ToPlugin {
    ToPlugin::EraseActions(EraseActions {
        unit: "mica".into(),
        key_prefix: key_prefix.into(),
    })
}

/// What the plugin says up to the word that `key_prefix` is erased, but for what is said of `but`.
async fn until_erased(core: &mut Core, key_prefix: &str, but: &str) -> Made<Vec<FromPlugin>> {
    let mut before = Vec::new();
    loop {
        match core.hear().await? {
            FromPlugin::ActionsErased(erased) => {
                assert_eq!((&*erased.unit, &*erased.key_prefix), ("mica", key_prefix));
                return Ok(before);
            }
            FromPlugin::ActionReport(report) if report.repeat_key == but => {}
            other => before.push(other),
        }
    }
}

#[tokio::test]
async fn nothing_is_said_of_a_forgotten_conversation_and_a_halt_names_it_until_it_is_erased() -> Test
{
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    for key in ["old-1", "new-1"] {
        core.start(key, "trap '' TERM; while echo; do sleep 0.05; done")
            .await?;
        core.runs(key).await?;
    }
    computer.node.rules.set(ERASE, Instead::Held);
    computer.node.rules.set(STOP, Instead::Held);

    let followed = computer.node.rules.came(FOLLOW);
    core.say(erase("old-")).await?;
    // The other is followed anew, by itself.
    while computer.node.rules.came(ERASE) == 0 || computer.node.rules.came(FOLLOW) == followed {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (_, named) = core.halt().await?;
    // What was on its way when the plugin heard of it.
    while core.from.try_recv().is_ok() {}
    computer.node.rules.drop_of(ERASE);
    let before = until_erased(&mut core, "old-", "new-1").await?;
    let (_, then) = core.halt().await?;

    assert_eq!(named, ["new-1", "old-1"]);
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(then, ["new-1"]);
    assert!(!computer.folder().join(".adam/commands/old-1.1").exists());
    computer.node.rules.drop_of(STOP);
    Ok(())
}

#[tokio::test]
async fn a_conversation_is_erased_once_its_files_are_done_and_the_computer_answers() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    computer.node.rules.set(SIGNAL, Instead::Held);
    let signal = Signal {
        start_key: "old-1".into(),
        signal: "TERM".into(),
    };
    core.act("old-2", "signal", signal.encode_to_vec()).await?;
    while computer.node.rules.came(SIGNAL) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    core.say(erase("old-")).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(computer.node.rules.came(ERASE), 0);
    computer.node.rules.set(ERASE, Instead::Lost);
    computer.node.rules.drop_of(SIGNAL);
    core.reach(false).await?;
    computer.node.rules.drop_of(ERASE);

    until_erased(&mut core, "old-", "").await?;
    Ok(())
}

#[tokio::test]
async fn ends_that_the_core_lets_go_of_are_answered_as_forgotten() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "true").await?;
    core.ended("a-1").await?;

    core.say(ToPlugin::ForgetActions(ForgetActions {
        unit: "mica".into(),
        repeat_keys: vec!["a-1".into()],
    }))
    .await?;

    loop {
        if let FromPlugin::ActionsForgotten(forgotten) = core.hear().await? {
            assert_eq!(forgotten.repeat_keys, ["a-1"]);
            return Ok(());
        }
    }
}

/// Whether the process whose number the command wrote into `file` runs.
fn runs_now(computer: &Computer, file: &str) -> bool {
    let number = std::fs::read_to_string(computer.folder().join(file)).unwrap_or_default();
    std::fs::read_to_string(format!("/proc/{}/stat", number.trim()))
        .is_ok_and(|stat| !stat.contains(") Z "))
}

/// Waits until that process is gone.
async fn stopped(computer: &Computer, file: &str) -> Test {
    let until = Instant::now() + Duration::from_secs(5);
    while runs_now(computer, file) {
        if Instant::now() > until {
            return Err(format!("{file} still runs").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

fn cancel(key: &str) -> ToPlugin {
    ToPlugin::CancelSending(CancelSending {
        unit: "mica".into(),
        repeat_key: key.into(),
        sending: 1,
        halt: false,
    })
}

fn follow_output(key: &str) -> ToPlugin {
    ToPlugin::FollowOutput(FollowOutput {
        unit: "mica".into(),
        repeat_key: key.into(),
        sending: 1,
        from_offset: 0,
    })
}

async fn a_halt_stops_beside(first: &str) -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("b-1", "echo $$ >b; sleep 60").await?;
    core.runs("b-1").await?;
    computer.made("b").await?;
    core.start("a-1", &format!("{first}; echo $$ >a; sleep 60"))
        .await?;
    computer.made("a").await?;

    core.halt().await?;

    stopped(&computer, "a").await?;
    stopped(&computer, "b").await
}

#[tokio::test]
async fn a_pipe_for_a_stop_holds_up_no_halt() -> Test {
    a_halt_stops_beside("mkfifo .adam/commands/a-1.1/stop").await
}

#[tokio::test]
async fn a_status_that_a_command_wrote_itself_does_not_end_it() -> Test {
    a_halt_stops_beside("echo 'exit x 0 0 -' >.adam/commands/a-1.1/status").await
}

#[tokio::test]
async fn cancels_that_meet_pipes_hold_up_no_later_cancel() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    for n in 0..3 {
        let script = format!("mkfifo .adam/commands/a-{n}.1/stop; echo $$ >a{n}; sleep 60");
        core.start(&format!("a-{n}"), &script).await?;
        core.runs(&format!("a-{n}")).await?;
        computer.made(&format!("a{n}")).await?;
    }
    core.start("b-1", "echo $$ >b; sleep 60").await?;
    core.runs("b-1").await?;
    computer.made("b").await?;

    for n in 0..3 {
        core.say(cancel(&format!("a-{n}"))).await?;
    }
    core.say(cancel("b-1")).await?;

    stopped(&computer, "b").await?;
    for file in ["a0", "a1", "a2"] {
        stopped(&computer, file).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_pipe_for_the_output_of_an_ended_command_holds_up_no_other() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo hello").await?;
    core.ended("a-1").await?;
    core.start(
        "b-1",
        "echo one; until [ -e go ]; do sleep 0.1; done; echo two",
    )
    .await?;
    core.runs("b-1").await?;
    let out = computer.folder().join(".adam/commands/a-1.1/out");
    std::fs::remove_file(&out)?;
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&out)
            .status()?
            .success()
    );

    core.say(follow_output("a-1")).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(computer.folder().join("go"), "")?;

    tokio::time::timeout(Duration::from_secs(8), core.ended("b-1")).await??;
    Ok(())
}

#[tokio::test]
async fn a_question_without_an_answer_holds_up_no_other_command() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo hello").await?;
    core.ended("a-1").await?;
    core.start("b-1", "until [ -e go ]; do sleep 0.1; done")
        .await?;
    core.runs("b-1").await?;

    computer.node.rules.set(ASK, Instead::Held);
    core.say(follow_output("a-1")).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(computer.folder().join("go"), "")?;

    tokio::time::timeout(Duration::from_secs(8), core.ended("b-1")).await??;
    Ok(())
}

const KINDS: [&str; 5] = [
    "true",
    "mkfifo \"$f\"",
    "mkdir \"$f\"",
    "ln -s /dev/zero \"$f\"",
    "truncate -s 200000000 \"$f\"",
];

/// One command removes one file, or puts each kind of thing in its place; the commands beside it
/// are cancelled, halted and end in time all the same. Without the mark or the state folder no end
/// is told.
async fn whatever_stands_for(file: &str) -> Test {
    for kind in KINDS {
        stands_for(file, kind)
            .await
            .map_err(|error| format!("{file}, {kind}: {error}"))?;
    }
    Ok(())
}

async fn stands_for(file: &str, kind: &str) -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    let ends = "echo $$ >b; until [ -e go ]; do sleep 0.1; done";
    for (key, script) in [("b-1", ends), ("c-1", "echo $$ >c; sleep 60")] {
        core.start(key, script).await?;
        core.runs(key).await?;
    }
    core.start("d-1", "echo $$ >d; sleep 60").await?;
    core.runs("d-1").await?;
    for name in ["b", "c", "d"] {
        computer.made(name).await?;
    }
    let path = match file {
        "mark" => ".adam/mark".to_owned(),
        "state" => ".adam".to_owned(),
        "writes" => ".adam/writes/a-1".to_owned(),
        file => format!(".adam/commands/a-1.1/{file}"),
    };
    let script =
        format!("f={path}; mkdir -p \"${{f%/*}}\"; rm -rf \"$f\"; {kind}; echo $$ >a; sleep 60");
    core.start("a-1", &script).await?;
    computer.made("a").await?;
    core.say(follow_output("a-1")).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Without them the end of no command can be told.
    let untold = ["mark", "state"].contains(&file);
    if !untold {
        std::fs::write(computer.folder().join("go"), "")?;
        tokio::time::timeout(Duration::from_secs(8), core.ended("b-1")).await??;
    }
    core.say(cancel("c-1")).await?;
    stopped(&computer, "c").await?;
    tokio::time::timeout(Duration::from_secs(3), core.halt()).await??;
    for name in ["a", "b", "d"] {
        stopped(&computer, name).await?;
    }
    Ok(())
}

#[tokio::test]
async fn whatever_stands_for_a_stop_holds_up_no_other_command() -> Test {
    whatever_stands_for("stop").await
}

#[tokio::test]
async fn whatever_stands_for_a_status_holds_up_no_other_command() -> Test {
    whatever_stands_for("status").await
}

#[tokio::test]
async fn whatever_stands_for_a_pgid_holds_up_no_other_command() -> Test {
    whatever_stands_for("pgid").await
}

#[tokio::test]
async fn whatever_stands_for_a_output_holds_up_no_other_command() -> Test {
    whatever_stands_for("out").await
}

#[tokio::test]
async fn whatever_stands_for_a_mark_holds_up_no_other_command() -> Test {
    whatever_stands_for("mark").await
}

#[tokio::test]
async fn whatever_stands_for_a_note_of_a_write_holds_up_no_other_command() -> Test {
    whatever_stands_for("writes").await
}

#[tokio::test]
async fn whatever_stands_for_a_supervisors_number_holds_up_no_other_command() -> Test {
    whatever_stands_for("supervisor").await
}

#[tokio::test]
async fn whatever_stands_for_a_start_mark_holds_up_no_other_command() -> Test {
    whatever_stands_for("start").await
}

#[tokio::test]
async fn whatever_stands_for_the_state_folder_holds_up_no_other_command() -> Test {
    whatever_stands_for("state").await
}

#[tokio::test]
async fn a_command_that_removes_the_state_folder_holds_up_no_halt() -> Test {
    a_halt_stops_beside("rm -rf .adam").await?;
    a_halt_stops_beside("git init -q . && git clean -fdxq -e a -e b -e token").await
}

#[tokio::test]
async fn a_command_that_takes_back_its_start_mark_is_still_halted() -> Test {
    a_halt_stops_beside("ln -sfT connection .adam/commands/a-1.1/start").await
}

#[tokio::test]
async fn a_halt_that_cannot_signal_a_command_is_still_answered() -> Test {
    for removed in [false, true] {
        let computer = Computer::new().await?;
        if removed {
            let mut first = computer.core().await?;
            first.registered(Vec::new()).await?;
            first.start("a-1", "echo $$ >a; sleep 60").await?;
            first.runs("a-1").await?;
            computer.made("a").await?;
            drop(first);
            std::fs::remove_dir_all(computer.folder().join(".adam"))?;
        }
        let mut core = computer.core().await?;
        core.registered(vec![open("a-1")]).await?;
        while !matches!(core.hear().await?, FromPlugin::OpenAnswer(_)) {}
        core.start("b-1", "echo $$ >b; sleep 60").await?;
        core.runs("b-1").await?;
        computer.made("b").await?;

        core.halt()
            .await
            .map_err(|error| format!("removed {removed}: {error}"))?;

        stopped(&computer, "b").await?;
        if removed {
            assert!(runs_now(&computer, "a"));
            let number = std::fs::read_to_string(computer.folder().join("a"))?;
            let group = format!("-{}", number.trim());
            let mut kill = std::process::Command::new("kill");
            drop(kill.args(["-9", "--", &group]).output());
        }
    }
    Ok(())
}

#[tokio::test]
async fn what_an_ended_command_left_is_stopped_by_a_halt_and_left_by_a_cancel() -> Test {
    for how in ["cancel", "halt", "forget and halt"] {
        let computer = Computer::new().await?;
        let mut core = computer.core().await?;
        core.registered(Vec::new()).await?;
        core.start("a-1", "sleep 60 >/dev/null 2>&1 & echo $! >left")
            .await?;
        core.ended("a-1").await?;
        match how {
            "cancel" => core.say(cancel("a-1")).await?,
            "forget and halt" => {
                core.say(ToPlugin::ForgetActions(ForgetActions {
                    unit: "mica".into(),
                    repeat_keys: vec!["a-1".into()],
                }))
                .await?;
                while !matches!(core.hear().await?, FromPlugin::ActionsForgotten(_)) {}
            }
            _ => {}
        }

        if how == "cancel" {
            tokio::time::sleep(Duration::from_secs(1)).await;
            assert!(runs_now(&computer, "left"), "{how}");
            let number = std::fs::read_to_string(computer.folder().join("left"))?;
            let mut kill = std::process::Command::new("kill");
            drop(kill.args(["-9", number.trim()]).output());
        } else {
            core.halt().await?;
            stopped(&computer, "left")
                .await
                .map_err(|error| format!("{how}: {error}"))?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_supervisor_that_ended_and_was_not_collected_leaves_an_uncertain_command() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo $$ >shell; sleep 60").await?;
    core.runs("a-1").await?;
    computer.made("shell").await?;
    let file = computer.folder().join(".adam/commands/a-1.1/supervisor");
    let supervisor = std::fs::read_to_string(&file)?;
    // A process that has ended and that this test does not wait for, as a computer has it whose
    // first process collects nothing. The file names it instead of the supervisor.
    let mut ended = std::process::Command::new("true").spawn()?;
    let stat = format!("/proc/{}/stat", ended.id());
    let fields = loop {
        let stat = std::fs::read_to_string(&stat)?;
        let after = stat.rsplit(") ").next().unwrap_or_default().to_owned();
        if after.starts_with('Z') {
            break after;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };
    let started = fields.split(' ').nth(19).unwrap_or_default();
    let boot = supervisor.split_whitespace().nth(2).unwrap_or_default();
    let next = file.with_extension("new");
    std::fs::write(&next, format!("{} {started} {boot}\n", ended.id()))?;
    std::fs::rename(&next, &file)?;
    std::process::Command::new("kill")
        .args(["-9", supervisor.split(' ').next().unwrap_or_default()])
        .status()?;

    let end = tokio::time::timeout(Duration::from_secs(30), core.ended("a-1")).await??;

    assert_eq!(end.1.outcome(), Outcome::Uncertain);
    core.halt().await?;
    ended.wait()?;
    Ok(())
}
