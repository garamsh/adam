//! The loop of the connection: it keeps the server reached, registers the device when it is first
//! reached, tells the list, and turns each call into one end. The device stays ready while the
//! server is away, and a call tries to reach it; it is away once such a try has failed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_sdk::connection::{Action, Connection, Event, Reporter, Sending, Unsure};
use adam_sdk::device::{Limits, Mark, Observation, Offer, Reach, State, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::{Key, Origin};
use adam_sdk::kinds::tools::{self, Call, CallEnd, CallFailure, Reason, ToolList, Values};
use adam_sdk::moment::Moment;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::Error;
use crate::server::{Caller, Failed, MAX_CALLS, REACH, Server, Session};
use crate::settings::Settings;

/// The part's number of its one device.
const DEVICE: u32 = 1;
/// How often the list is asked for, whether or not the server said that it changed.
const POLL: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });
/// How long a request for the list may take.
const LIST_WITHIN: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    REACH
};
/// The least time between two requests for the list that the server's word of a change brings.
const LIST_GAP: Duration = Duration::from_secs(1);
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// How long a call waits for a server that is not reached.
const ON_CALL: Duration = Duration::from_secs(10);

/// What is known of the server.
#[derive(Clone, Default)]
struct Reached {
    /// `None` while it is not reached.
    caller: Option<Caller>,
    server: String,
    /// The last list, which stays while the server is away.
    list: Option<Arc<ToolList>>,
    /// How often a try to reach the server failed.
    failed: u64,
    /// A call asked for the server and it was not reached.
    away: bool,
}

/// Keeps the server reached and tells what changes, until nobody listens.
async fn follow(
    server: Server,
    only_reads: Vec<String>,
    poll: Duration,
    retry_most: Duration,
    mut wanted: watch::Receiver<()>,
    told: watch::Sender<Reached>,
) {
    let mut delay = RETRY_FIRST;
    // A call ended the wait before this try.
    let mut woken = false;
    loop {
        let listed = match timeout(REACH, server.connect()).await {
            Ok(Some(session)) => hold(session, &only_reads, poll, &told).await,
            _ => false,
        };
        // The calls that asked up to here are answered by this try.
        let asked = woken || wanted.has_changed().unwrap_or_default();
        wanted.mark_unchanged();
        told.send_if_modified(|reached| {
            let lost = reached.caller.take().is_some();
            if listed {
                return lost;
            }
            reached.failed += 1;
            reached.away |= asked;
            true
        });
        if listed {
            delay = RETRY_FIRST;
        }
        woken = tokio::select! {
            () = sleep(delay) => false,
            Ok(()) = wanted.changed() => true,
        };
        delay = (delay * 2).min(retry_most);
    }
}

/// Holds one session until it is lost. `true` when it told a list.
async fn hold(
    mut session: Session,
    only_reads: &[String],
    poll: Duration,
    told: &watch::Sender<Reached>,
) -> bool {
    let mut listed = false;
    loop {
        let Ok(Some(list)) = timeout(LIST_WITHIN, session.list(only_reads)).await else {
            // Closing the session would break off its calls. A server of one thread answers no
            // list while it runs one. No other session is opened until they have ended.
            if session.calls.try_write().is_err() {
                told.send_if_modified(|reached| reached.caller.take().is_some());
                tokio::select! {
                    _ = &mut session.lost => {}
                    _ = session.calls.write() => {}
                }
            }
            return listed;
        };
        let asked = Instant::now();
        let caller = session.caller();
        told.send_if_modified(|reached| {
            let changed = reached.caller.is_none() || reached.list.as_deref() != Some(&list);
            reached.caller = Some(caller);
            reached.away = false;
            reached.server.clone_from(&session.name);
            if changed {
                reached.list = Some(Arc::new(list));
            }
            changed
        });
        listed = true;
        tokio::select! {
            _ = &mut session.lost => return listed,
            () = session.changed.notified() => {
                // A server that says so without end is not asked without end.
                tokio::time::sleep_until(asked + LIST_GAP).await;
            }
            () = sleep(poll) => {}
        }
    }
}

/// One sending that came: the way to stop it while it runs, and its end afterwards.
struct Kept {
    stop: watch::Sender<Option<Why>>,
    end: Option<End>,
    /// The core let go of the key while the call ran. It goes when it ends.
    forgotten: bool,
    /// The core that sent it is not the one that is there now. It goes when it ends.
    dropped: bool,
}

