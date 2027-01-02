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
use std::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use adam_link::word::Word as W;
use adam_link::{self as link, Word, report};
use adam_mica_link::command::MAX_OUTPUT_BYTES;
use adam_sdk::given::{Part, Value};
use adam_sdk::kinds::messages::command::{Signal, Start, StartEnd, action};
use adam_sdk::link::Link;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Either, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use prost::Message as _;
use scratch::Scratch;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::mpsc;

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

/// The core's numbers of the two devices, which the part gives them.
const COMMAND: u32 = 1;
const FILES: u32 = 2;

/// The name of an action as the part writes it: `<origin>-<number>`, both hexadecimal.
fn key(name: &str) -> Made<link::Key> {
    let (origin, number) = name.split_once('-').ok_or("no key")?;
    Ok(link::Key {
        origin: u64::from_str_radix(origin, 16)?,
        number: u64::from_str_radix(number, 16)?,
    })
}

fn name_of(key: Option<link::Key>) -> String {
    key.map_or_else(String::new, |key| {
        format!("{:x}-{:x}", key.origin, key.number)
    })
}

type Writer = Arc<tokio::sync::Mutex<OwnedWriteHalf>>;

async fn put(writer: &Writer, word: W) -> Test {
    let word = Word { word: Some(word) }.encode_to_vec();
    let mut writer = writer.lock().await;
    writer.write_u32(u32::try_from(word.len())?).await?;
    Ok(writer.write_all(&word).await?)
}

async fn take(reader: &mut OwnedReadHalf) -> Made<W> {
    let length = reader.read_u32().await?;
    let mut bytes = vec![0; usize::try_from(length)?];
    reader.read_exact(&mut bytes).await?;
    Ok(Word::decode(bytes.as_slice())?
        .word
        .ok_or("an empty word")?)
}

/// What the core keeps, and answers with by itself.
struct Kept {
    /// Which run of the core this is.
    run: AtomicU64,
    epoch: AtomicU32,
    /// The mark of the core's memory of the thing.
    mark: AtomicU64,
}

impl Kept {
    fn hello(&self) -> W {
        W::Hello(link::Hello {
            versions: vec![1],
            max_word: 1 << 20,
            lost_after_ms: 8000,
            now_us: 1000,
            run: self.run.load(Ordering::SeqCst),
            room: 1 << 20,
            can: vec![link::Addition::Flow.into(), link::Addition::Erase.into()],
            ..link::Hello::default()
        })
    }

    /// The answer a core gives to a word without being asked for one by the test.
    fn answer(&self, word: &W) -> Option<W> {
        match word {
            W::Hello(_) => Some(self.hello()),
            W::Register(register) => {
                let unit = register.unit.as_ref()?;
                Some(W::Registered(link::Registered {
                    unit: unit.number,
                    mark: self.mark.load(Ordering::SeqCst),
                    epoch: self.epoch.load(Ordering::SeqCst),
                    taken: true,
                    ..link::Registered::default()
                }))
            }
            W::Piece(piece) => Some(W::Reached(link::Reached {
                key: piece.key,
                retry: piece.retry,
                position: piece.position + u64::from(piece.count),
            })),
            _ => None,
        }
    }
}