type Calls = Arc<Mutex<HashMap<Sending, Kept>>>;

fn locked(calls: &Calls) -> MutexGuard<'_, HashMap<Sending, Kept>> {
    calls.lock().unwrap_or_else(PoisonError::into_inner)
}

fn failed(reason: Reason, message: impl Into<String>, asked: String) -> End {
    let mut end = End::new(Outcome::Failed, Why::Kind, message);
    end.detail = CallFailure { reason, asked }.encode();
    end
}

/// The end of a call that was stopped.
fn stopped(why: Why, sent: bool) -> End {
    match sent {
        false => End::new(
            Outcome::Stopped,
            why,
            "the call was stopped before it was sent",
        ),
        // Nobody can tell whether it ran, and the end of that says nothing of who stopped it.
        true => End::new(
            Outcome::Unknown,
            Why::Unspecified,
            "the call was stopped after it was sent",
        ),
    }
}

/// Sends one call to the server, at most once, and returns its end.
async fn call(
    reached: Reached,
    request: Call,
    within: Duration,
    mut stop: watch::Receiver<Option<Why>>,
) -> End {
    let Ok(serde_json::Value::Object(arguments)) = serde_json::from_str(&request.arguments) else {
        let message = "the arguments are not a JSON object";
        return failed(Reason::Arguments, message, String::new());
    };
    if let Some(why) = *stop.borrow() {
        return stopped(why, false);
    }
    let not_reached = || {
        failed(
            Reason::Unspecified,
            "the server is not reached",
            String::new(),
        )
    };
    let Some(caller) = reached.caller else {
        return not_reached();
    };
    let has = reached.list.is_some_and(|list| {
        list.left_out > 0 || list.tools.iter().any(|tool| tool.name == request.tool)
    });
    if !has {
        return failed(Reason::NoTool, "the server has no such tool", String::new());
    }
    let halted = async move {
        // The sender goes only with the whole of what is kept of the call.
        let _ = stop.wait_for(Option::is_some).await;
        stop
    };
    let mut why = Why::Stopped;
    let cancel = async {
        let stop = halted.await;
        why = stop.borrow().unwrap_or(Why::Stopped);
    };
    let until = Instant::now() + within;
    match timeout_at(until, caller.call(request.tool, arguments, cancel)).await {
        Err(_) => End::new(
            Outcome::Unknown,
            Why::NoAnswer,
            "the server gave no answer in time",
        ),
        Ok(None) => stopped(why, true),
        Ok(Some(Ok(answer))) => End::done(CallEnd::encode(&answer)),
        Ok(Some(Err(Failed::NotSent))) => not_reached(),
        Ok(Some(Err(Failed::Refused {
            reason,
            message,
            asked,
        }))) => failed(reason, message, asked),
        Ok(Some(Err(Failed::Unknown(message)))) => {
            End::new(Outcome::Unknown, Why::Unspecified, message)
        }
    }
}

/// What the core is to be told of the device. Only the newest is said, so that nothing piles up for a
/// core that takes no more.
#[derive(Clone, Default)]
struct Telling {
    /// How often the core took the unit. It starts from a device that is ready.
    taken: u64,
    away: bool,
    /// The number of the newest list to say, from 1 on.
    sequence: u64,
    /// The list and when it was to be said.
    list: Option<(Arc<ToolList>, Moment)>,
}

/// Says the state of the device and the list, beside the loop: saying waits until the core takes
/// it, and a halt does not wait for that.
async fn tell(mut telling: watch::Receiver<Telling>, reporter: Reporter) -> Result<(), Error> {
    let (mut taken, mut away, mut sequence) = (0, false, 0);
    while telling.changed().await.is_ok() {
        let told = telling.borrow_and_update().clone();
        if told.taken != taken {
            (taken, away) = (told.taken, false);
        }
        if told.away != away {
            away = told.away;
            let state = if away { State::Away } else { State::Ready };
            reporter.state(&[DEVICE], state).await?;
        }
        if told.sequence != sequence
            && let Some((list, at)) = &told.list
        {
            sequence = told.sequence;
            let piece = Observation::new(DEVICE, tools::LIST, sequence, *at, list.encode());
            reporter.observe(piece).await?;
        }
    }
    Ok(())
}

/// What is known of the server once it is reached, a try to reach it has failed, the call was
/// stopped or its time to wait is over. A try that is under way is waited for.
async fn reach(
    mut reached: watch::Receiver<Reached>,
    wanted: &watch::Sender<()>,
    stop: &mut watch::Receiver<Option<Why>>,
    within: Duration,
) -> Reached {
    let now = reached.borrow_and_update().clone();
    if now.caller.is_some() {
        return now;
    }
    wanted.send_replace(());
    tokio::select! {
        _ = timeout(within, reached.wait_for(|then| {
            then.caller.is_some() || then.failed != now.failed
        })) => {}
        _ = stop.wait_for(Option::is_some) => {}
    }
    reached.borrow().clone()
}

struct Part {
    unit: String,
    settings: Settings,
    reporter: Reporter,
    reached: Reached,
    /// The newest of what is known, for a call that waits for the server.
    newest: watch::Receiver<Reached>,
    wanted: watch::Sender<()>,
    calls: Calls,
    /// The registration was sent, and answered.
    registered: bool,
    numbered: bool,
    /// The mark of the core whose calls are kept.
    mark: Option<Mark>,
    telling: watch::Sender<Telling>,
    tasks: JoinSet<()>,
}

pub(crate) async fn serve(
    mut connection: Connection,
    server: Server,
    unit: String,
    settings: Settings,
) -> Result<(), Error> {
    let (told, mut reached) = watch::channel(Reached::default());
    let mut following = JoinSet::new();
    let (wanted, woken) = watch::channel(());
    following.spawn(follow(
        server,
        settings.only_reads.clone(),
        POLL,
        settings.retry_most,
        woken,
        told,
    ));
    let (telling, told_core) = watch::channel(Telling::default());
    let mut teller = JoinSet::new();
    teller.spawn(tell(told_core, connection.reporter()));
    let mut part = Part {
        unit,
        settings,
        reporter: connection.reporter(),
        reached: Reached::default(),
        newest: reached.clone(),
        wanted,
        calls: Arc::default(),
        registered: false,
        numbered: false,
        mark: None,
        telling,
        tasks: JoinSet::new(),
    };
    loop {
        tokio::select! {
            event = connection.next() => part.take(event?, &mut connection).await?,
            Ok(()) = reached.changed() => {
                let now = reached.borrow_and_update().clone();
                part.update(now, &mut connection).await?;
            }
            // The way to the core is gone. The loop hears of that itself, unless this is first.
            Some(ended) = teller.join_next() => {
                if let Ok(ended) = ended {
                    ended?;
                }
            }
        }
        while part.tasks.try_join_next().is_some() {}
    }
}

impl Part {
    async fn register(&mut self, connection: &mut Connection) -> Result<(), Error> {
        let values = Values {
            server: self.reached.server.clone(),
            call_timeout_ms: self
                .settings
                .call_timeout
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
        };
        let offer = Offer {
            number: DEVICE,
            name: "tools".to_owned(),
            kind: tools::KIND.to_owned(),
            values: values.encode(),
            limits: Limits {
                max_open_actions: MAX_CALLS,
                ..Limits::default()
            },
            ..Offer::default()
        };
        let unit = Unit {
            name: self.unit.clone(),
            reach: Reach::Elsewhere,
            devices: vec![offer],
            ..Unit::default()
        };
        connection.register(unit).await?;
        self.registered = true;
        Ok(())
    }

    async fn update(&mut self, now: Reached, connection: &mut Connection) -> Result<(), Error> {
        let was = self.reached.away;
        let is = now.caller.is_some();
        self.reached = now;
        if !self.registered {
            if is {
                self.register(connection).await?;
            }
        } else if self.numbered {
            if was != self.reached.away {
                self.state();
            }
            if is {
                self.publish(connection);
            }
        }
        Ok(())
    }

    fn state(&self) {
        let away = self.reached.away;
        self.telling.send_modify(|telling| telling.away = away);
    }

    fn publish(&self, connection: &Connection) {
        let Some(list) = &self.reached.list else {
            return;
        };
        let told = (list.clone(), connection.now());
        self.telling.send_modify(|telling| {
            telling.sequence += 1;
            telling.list = Some(told);
        });
    }