/// The core's side of one plugin.
struct Core {
    words: Writer,
    urgent: Writer,
    from: mpsc::UnboundedReceiver<W>,
    stopped: mpsc::UnboundedReceiver<link::Stopped>,
    kept: Arc<Kept>,
    /// Where the part writes the core's mark down on the computer.
    written: PathBuf,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for Core {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Starts a plugin for the computer at `node` and answers its `Hello`.
async fn core(node: &Node, token_file: &Path, mark: u64) -> Made<Core> {
    core_of(node, token_file, mark, "computer").await
}

/// As [`core`], for the computer whose Sandbox has this name.
async fn core_of(node: &Node, token_file: &Path, mark: u64, sandbox: &str) -> Made<Core> {
    let written = token_file.with_file_name(".adam").join("core-mark");
    let (main, core_main) = Blocking::pair()?;
    let (halt, core_halt) = Blocking::pair()?;
    core_main.set_nonblocking(true)?;
    core_halt.set_nonblocking(true)?;
    let (mut incoming, out) = UnixStream::from_std(core_main)?.into_split();
    let (mut halted, urgent) = UnixStream::from_std(core_halt)?.into_split();
    let token_file = token_file.to_string_lossy();
    let settings = [
        ("url", node.url.as_str()),
        ("namespace", "test"),
        ("sandbox", sandbox),
        ("token_file", &token_file),
    ];
    let settings = settings.into_iter();
    let part = Part {
        name: "mica".to_owned(),
        settings: settings
            .map(|(name, text)| (name.to_owned(), Value::Text(text.to_owned())))
            .collect(),
        ..Part::default()
    };
    let link = Link::words(main, halt)?;
    let plugin = tokio::spawn(async move {
        if let Err(error) = adam_mica_link::plugin::run(link, &part).await {
            eprintln!("the plugin ended: {error}");
        }
    });
    let kept = Arc::new(Kept {
        run: AtomicU64::new(1),
        epoch: AtomicU32::new(1),
        mark: AtomicU64::new(mark),
    });
    let words = Arc::new(tokio::sync::Mutex::new(out));
    let (send, from) = mpsc::unbounded_channel();
    let (answering, known) = (Arc::clone(&words), Arc::clone(&kept));
    let reading = tokio::spawn(async move {
        while let Ok(word) = take(&mut incoming).await.map_err(drop) {
            if let Some(answer) = known.answer(&word)
                && put(&answering, answer).await.map_err(drop).is_err()
            {
                return;
            }
            if send.send(word).is_err() {
                return;
            }
        }
    });
    let (say, stopped) = mpsc::unbounded_channel();
    let halting = tokio::spawn(async move {
        while let Ok(word) = take(&mut halted).await.map_err(drop) {
            if let W::Stopped(stopped) = word
                && say.send(stopped).is_err()
            {
                return;
            }
        }
    });
    let alive = tokio::spawn(alive(Arc::clone(&words)));
    Ok(Core {
        words,
        urgent: Arc::new(tokio::sync::Mutex::new(urgent)),
        from,
        stopped,
        kept,
        written,
        tasks: vec![plugin, reading, halting, alive],
    })
}

/// Says that the core is alive, whatever the test waits for: a part that hears nothing takes the
/// core as lost.
async fn alive(words: Writer) {
    loop {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let word = W::Alive(link::Alive { now_us: 1000 });
        if put(&words, word).await.map_err(drop).is_err() {
            return;
        }
    }
}

impl Core {
    async fn say(&mut self, word: W) -> Test {
        put(&self.words, word).await
    }

    async fn stop_word(&mut self, epoch: u32, what: link::stop::What) -> Test {
        let stop = link::Stop {
            epoch,
            what: Some(what),
        };
        put(&self.urgent, W::Stop(stop)).await
    }

    /// The next word but a sign of life, within 20 s.
    async fn hear(&mut self) -> Made<W> {
        let next = async {
            loop {
                match self.from.recv().await {
                    Some(W::Alive(_) | W::Hello(_)) => {}
                    Some(word) => return Ok(word),
                    None => return Err("the plugin ended".into()),
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(20), next)
            .await
            .map_err(|_| "nothing was heard")?
    }

    /// The next thing said of an action or printed by one, with its name.
    async fn said(&mut self) -> Made<(String, Said)> {
        loop {
            match self.hear().await? {
                W::Report(report) => {
                    let what = report.what.ok_or("an empty report")?;
                    // It only says that the action came.
                    if matches!(what, report::What::Sent(_)) {
                        continue;
                    }
                    return Ok((name_of(report.key), Said::of(what)));
                }
                W::Piece(piece) => return Ok((name_of(piece.key), Said::Output(piece.data))),
                _ => {}
            }
        }
    }

    /// The unit as it is registered next, whole.
    async fn registered(&mut self, open: Vec<&str>) -> Made<link::Register> {
        let unit = loop {
            if let W::Register(register) = self.hear().await?
                && register.devices.iter().any(|device| device.kind.is_some())
            {
                break register;
            }
        };
        // No action starts before the core's mark is on the computer, so what a test does to the
        // computer comes after that.
        let mark = self.kept.mark.load(Ordering::SeqCst);
        if mark_of(&unit) != mark {
            let expected = format!("{:016x}", mark.swap_bytes());
            let until = Instant::now() + Duration::from_secs(10);
            while std::fs::read_to_string(&self.written).map_or(true, |m| m.trim() != expected) {
                if Instant::now() > until {
                    return Err("the core's mark is not written down".into());
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // The devices are away while it is written, and ready after.
            self.reach(true).await?;
        }
        for name in open {
            self.ask(name).await?;
        }
        Ok(unit)
    }

    async fn ask(&mut self, name: &str) -> Test {
        self.say(W::Ask(link::Ask {
            key: Some(key(name)?),
            retry: 0,
            device: COMMAND,
            from: 0,
        }))
        .await
    }

    async fn start(&mut self, name: &str, script: &str) -> Test {
        let start = Start {
            script: script.into(),
            ..Start::default()
        };
        self.act(name, action::START, start.encode_to_vec()).await
    }

    async fn signal(&mut self, name: &str, of: &str, signal: &str) -> Test {
        let of = key(of)?;
        let signal = Signal {
            origin: of.origin,
            number: of.number,
            signal: signal.into(),
        };
        self.act(name, action::SIGNAL, signal.encode_to_vec()).await
    }

    /// Any action on the commands.
    async fn act(&mut self, name: &str, action: u32, arguments: Vec<u8>) -> Test {
        self.say(W::Act(link::Act {
            device: COMMAND,
            r#type: action,
            key: Some(key(name)?),
            retry: 0,
            arguments,
            epoch: self.kept.epoch.load(Ordering::SeqCst),
            ..link::Act::default()
        }))
        .await
    }

    async fn cancel(&mut self, name: &str) -> Test {
        let one = link::StopOne {
            key: Some(key(name)?),
            retry: 0,
        };
        let epoch = self.kept.epoch.load(Ordering::SeqCst);
        self.stop_word(epoch, link::stop::What::One(one)).await
    }

    async fn forget(&mut self, name: &str) -> Test {
        let keys = vec![key(name)?];
        self.say(W::Settle(link::Settle { keys })).await
    }

    /// Waits for the whole answer to the stop of the latest epoch, and gives what it names.
    async fn stop_done(&mut self) -> Made<Vec<String>> {
        let epoch = self.kept.epoch.load(Ordering::SeqCst);
        let mut named = Vec::new();
        loop {
            let said = tokio::time::timeout(Duration::from_secs(10), self.stopped.recv()).await?;
            let said = said.ok_or("no Stopped")?;
            if said.epoch != epoch {
                continue;
            }
            named.extend(said.unsure.into_iter().map(|key| name_of(Some(key))));
            if !said.more {
                return Ok(named);
            }
        }
    }

    /// Says that the holder of the devices is gone, and waits for the answer.
    async fn release(&mut self) -> Test {
        let epoch = self.kept.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let release = link::StopRelease {
            devices: vec![COMMAND, FILES],
            handed_over: false,
        };
        self.stop_word(epoch, link::stop::What::Release(release))
            .await?;
        self.stop_done().await?;
        Ok(())
    }

    /// Halts, and gives how long the answer took and the commands that it names.
    async fn halt(&mut self) -> Made<(Duration, Vec<String>)> {
        let epoch = self.kept.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        let started = Instant::now();
        let halt = link::StopAll::default();
        self.stop_word(epoch, link::stop::What::Halt(halt)).await?;
        let named = self.stop_done().await?;
        Ok((started.elapsed(), named))
    }

    /// Reads up to the report that `name` runs.
    async fn runs(&mut self, name: &str) -> Test {
        loop {
            let (of, said) = self.said().await?;
            if of == name {
                match said {
                    Said::Running => return Ok(()),
                    Said::Output(_) => {}
                    other => return Err(format!("{name} did not run: {other:?}").into()),
                }
            }
        }
    }

    /// Reads up to the end of `name`, and gives its output and the end.
    async fn ended(&mut self, name: &str) -> Made<(String, link::Ended)> {
        let mut output = Vec::new();
        loop {
            let (of, said) = self.said().await?;
            if of != name {
                continue;
            }
            match said {
                Said::Output(data) => output.extend_from_slice(&data),
                Said::Ended(end) => return Ok((String::from_utf8(output)?, end)),
                Said::Running => {}
                Said::NotStarted => return Err(format!("{name} never started").into()),
            }
        }
    }

    /// Reads up to the word that the devices are or are not reached, and gives the output on the
    /// way.
    async fn reach(&mut self, reachable: bool) -> Made<String> {
        let state = match reachable {
            true => link::DeviceState::Ready,
            false => link::DeviceState::Away,
        };
        let mut output = Vec::new();
        loop {
            match self.hear().await? {
                W::Register(register)
                    if register
                        .devices
                        .iter()
                        .all(|device| device.kind.is_none() && device.state() == state) =>
                {
                    return Ok(String::from_utf8(output)?);
                }
                W::Report(report) => {
                    if let Some(report::What::Ended(end)) = report.what {
                        return Err(format!("an end before the reach: {end:?}").into());
                    }
                }
                W::Piece(piece) => output.extend_from_slice(&piece.data),
                _ => {}
            }
        }
    }

    /// Whether an end or a "not started" of any action is heard for `time`.
    async fn ends_within(&mut self, time: Duration) -> bool {
        let heard = async {
            loop {
                match self.said().await {
                    Ok((_, Said::Ended(_) | Said::NotStarted)) => return,
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        };
        tokio::time::timeout(time, heard).await.is_ok()
    }
}

/// What is said of one action.
#[derive(Debug)]
enum Said {
    Running,
    Output(Vec<u8>),
    Ended(link::Ended),
    NotStarted,
}

impl Said {
    fn of(what: report::What) -> Self {
        match what {
            report::What::Ended(end) => Self::Ended(end),
            report::What::NotStarted(_) => Self::NotStarted,
            report::What::Running(_) | report::What::Sent(_) => Self::Running,
        }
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

    /// A plugin under a core whose memory of the thing has the mark `MARK`.
    async fn core(&self) -> Made<Core> {
        core(&self.node, &self.folder().join("token"), MARK).await
    }

    /// The core's mark as it is written down on the computer.
    fn core_mark(&self) -> Made<String> {
        let mark = std::fs::read_to_string(self.folder().join(".adam/core-mark"))?;
        Ok(mark.trim().to_owned())
    }

    /// Waits until the computer has marked the command as let go of.
    async fn forgotten(&self, name: &str) -> Test {
        let folder = self
            .folder()
            .join(format!(".adam/commands/{name}.1/forgotten"));
        let until = Instant::now() + Duration::from_secs(10);
        while folder.symlink_metadata().is_err() {
            if Instant::now() > until {
                return Err(format!("{name} was not forgotten").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    /// Waits until the command made the file.
    async fn made(&self, name: &str) -> Test {
        let until = Instant::now() + Duration::from_secs(10);
        // Made and written are two steps: one that is there may be empty still.
        while std::fs::metadata(self.folder().join(name)).map_or(true, |file| file.len() == 0) {
            if Instant::now() > until {
                return Err(format!("no file {name}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }
}

const MARK: u64 = 42;

fn mark_of(register: &link::Register) -> u64 {
    register.unit.as_ref().map_or(0, |unit| unit.mark)
}

#[tokio::test]
async fn a_computer_of_the_longest_name_is_registered_in_the_bytes_a_unit_has() -> Test {
    let computer = Computer::new().await?;
    let (long, other) = ("n".repeat(253), format!("{}m", "n".repeat(252)));
    let token = computer.folder().join("token");
    let mut owns = Vec::new();

    for sandbox in [&long, &other] {
        let mut core = core_of(&computer.node, &token, MARK, sandbox).await?;
        let unit = core.registered(Vec::new()).await?.unit;
        owns.push(unit.ok_or("no unit")?.own);
    }

    assert_eq!(
        owns.iter().map(|own| own.len()).collect::<Vec<_>>(),
        [32, 32]
    );
    assert_ne!(owns.first(), owns.last(), "another computer");
    Ok(())
}

#[tokio::test]
async fn under_a_core_that_does_not_know_the_mark_what_ran_ends_and_what_was_kept_goes() -> Test {
    let computer = Computer::new().await?;
    let mut before = computer.core().await?;
    before.registered(Vec::new()).await?;
    before.start("a-1", "echo ended").await?;
    before.ended("a-1").await?;
    before.start("a-2", "echo $$ >pid; exec sleep 600").await?;
    computer.made("pid").await?;
    let pid = std::fs::read_to_string(computer.folder().join("pid"))?;
    drop(before);

    let token = computer.folder().join("token");
    let mut new = core(&computer.node, &token, MARK + 1).await?;
    new.registered(Vec::new()).await?;

    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
    let ended = stat.map_or(true, |stat| {
        stat.rsplit(')')
            .next()
            .unwrap_or_default()
            .trim_start()
            .starts_with('Z')
    });
    assert!(ended, "the command of the core before runs");
    let kept = std::fs::read_dir(computer.folder().join(".adam/commands"))?.count();
    assert_eq!(kept, 0, "what was kept of the commands");
    Ok(())
}

/// Whether the process with this number has ended.
fn process_ended(pid: &str) -> bool {
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
    stat.map_or(true, |stat| {
        let state = stat.rsplit(')').next().unwrap_or_default();
        state.trim_start().starts_with('Z')
    })
}

#[tokio::test]
async fn a_clean_that_was_cut_short_is_done_again_for_any_core() -> Test {
    for next in [MARK, MARK + 1] {
        let computer = Computer::new().await?;
        let mut before = computer.core().await?;
        before.registered(Vec::new()).await?;
        before.start("a-1", "echo $$ >pid; exec sleep 600").await?;
        computer.made("pid").await?;
        let pid = std::fs::read_to_string(computer.folder().join("pid"))?;
        drop(before);
        // Where a clean stops, the mark of the core is gone before anything else is.
        std::fs::remove_file(computer.folder().join(".adam/core-mark"))?;

        let token = computer.folder().join("token");
        let mut core = core(&computer.node, &token, next).await?;
        core.registered(Vec::new()).await?;

        assert!(
            process_ended(&pid),
            "a command from before runs, under {next}"
        );
        let kept = std::fs::read_dir(computer.folder().join(".adam/commands"))?.count();
        assert_eq!(kept, 0, "under {next}");
    }
    Ok(())
}

#[tokio::test]
async fn a_command_without_its_folder_is_ended_by_the_clean() -> Test {
    let computer = Computer::new().await?;
    let mut before = computer.core().await?;
    before.registered(Vec::new()).await?;
    let script = "trap '' TERM; rm -rf .adam/commands; echo $$ >pid; exec sleep 600";
    before.start("a-1", script).await?;
    computer.made("pid").await?;
    let pid = std::fs::read_to_string(computer.folder().join("pid"))?;
    drop(before);

    let token = computer.folder().join("token");
    let mut new = core(&computer.node, &token, MARK + 1).await?;
    new.registered(Vec::new()).await?;

    assert!(process_ended(&pid), "the command of the core before runs");
    Ok(())
}

#[tokio::test]
async fn the_devices_are_away_while_something_of_the_core_before_cannot_be_ended() -> Test {
    let computer = Computer::new().await?;
    let mut before = computer.core().await?;
    before.registered(Vec::new()).await?;
    drop(before);
    computer
        .node
        .rules
        .set(ERASE, Instead::Said("left a-1.1".to_owned()));

    let token = computer.folder().join("token");
    let mut new = core(&computer.node, &token, MARK + 1).await?;
    new.reach(false).await?;
    let (_, named) = new.halt().await?;
    let written = computer.core_mark();
    computer.node.rules.drop_of(ERASE);
    new.reach(true).await?;

    assert!(named.is_empty());
    let before = MARK.swap_bytes();
    assert_eq!(
        written?,
        format!("{before:016x}"),
        "the new mark is written after the clean"
    );
    let mark = (MARK + 1).swap_bytes();
    assert_eq!(computer.core_mark()?, format!("{mark:016x}"));
    Ok(())
}

#[tokio::test]
async fn a_command_is_done_and_the_cores_mark_is_kept_on_the_computer() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;

    let unit = core.registered(Vec::new()).await?;
    core.start("a-1", "echo out; echo err >&2").await?;
    let (output, end) = core.ended("a-1").await?;

    assert_eq!(mark_of(&unit), 0, "a computer that has none yet");
    assert_eq!(computer.core_mark()?, format!("{:016x}", MARK.swap_bytes()));
    assert_eq!(output, "out\nerr\n");
    assert_eq!(end.outcome(), link::Outcome::Done);
    drop(core);
    let mut again = computer.core().await?;
    assert_eq!(mark_of(&again.registered(Vec::new()).await?), MARK);
    Ok(())
}

#[tokio::test]
async fn a_cancel_and_a_halt_end_commands() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "sleep 60").await?;
    core.runs("a-1").await?;

    core.cancel("a-1").await?;
    let (_, cancelled) = core.ended("a-1").await?;
    core.start("a-2", "sleep 60").await?;
    core.runs("a-2").await?;
    let (done, named) = core.halt().await?;
    let (_, halted) = core.ended("a-2").await?;

    assert_eq!(cancelled.why(), link::Why::Stopped);
    assert!(done < Duration::from_secs(3), "{done:?}");
    assert_eq!(halted.why(), link::Why::Halt);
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
        if let (_, Said::Ended(end)) = core.said().await? {
            assert_eq!(end.why(), link::Why::Halt);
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
        let (_, said) = core.said().await?;

        assert!(matches!(said, Said::NotStarted), "{said:?}");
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
    assert_eq!(end.outcome(), link::Outcome::Done);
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
        match core.said().await?.1 {
            Said::Ended(end) => {
                assert!(ran && end.outcome() == link::Outcome::Done, "{end:?}");
                return Ok(());
            }
            Said::NotStarted => return Ok(()),
            _ => ran = true,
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
    assert_eq!(
        (output.as_str(), end.outcome()),
        ("ok\n", link::Outcome::Done)
    );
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

    assert_eq!(
        (mark_of(&first), mark_of(&second)),
        (0, 0),
        "no memory of the core"
    );
    assert!(!core.ends_within(Duration::from_secs(3)).await);
    Ok(())
}

#[tokio::test]
async fn a_memory_that_changed_unseen_runs_nothing_and_is_registered_anew() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-0", "true").await?;
    core.ended("a-0").await?;

    std::fs::remove_dir_all(computer.folder().join(".adam"))?;
    core.start("a-1", "echo x >ran").await?;
    let second = core.registered(Vec::new()).await?;

    assert_eq!(mark_of(&second), 0, "no memory of the core");
    assert!(!computer.folder().join("ran").exists());
    Ok(())
}

/// A core that starts again keeps nothing of the session: the part offers its unit anew and is
/// asked about what it does not know.
#[tokio::test]
async fn a_core_that_starts_again_is_offered_the_unit_and_gets_the_one_end() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start(
        "a-1",
        "echo one; until [ -e go ]; do sleep 0.1; done; echo two",
    )
    .await?;
    core.runs("a-1").await?;

    core.kept.run.store(2, Ordering::SeqCst);
    core.say(core.kept.hello()).await?;
    core.registered(vec!["a-1", "a-ffff"]).await?;
    let (mut running, mut never) = (false, false);
    while !(running && never) {
        match core.said().await? {
            (of, Said::Running) if of == "a-1" => running = true,
            (of, Said::NotStarted) if of == "a-ffff" => never = true,
            (of, Said::Ended(end)) => return Err(format!("{of} ended: {end:?}").into()),
            _ => {}
        }
    }
    std::fs::write(computer.folder().join("go"), "")?;
    let (output, end) = core.ended("a-1").await?;

    assert!(output.ends_with("two\n"), "{output:?}");
    assert_eq!(end.outcome(), link::Outcome::Done);
    assert!(!core.ends_within(Duration::from_secs(2)).await);
    Ok(())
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
    second.registered(vec!["a-1"]).await?;
    let (_, said) = second.said().await?;
    assert!(matches!(said, Said::Running), "{said:?}");
    std::fs::write(computer.folder().join("go"), "")?;
    let (output, end) = second.ended("a-1").await?;

    assert!(!second.ends_within(Duration::from_secs(2)).await);
    assert_eq!(
        (output.as_str(), end.outcome()),
        ("one\ntwo\n", link::Outcome::Done)
    );
    Ok(())
}

#[tokio::test]
async fn a_command_that_ended_while_no_plugin_ran_gets_its_one_end() -> Test {
    let computer = Computer::new().await?;
    let mut first = computer.core().await?;
    first.registered(Vec::new()).await?;
    first
        .start("a-1", "until [ -e go ]; do sleep 0.1; done; echo >done")
        .await?;
    first.runs("a-1").await?;
    drop(first);
    std::fs::write(computer.folder().join("go"), "")?;
    computer.made("done").await?;

    let mut second = computer.core().await?;
    second.registered(vec!["a-1"]).await?;
    let (_, end) = second.ended("a-1").await?;

    assert_eq!(end.outcome(), link::Outcome::Done);
    assert!(!second.ends_within(Duration::from_secs(2)).await);
    Ok(())
}

#[tokio::test]
async fn an_ask_about_an_ended_command_gets_its_one_end_again() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "echo hello").await?;
    let (_, first) = core.ended("a-1").await?;

    core.ask("a-1").await?;
    let (_, again) = core.ended("a-1").await?;

    assert_eq!(first, again);
    assert!(!core.ends_within(Duration::from_secs(2)).await);
    Ok(())
}

#[tokio::test]
async fn a_command_nobody_watches_that_is_asked_about_ends_once() -> Test {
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

    core.ask("a-1").await?;
    let (_, end) = core.ended("a-1").await?;

    assert_eq!(end.outcome(), link::Outcome::Unspecified);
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
    one.start("1-1", "sleep 60").await?;
    one.runs("1-1").await?;
    other
        .start("2-1", "until [ -e go ]; do sleep 0.1; done; echo on")
        .await?;
    other.runs("2-1").await?;

    one.halt().await?;
    let (_, halted) = one.ended("1-1").await?;
    std::fs::write(computer.folder().join("go"), "")?;
    let (output, end) = other.ended("2-1").await?;

    assert_eq!(halted.why(), link::Why::Halt);
    assert_eq!(
        (output.as_str(), end.outcome()),
        ("on\n", link::Outcome::Done)
    );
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
    second.registered(vec!["a-1", "a-2"]).await?;
    let mut running = 0;
    while running < 2 {
        let (_, said) = second.said().await?;
        assert!(matches!(said, Said::Running), "{said:?}");
        running += 1;
    }
    Ok(second)
}

#[tokio::test]
async fn a_cancel_that_comes_to_a_plugin_started_again_stops_the_command() -> Test {
    let computer = Computer::new().await?;
    let mut core = left_running(&computer).await?;

    core.cancel("a-1").await?;
    let (_, cancelled) = core.ended("a-1").await?;
    std::fs::write(computer.folder().join("go"), "")?;
    let (_, other) = core.ended("a-2").await?;

    assert_eq!(cancelled.why(), link::Why::Stopped);
    assert_eq!(other.outcome(), link::Outcome::Done);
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
        if let (_, Said::Ended(end)) = core.said().await? {
            reasons.push(end.why());
        }
    }
    std::fs::write(computer.folder().join("go"), "")?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(reasons, [link::Why::Halt, link::Why::Halt]);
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
        core.say(W::Alive(link::Alive { now_us: 1000 })).await?;
        tokio::task::yield_now().await;
    }
    tokio::time::resume();
    computer.node.switch.set(OK);
    let mut output = core.reach(true).await?;
    core.ask("a-1").await?;
    loop {
        match core.said().await?.1 {
            Said::Running => break,
            Said::Output(data) => output.push_str(std::str::from_utf8(&data)?),
            other => return Err(format!("not running: {other:?}").into()),
        }
    }
    std::fs::write(computer.folder().join("go"), "")?;
    let (rest, end) = core.ended("a-1").await?;

    assert_eq!(end.outcome(), link::Outcome::Done);
    assert!((output + &rest).ends_with("two\n"));
    Ok(())
}

/// Writes a status that is none into the folder of the command that runs it.
const BAD_STATUS: &str = "echo 'exit x 0 0 -' >.adam/commands/a-1.1/status; sleep 30";
/// Puts a folder where its output is.
const BAD_OUTPUT: &str = "rm .adam/commands/a-1.1/out; mkdir .adam/commands/a-1.1/out; sleep 30";

/// Gives each end that comes, with the output before it, until all of `keys` have theirs.
async fn ends(core: &mut Core, keys: &[&str]) -> Made<BTreeMap<String, (Vec<u8>, link::Ended)>> {
    let mut output: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut ended = BTreeMap::new();
    let until = Instant::now() + Duration::from_secs(20);
    while !keys.iter().all(|key| ended.contains_key(*key)) {
        if Instant::now() > until {
            return Err(format!("only {:?} ended", ended.keys()).into());
        }
        match core.said().await? {
            (of, Said::Output(data)) => output.entry(of).or_default().extend_from_slice(&data),
            (of, Said::Ended(end)) => {
                let said = output.remove(&of).unwrap_or_default();
                ended.insert(of, (said, end));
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

        assert_eq!(
            ended["a-1"].1.outcome(),
            link::Outcome::Unspecified,
            "{script}"
        );
        let (output, end) = &ended["b-1"];
        assert_eq!(
            (&output[..], end.outcome()),
            (&b"on\n"[..], link::Outcome::Done)
        );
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

    assert_eq!(ended["a-1"].1.outcome(), link::Outcome::Unspecified);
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
    assert_eq!(end.outcome(), link::Outcome::Unspecified);
    assert!(end.text.len() < 1000, "{}", end.text.len());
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
    assert_eq!(end.outcome(), link::Outcome::Done);
    assert!(output.len() as u64 <= MAX_OUTPUT_BYTES, "{}", output.len());
    let detail = StartEnd::decode(end.detail.as_slice())?;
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
        assert_eq!(ended["a-1"].1.outcome(), link::Outcome::Unspecified);
        if restarted {
            drop(core);
            core = computer.core().await?;
            core.registered(vec!["a-1"]).await?;
            core.said().await?;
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
    for (name, of) in [("5-1", "a-1"), ("5-2", "a-2")] {
        core.signal(name, of, "TERM").await?;
    }
    while computer.node.rules.came(SIGNAL) < 2 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let (_, both) = core.halt().await?;
    core.forget("5-1").await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, one) = core.halt().await?;
    computer.node.rules.drop_of(SIGNAL);
    ends(&mut core, &["5-2"]).await?;
    let (_, none) = core.halt().await?;

    assert_eq!(both, ["5-1", "5-2"]);
    assert_eq!(one, ["5-2"]);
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
    assert_eq!(end.why(), link::Why::Halt);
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
        let (of, said) = core.said().await?;
        match (of.as_str(), said) {
            ("a-2", Said::NotStarted) => not_started = true,
            ("a-1", Said::Ended(end)) => output = Some(end.outcome()),
            _ => {}
        }
    }
    assert_eq!(output, Some(link::Outcome::Done));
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
        (end.outcome(), end.why()),
        (link::Outcome::Stopped, link::Why::Halt)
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
            W::Register(register) => {
                back = register
                    .devices
                    .iter()
                    .all(|device| device.state() == link::DeviceState::Ready);
            }
            W::Report(report) => {
                assert!(back, "{report:?}");
                return Ok(());
            }
            _ => {}
        }
    }
}

/// Says that the conversation of the origin is forgotten, of the unit as it was registered.
async fn erase(core: &mut Core, unit: &link::Register, origin: u64) -> Test {
    let unit = unit.unit.as_ref().ok_or("no unit")?.number;
    core.say(W::Erase(link::Erase { unit, origin })).await
}

/// What the plugin says of actions up to the word that the origin is erased, but for what is said
/// of `but`.
async fn until_erased(core: &mut Core, origin: u64, but: &str) -> Made<Vec<W>> {
    let mut before = Vec::new();
    loop {
        match core.hear().await? {
            W::Erased(erased) => {
                assert_eq!(erased.origin, origin);
                return Ok(before);
            }
            W::Report(report) if name_of(report.key) != but => before.push(W::Report(report)),
            W::Piece(piece) if name_of(piece.key) != but => before.push(W::Piece(piece)),
            _ => {}
        }
    }
}

#[tokio::test]
async fn nothing_is_said_of_a_forgotten_conversation_and_a_halt_names_it_until_it_is_erased() -> Test
{
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    let unit = core.registered(Vec::new()).await?;
    for key in ["d-1", "e-1"] {
        core.start(key, "trap '' TERM; while echo; do sleep 0.05; done")
            .await?;
        core.runs(key).await?;
    }
    computer.node.rules.set(ERASE, Instead::Held);
    computer.node.rules.set(STOP, Instead::Held);

    let followed = computer.node.rules.came(FOLLOW);
    erase(&mut core, &unit, 0xd).await?;
    // The other is followed anew, by itself.
    while computer.node.rules.came(ERASE) == 0 || computer.node.rules.came(FOLLOW) == followed {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let (_, named) = core.halt().await?;
    // What was on its way when the plugin heard of it.
    while core.from.try_recv().is_ok() {}
    computer.node.rules.drop_of(ERASE);
    let before = until_erased(&mut core, 0xd, "e-1").await?;
    let (_, then) = core.halt().await?;

    assert_eq!(named, ["d-1", "e-1"]);
    assert!(before.is_empty(), "{before:?}");
    assert_eq!(then, ["e-1"]);
    assert!(!computer.folder().join(".adam/commands/d-1.1").exists());
    computer.node.rules.drop_of(STOP);
    Ok(())
}

#[tokio::test]
async fn a_conversation_is_erased_once_its_files_are_done_and_the_computer_answers() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    let unit = core.registered(Vec::new()).await?;
    // The clean at the start runs the same script.
    let cleans = computer.node.rules.came(ERASE);
    computer.node.rules.set(SIGNAL, Instead::Held);
    core.signal("d-2", "d-1", "TERM").await?;
    while computer.node.rules.came(SIGNAL) == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    erase(&mut core, &unit, 0xd).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(computer.node.rules.came(ERASE), cleans);
    computer.node.rules.set(ERASE, Instead::Lost);
    computer.node.rules.drop_of(SIGNAL);
    core.reach(false).await?;
    computer.node.rules.drop_of(ERASE);

    until_erased(&mut core, 0xd, "").await?;
    Ok(())
}

#[tokio::test]
async fn an_end_that_the_core_lets_go_of_is_marked_as_forgotten() -> Test {
    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    core.start("a-1", "true").await?;
    core.ended("a-1").await?;

    core.forget("a-1").await?;

    computer.forgotten("a-1").await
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
async fn cancels_that_wait_for_the_disk_hold_up_no_later_cancel() -> Test {
    use std::os::unix::fs::PermissionsExt as _;

    let computer = Computer::new().await?;
    let mut core = computer.core().await?;
    core.registered(Vec::new()).await?;
    let names = ["a-1", "a-2", "a-3", "a-4", "a-5"];
    for name in names {
        core.start(name, &format!("echo $$ >{name}; sleep 60"))
            .await?;
        core.runs(name).await?;
        computer.made(name).await?;
    }
    // From here on the disk takes what was written only when the test lets it.
    let programs = computer.folder().join(".programs");
    std::fs::create_dir_all(&programs)?;
    let sync = programs.join("sync");
    std::fs::write(
        &sync,
        "#!/bin/sh\nuntil [ -e written ]; do sleep 0.05; done\n",
    )?;
    std::fs::set_permissions(&sync, std::fs::Permissions::from_mode(0o755))?;

    for name in names {
        core.cancel(name).await?;
    }

    for name in names {
        stopped(&computer, name).await?;
    }
    std::fs::write(computer.folder().join("written"), "")?;
    Ok(())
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
        core.cancel(&format!("a-{n}")).await?;
    }
    core.cancel("b-1").await?;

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

    core.ask("a-1").await?;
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
    core.ask("a-1").await?;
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
    core.ask("a-1").await?;
    tokio::time::sleep(Duration::from_millis(500)).await;

    // Without them the end of no command can be told.
    let untold = ["mark", "state"].contains(&file);
    if !untold {
        std::fs::write(computer.folder().join("go"), "")?;
        tokio::time::timeout(Duration::from_secs(8), core.ended("b-1")).await??;
    }
    core.cancel("c-1").await?;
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
            // With no environment, nothing tells the processes to be the command's.
            first
                .start("a-1", "echo $$ >a; exec env -i sleep 60")
                .await?;
            first.runs("a-1").await?;
            computer.made("a").await?;
            drop(first);
            std::fs::remove_dir_all(computer.folder().join(".adam"))?;
        }
        let mut core = computer.core().await?;
        core.registered(vec!["a-1"]).await?;
        core.said().await?;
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
            "cancel" => core.cancel("a-1").await?,
            "forget and halt" => {
                core.forget("a-1").await?;
                computer.forgotten("a-1").await?;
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

    assert_eq!(end.1.outcome(), link::Outcome::Unspecified);
    core.halt().await?;
    ended.wait()?;
    Ok(())
}