    async fn take(&mut self, event: Event, connection: &mut Connection) -> Result<(), Error> {
        match event {
            Event::Registered { mark, .. } => {
                // Another mark is another memory: nothing of the calls before is answered from it.
                // Those that run were broken off when their core was lost.
                if self
                    .mark
                    .replace(mark.clone())
                    .is_some_and(|was| was != mark)
                {
                    locked(&self.calls).retain(|_, kept| {
                        kept.dropped = true;
                        kept.end.is_none()
                    });
                }
                self.numbered = true;
                self.telling.send_modify(|telling| telling.taken += 1);
                self.state();
                self.publish(connection);
            }
            Event::Refused { reason, .. } => eprintln!("the core refused the unit: {reason}"),
            Event::Act(action) => {
                let left = action.start_before.since(connection.now());
                self.act(action, Instant::now() + left);
            }
            Event::Stop { sending, why } => {
                let why = match why {
                    Why::Halt => Why::Halt,
                    _ => Why::Stopped,
                };
                if let Some(kept) = locked(&self.calls).get(&sending) {
                    kept.stop.send_replace(Some(why));
                }
            }
            Event::Halt { epoch } => {
                let mut unsure = BTreeMap::new();
                for (name, kept) in locked(&self.calls).iter() {
                    if kept.end.is_none() {
                        kept.stop.send_replace(Some(Why::Halt));
                        if !kept.forgotten {
                            let reason = "the server was told to cancel the call";
                            unsure.insert(name.key().clone(), reason.to_owned());
                        }
                    }
                }
                let actions = unsure.into_iter().collect();
                connection.stopped(epoch, Unsure { actions }).await?;
            }
            // A call that runs goes on. One that was sent before the release is not started,
            // which the SDK sees to.
            Event::Release { epoch, .. } => connection.stopped(epoch, Unsure::default()).await?,
            Event::Ask { sending, .. } => self.answer(sending),
            Event::Forget { unit, keys } => self.forget(unit, keys),
            Event::Erase { unit, origin } => self.erase(unit, origin),
            _ => {}
        }
        Ok(())
    }

    /// Starts the call of an action. A call that runs does not hold up the next one.
    fn act(&mut self, action: Action, before: Instant) {
        let sending = action.sending;
        let request = (action.device == DEVICE && action.action == tools::CALL)
            .then(|| Call::decode(&action.arguments).ok())
            .flatten();
        let reporter = self.reporter.clone();
        let Some(request) = request else {
            self.tasks.spawn(async move {
                let message = "the arguments cannot be read";
                let _ = reporter.not_started(&sending, Why::Invalid, message).await;
            });
            return;
        };
        let name = sending.clone();
        let (stop, mut stopping) = watch::channel(None);
        {
            let mut calls = locked(&self.calls);
            // The same sending again: its end comes once.
            if calls.contains_key(&name) {
                return;
            }
            let kept = Kept {
                stop,
                end: None,
                forgotten: false,
                dropped: false,
            };
            calls.insert(name.clone(), kept);
        }
        let (newest, wanted) = (self.newest.clone(), self.wanted.clone());
        let calls = self.calls.clone();
        let within = self.settings.call_timeout;
        self.tasks.spawn(async move {
            let came = Instant::now();
            let reached = reach(newest, &wanted, &mut stopping, within.min(ON_CALL)).await;
            let within = within.saturating_sub(came.elapsed());
            if Instant::now() > before {
                locked(&calls).remove(&name);
                let _ = reporter.not_started(&sending, Why::Unspecified, "").await;
                return;
            }
            let end = call(reached, request, within, stopping).await;
            {
                let mut calls = locked(&calls);
                match calls.get_mut(&name) {
                    // The end is still told: the device is ready with the last of them.
                    Some(kept) if kept.dropped => {
                        calls.remove(&name);
                    }
                    Some(kept) if !kept.forgotten => kept.end = Some(end.clone()),
                    _ => {
                        calls.remove(&name);
                        return;
                    }
                }
            }
            if let Err(error) = reporter.ended(&sending, end).await {
                eprintln!("the end of a call could not be told: {error}");
            }
        });
    }

    /// Says what is known of an open sending. Nothing is kept across a start of the part, so a
    /// sending from before it is unknown.
    fn answer(&mut self, sending: Sending) {
        let kept = locked(&self.calls)
            .get(&sending)
            .map(|kept| kept.end.clone());
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = match kept {
                Some(None) => reporter.running(&sending, Vec::new().into()).await,
                Some(Some(end)) => reporter.ended(&sending, end).await,
                None => {
                    let end = End::new(Outcome::Unknown, Why::Unspecified, "");
                    reporter.ended(&sending, end).await
                }
            };
        });
    }

    fn forget(&mut self, unit: String, keys: Vec<Key>) {
        let gone: HashSet<&Key> = keys.iter().collect();
        locked(&self.calls).retain(|name, kept| {
            if !gone.contains(name.key()) {
                return true;
            }
            // A halt still has to break off what runs.
            kept.forgotten = true;
            kept.end.is_none()
        });
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = reporter.forgotten(&unit, &keys).await;
        });
    }

    /// Breaks off the calls of a conversation that was forgotten, and once they have ended lets go
    /// of all that was kept of it. Until then a halt names them.
    fn erase(&mut self, unit: String, origin: Origin) {
        for (name, kept) in locked(&self.calls).iter() {
            if origin.made(name.key()) && kept.end.is_none() {
                kept.stop.send_replace(Some(Why::Stopped));
            }
        }
        let (reporter, calls) = (self.reporter.clone(), self.calls.clone());
        self.tasks.spawn(async move {
            loop {
                let busy = locked(&calls)
                    .iter()
                    .any(|(name, kept)| origin.made(name.key()) && kept.end.is_none());
                if !busy {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            locked(&calls).retain(|name, _| !origin.made(name.key()));
            let _ = reporter.erased(&unit, &origin).await;
        });
    }
}

#[cfg(test)]
mod core_tests;

#[cfg(test)]
pub(super) mod tests {
    use std::io::{self, BufRead, BufReader, Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::thread;

    use adam_sdk::given::{self, Value};
    use serde_json::json;

    use super::*;

    /// A server for one test, and what it has been asked.
    #[derive(Default)]
    pub(super) struct Fake {
        /// It answers no list while a call runs.
        pub(super) busy: bool,
        /// It says with each list that the list changed.
        pub(super) restless: bool,
        /// It drops every connection.
        pub(super) gone: AtomicBool,
        /// It takes connections and never answers.
        pub(super) mute: AtomicBool,
        /// How often it was asked to start a session.
        pub(super) started: AtomicUsize,
        pub(super) running: AtomicUsize,
        /// How often it was told to cancel a call.
        pub(super) cancelled: AtomicUsize,
        /// Its tools have long descriptions.
        pub(super) wordy: bool,
        pub(super) lists: AtomicUsize,
        /// It has one tool more, which a call with `change` brings.
        pub(super) grown: AtomicBool,
    }

    /// Answers one request. A call takes 3 seconds, unless its arguments say what else it does:
    /// `bytes` answers at once with a text of that length, `change` adds a tool and says so, and
    /// `drop` closes the connection without an answer.
    fn answer(stream: TcpStream, fake: &Fake) -> io::Result<()> {
        let mut reader = BufReader::new(stream);
        let mut head = String::new();
        while reader.read_line(&mut head)? > 2 {}
        let length = head
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0; length];
        reader.read_exact(&mut body)?;
        while fake.mute.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(20));
        }
        let request: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let mut says_changed = false;
        if request["method"] == "initialize" {
            fake.started.fetch_add(1, Ordering::SeqCst);
        }
        if request["method"] == "notifications/cancelled" {
            fake.cancelled.fetch_add(1, Ordering::SeqCst);
        }
        let result = match request["method"].as_str().unwrap_or_default() {
            "initialize" => Some(json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {"tools": {"listChanged": true}},
                "serverInfo": {"name": "fake", "version": "1"},
            })),
            "tools/list" => {
                while fake.busy && fake.running.load(Ordering::SeqCst) > 0 {
                    thread::sleep(Duration::from_millis(20));
                }
                fake.lists.fetch_add(1, Ordering::SeqCst);
                says_changed = fake.restless;
                let mut tools = vec![json!({"name": "echo", "inputSchema": {"type": "object"}})];
                if fake.grown.load(Ordering::SeqCst) {
                    tools.push(json!({"name": "more", "inputSchema": {"type": "object"}}));
                }
                if fake.wordy {
                    let long = "d".repeat(64 << 10);
                    for number in 0..14 {
                        tools.push(json!({
                            "name": format!("long{number}"),
                            "description": long,
                            "inputSchema": {"type": "object"},
                        }));
                    }
                }
                Some(json!({"tools": tools}))
            }
            "tools/call" => {
                let arguments = &request["params"]["arguments"];
                if arguments["drop"] == true {
                    return Ok(());
                }
                let text = if let Some(bytes) = arguments["bytes"].as_u64() {
                    "x".repeat(usize::try_from(bytes).unwrap_or_default())
                } else if arguments["change"] == true {
                    fake.grown.store(true, Ordering::SeqCst);
                    says_changed = true;
                    "x".to_owned()
                } else {
                    fake.running.fetch_add(1, Ordering::SeqCst);
                    thread::sleep(Duration::from_secs(3));
                    fake.running.fetch_sub(1, Ordering::SeqCst);
                    "x".to_owned()
                };
                Some(json!({"content": [{"type": "text", "text": text}]}))
            }
            _ => None,
        };
        let (status, kind, said) = match result {
            Some(result) => {
                let said = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
                if says_changed {
                    let changed = json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/tools/list_changed",
                    });
                    let events = format!("data: {changed}\n\ndata: {said}\n\n");
                    ("200 OK", "text/event-stream", events)
                } else {
                    ("200 OK", "application/json", said.to_string())
                }
            }
            None if request["method"] == "server/discover" => {
                ("404 Not Found", "application/json", String::new())
            }
            None if request["id"].is_null() => ("202 Accepted", "application/json", String::new()),
            None => ("405 Method Not Allowed", "application/json", String::new()),
        };
        write!(
            reader.into_inner(),
            "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{said}",
            said.len()
        )
    }

    pub(super) fn served(fake: Arc<Fake>) -> io::Result<SocketAddr> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if fake.gone.load(Ordering::SeqCst) {
                    continue;
                }
                let fake = fake.clone();
                thread::spawn(move || answer(stream, &fake));
            }
        });
        Ok(address)
    }

    /// Follows the server until it is reached.
    async fn followed(
        fake: Arc<Fake>,
        poll: Duration,
    ) -> Option<(watch::Receiver<Reached>, JoinSet<()>)> {
        // The path and the query are the server's secret.
        let url = Value::Text(format!("http://{}/mcp?key=secret", served(fake).ok()?));
        let given = given::Part {
            settings: [("url".to_owned(), url)].into(),
            ..given::Part::default()
        };
        let server = Server::new(&Settings::read(&given).ok()?).ok()?;
        let (told, mut reached) = watch::channel(Reached::default());
        let mut work = JoinSet::new();
        let (wanted, woken) = watch::channel(());
        work.spawn(async move {
            // Nothing asks for the server here, and the way to ask stays open.
            let _wanted = wanted;
            follow(
                server,
                Vec::new(),
                poll,
                Duration::from_secs(60),
                woken,
                told,
            )
            .await;
        });
        reached.wait_for(|now| now.caller.is_some()).await.ok()?;
        Some((reached, work))
    }

    async fn called(now: Reached, within: Duration, arguments: &str) -> End {
        let (_stop, stopping) = watch::channel(None);
        let request = Call {
            tool: "echo".to_owned(),
            arguments: arguments.to_owned(),
        };
        call(now, request, within, stopping).await
    }

    /// Makes so many calls at once and returns how many were done.
    async fn done(busy: bool, calls: usize) -> Option<usize> {
        let fake = Arc::new(Fake {
            busy,
            ..Fake::default()
        });
        let (reached, _work) = followed(fake, POLL).await?;
        let now = reached.borrow().clone();
        let mut all = JoinSet::new();
        for _ in 0..calls {
            let now = now.clone();
            all.spawn(async move {
                called(now, Duration::from_secs(20), "{}").await.outcome == Outcome::Done
            });
        }
        let ends = all.join_all().await;
        Some(ends.into_iter().filter(|done| *done).count())
    }

    #[tokio::test]
    async fn a_list_that_is_not_answered_does_not_break_off_a_call() {
        assert_eq!(done(true, 1).await, Some(1));
    }

    #[tokio::test]
    async fn calls_do_not_keep_the_list_from_being_asked_for() {
        assert_eq!(done(false, 20).await, Some(20));
    }

    #[tokio::test]
    async fn a_call_that_was_stopped_before_it_left_is_not_sent() {
        let fake = Arc::new(Fake::default());
        let Some((reached, _work)) = followed(fake.clone(), POLL).await else {
            panic!("the server is not reached");
        };
        let now = reached.borrow().clone();
        for why in [Why::Stopped, Why::Halt] {
            let (_stop, stopping) = watch::channel(Some(why));
            let request = Call {
                tool: "echo".to_owned(),
                arguments: "{}".to_owned(),
            };
            let end = super::call(now.clone(), request, Duration::from_secs(20), stopping).await;
            assert_eq!((end.outcome, end.why), (Outcome::Stopped, why));
        }
        assert_eq!(fake.running.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn no_answer_in_time_is_unknown() {
        let Some((reached, _work)) = followed(Arc::default(), POLL).await else {
            panic!("the server is not reached");
        };
        let now = reached.borrow().clone();
        let end = called(now, Duration::from_millis(200), "{}").await;
        assert_eq!((end.outcome, end.why), (Outcome::Unknown, Why::NoAnswer));
    }

    #[tokio::test]
    async fn a_server_that_goes_away_is_tried_again() {
        let fake = Arc::new(Fake::default());
        let Some((mut reached, _work)) = followed(fake.clone(), POLL).await else {
            panic!("the server is not reached");
        };
        for away in [true, false] {
            fake.gone.store(away, Ordering::SeqCst);
            let told = reached.wait_for(|now| now.caller.is_none() == away);
            let told = timeout(Duration::from_secs(20), told).await;
            assert!(matches!(told, Ok(Ok(_))), "away: {away}");
        }
    }

    /// Never in a test: what brings a list then is the server's word alone.
    const NEVER: Duration = Duration::from_secs(3600);

    #[tokio::test]
    async fn an_answer_that_is_too_long_to_read_is_unknown() {
        let Some((reached, _work)) = followed(Arc::default(), POLL).await else {
            panic!("the server is not reached");
        };
        let now = reached.borrow().clone();
        let arguments = format!(r#"{{"bytes":{}}}"#, 65 << 20);
        let end = called(now, Duration::from_secs(60), &arguments).await;
        assert_eq!((end.outcome, end.why), (Outcome::Unknown, Why::Unspecified));
    }

    #[tokio::test]
    async fn a_change_that_the_server_says_brings_the_new_list() {
        let Some((mut reached, _work)) = followed(Arc::default(), NEVER).await else {
            panic!("the server is not reached");
        };
        let now = reached.borrow().clone();
        let end = called(now, Duration::from_secs(20), r#"{"change":true}"#).await;
        assert_eq!(end.outcome, Outcome::Done);
        let grown = reached.wait_for(|now| now.list.as_ref().is_some_and(|l| l.tools.len() == 2));
        assert!(matches!(
            timeout(Duration::from_secs(20), grown).await,
            Ok(Ok(_))
        ));
    }

    #[tokio::test]
    async fn a_server_that_keeps_saying_it_changed_is_not_asked_without_end() {
        let fake = Arc::new(Fake {
            restless: true,
            ..Fake::default()
        });
        let Some((_reached, _work)) = followed(fake.clone(), NEVER).await else {
            panic!("the server is not reached");
        };
        sleep(LIST_GAP * 7 / 2).await;
        let lists = fake.lists.load(Ordering::SeqCst);
        assert!((2..=5).contains(&lists), "{lists} lists");
    }

    #[tokio::test]
    async fn the_end_of_a_call_that_broke_off_holds_nothing_of_the_address() {
        let Some((reached, _work)) = followed(Arc::default(), POLL).await else {
            panic!("the server is not reached");
        };
        let now = reached.borrow().clone();
        let end = called(now, Duration::from_secs(20), r#"{"drop":true}"#).await;
        assert_eq!(
            (end.outcome, end.text.as_str()),
            (Outcome::Unknown, "the call was broken off")
        );
        assert!(end.detail.is_empty());
    }
}
