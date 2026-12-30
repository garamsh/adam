// Says to clippy that the helpers here are test code too.
#![cfg(test)]
#![cfg(target_os = "linux")]

//! The server of the Body contract, with the test as the core and as the host.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::{
    CancelRequest, ConfigureRequest, Event, GetStatusRequest, HaltRequest, Plugin,
    ReadEventsRequest, Route, SayRequest, Spec, Status as BodyStatus, plugin,
    read_events_response::Message,
};
use adam_contract::core::v1alpha1::{Box as Contents, Folder, Program, Secret};
use adam_contract::text::v1alpha1::{Attachment, Heard};
use adam_core::body::{Serving, serve};
use adam_core::host::{self, Call, Events, Failed, Found, Inbox};
use hyper_util::rt::TokioIo;
use prost::Message as _;
use tempfile::TempDir;
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::time::timeout;
use tonic::Code;
use tonic::transport::{Channel, Endpoint, Uri};

/// No step of a test takes longer.
const WITHIN: Duration = Duration::from_secs(30);

/// Calls that the core's channel holds.
const WAITING_CALLS: usize = 64;

/// Events numbered from `first` to the last one told, each with a large source.
struct Log {
    first: u64,
    last: AtomicU64,
    /// How many events were read from the log.
    read: AtomicU64,
    /// The bytes that make each event large.
    bytes: usize,
}

impl Log {
    fn new(first: u64, last: u64) -> Arc<Self> {
        Self::of(first, last, 64 * 1024)
    }

    fn of(first: u64, last: u64, bytes: usize) -> Arc<Self> {
        Arc::new(Self {
            bytes,
            first,
            last: AtomicU64::new(last),
            read: AtomicU64::new(0),
        })
    }
}

impl Events for Log {
    fn after(&self, after: u64, most: usize) -> Result<Found, Failed> {
        let last = self.last.load(Ordering::SeqCst);
        if after > last || after + 1 < self.first {
            return Ok(Found::Expired {
                after: self.first - 1,
            });
        }
        let events: Vec<_> = (after + 1..=last)
            .take(most)
            .map(|id| Event {
                id,
                source: "x".repeat(self.bytes),
                r#type: if id % 2 == 0 { "said" } else { "halt" }.to_owned(),
                ..Event::default()
            })
            .collect();
        self.read.fetch_add(events.len() as u64, Ordering::SeqCst);
        Ok(Found::Kept(events))
    }
}

struct Body {
    folder: TempDir,
    /// The core's end.
    core: Inbox,
    _serving: Serving,
}

impl Body {
    fn new(log: Arc<Log>) -> Self {
        let folder = TempDir::new().unwrap();
        let last = log.last.load(Ordering::SeqCst);
        let (host, core) = host::channel(log);
        core.last_event.send_replace(last);
        let serving = serve(folder.path(), host).unwrap();
        Self {
            folder,
            core,
            _serving: serving,
        }
    }

    fn socket(&self) -> PathBuf {
        self.folder.path().join("body.sock")
    }

    async fn host(&self) -> BodyServiceClient<Channel> {
        let path = self.socket();
        let channel =
            Endpoint::try_from("http://body")
                .unwrap()
                .connect_with_connector(tower::service_fn(move |_: Uri| {
                    let path = path.clone();
                    async move {
                        Ok::<_, std::io::Error>(TokioIo::new(UnixStream::connect(path).await?))
                    }
                }))
                .await
                .unwrap();
        BodyServiceClient::new(channel)
    }
}

fn say(key: &str) -> SayRequest {
    SayRequest {
        key: key.to_owned(),
        source: "person".to_owned(),
        heard: Some(Heard::default()),
        ..SayRequest::default()
    }
}

async fn ids(body: &Body, after: u64, count: usize) -> Vec<u64> {
    let request = ReadEventsRequest {
        after,
        types: Vec::new(),
    };
    let mut stream = body
        .host()
        .await
        .read_events(request)
        .await
        .unwrap()
        .into_inner();
    let mut ids = Vec::new();
    while ids.len() < count {
        let next = timeout(WITHIN, stream.message()).await.unwrap().unwrap();
        match next.unwrap().message.unwrap() {
            Message::Event(event) => ids.push(event.id),
            Message::Expired(expired) => panic!("expired: {expired:?}"),
        }
    }
    ids
}

#[tokio::test]
async fn the_socket_is_the_users_alone_and_takes_the_place_of_an_old_one() {
    let folder = TempDir::new().unwrap();
    let path = folder.path().join("body.sock");
    drop(std::os::unix::net::UnixListener::bind(&path).unwrap());

    let (host, _core) = host::channel(Log::new(1, 0));
    let _serving = serve(folder.path(), host).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    std::os::unix::net::UnixStream::connect(&path).unwrap();
}

#[tokio::test]
async fn a_halt_reaches_the_core_while_other_calls_fill_their_queue() {
    let mut body = Body::new(Log::new(1, 0));
    let host = body.host().await;
    // As many as may wait, and the core takes none of them.
    for number in 0..WAITING_CALLS {
        let mut host = host.clone();
        tokio::spawn(async move { host.say(say(&number.to_string())).await });
    }
    timeout(WITHIN, async {
        while body.core.calls.len() < WAITING_CALLS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let mut one_more = host.clone();
    let refused = timeout(WITHIN, one_more.say(say("one more")))
        .await
        .unwrap();
    assert_eq!(refused.unwrap_err().code(), Code::Unavailable);

    let mut caller = host.clone();
    let answer = tokio::spawn(async move { caller.halt(HaltRequest::default()).await });
    let halt = timeout(WITHIN, body.core.halts.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(halt.answer.send(Ok(7)).is_ok());

    let number = timeout(WITHIN, answer).await.unwrap().unwrap().unwrap();
    assert_eq!(number.into_inner().number, 7);
}

#[tokio::test]
async fn a_host_that_does_not_read_its_events_has_only_a_few_read_for_it() {
    let log = Log::new(1, 10_000);
    let body = Body::new(Arc::clone(&log));
    let request = ReadEventsRequest::default();
    let _stream = body.host().await.read_events(request).await.unwrap();

    // Until nothing more is read for a while.
    let mut read = 0;
    timeout(WITHIN, async {
        loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let now = log.read.load(Ordering::SeqCst);
            if now > 0 && now == read {
                break;
            }
            read = now;
        }
    })
    .await
    .unwrap();

    assert!(read < 200, "{read} events were read");
}

#[tokio::test]
async fn hosts_that_do_not_read_large_events_hold_up_no_other_host() {
    let log = Log::of(1, 10, 8 << 20);
    let body = Body::new(Arc::clone(&log));
    let mut unread = Vec::new();
    for _ in 0..3 {
        let mut host = body.host().await;
        let stream = host.read_events(ReadEventsRequest::default()).await;
        unread.push((host, stream.unwrap()));
    }
    // They have taken all that they can when nothing more is read for them.
    let mut read = 0;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = log.read.load(Ordering::SeqCst);
        if now == read {
            break;
        }
        read = now;
    }

    for (types, ids) in [
        (vec![], (1..=10).collect::<Vec<u64>>()),
        (vec!["halt".to_owned()], vec![1, 3, 5, 7, 9]),
    ] {
        let mut host = body.host().await.max_decoding_message_size(16 << 20);
        let request = ReadEventsRequest { after: 0, types };
        let mut stream = host.read_events(request).await.unwrap().into_inner();
        for id in ids {
            let next = timeout(WITHIN, stream.message()).await;
            let next = next.expect("an event").unwrap().unwrap();
            let Some(Message::Event(event)) = next.message else {
                panic!("an event: {next:?}");
            };
            assert_eq!(event.id, id);
        }
    }
}

#[tokio::test]
async fn a_host_that_comes_again_goes_on_after_its_cursor_and_gets_what_comes() {
    let log = Log::new(1, 40);
    let body = Body::new(Arc::clone(&log));
    assert_eq!(ids(&body, 0, 3).await, [1, 2, 3]);
    let told = body.core.last_event.clone();

    let later = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        log.last.store(41, Ordering::SeqCst);
        told.send_replace(41);
    });

    assert_eq!(ids(&body, 38, 3).await, [39, 40, 41]);
    later.await.unwrap();
}

#[tokio::test]
async fn a_cursor_that_is_not_kept_is_answered_with_the_body_as_it_is() {
    let mut body = Body::new(Log::new(10, 11));
    let mut host = body.host().await;
    let mut stream = host
        .read_events(ReadEventsRequest::default())
        .await
        .unwrap()
        .into_inner();
    let asked = timeout(WITHIN, body.core.calls.recv()).await.unwrap();
    let Some(Call::Status { answer }) = asked else {
        panic!("the core is not asked for its status");
    };
    let status = BodyStatus {
        run_id: "run".to_owned(),
        ..BodyStatus::default()
    };
    assert!(answer.send(Ok(status)).is_ok());

    let first = timeout(WITHIN, stream.message()).await.unwrap().unwrap();
    let Some(Message::Expired(expired)) = first.unwrap().message else {
        panic!("no expired");
    };
    assert_eq!(expired.after, 9);
    assert_eq!(expired.status.unwrap().run_id, "run");
    let next = timeout(WITHIN, stream.message()).await.unwrap().unwrap();
    assert!(matches!(next.unwrap().message, Some(Message::Event(event)) if event.id == 10));
}

#[tokio::test]
async fn a_call_that_cannot_hold_does_not_reach_the_core() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;

    let refused = host.say(say("")).await.unwrap_err();

    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(body.core.calls.len(), 0);
}

#[tokio::test]
async fn what_the_core_says_is_the_status_code_of_the_contract() {
    let mut body = Body::new(Log::new(1, 0));
    let host = body.host().await;
    for (failed, code) in [
        (Failed::Invalid("no".to_owned()), Code::InvalidArgument),
        (
            Failed::Precondition("no".to_owned()),
            Code::FailedPrecondition,
        ),
        (Failed::DiskFull, Code::ResourceExhausted),
        (Failed::Unavailable("no".to_owned()), Code::Unavailable),
    ] {
        let mut caller = host.clone();
        let answered = tokio::spawn(async move { caller.say(say("k")).await });
        let asked = timeout(WITHIN, body.core.calls.recv()).await.unwrap();
        let Some(Call::Say { answer, .. }) = asked else {
            panic!("the core is not asked");
        };
        assert!(answer.send(Err(failed)).is_ok());

        let refused = timeout(WITHIN, answered).await.unwrap().unwrap();
        assert_eq!(refused.unwrap_err().code(), code);
    }
}

#[tokio::test]
async fn a_core_that_is_gone_is_unavailable() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let Body {
        core,
        folder,
        _serving,
    } = body;
    drop(core);

    let refused = host.get_status(GetStatusRequest {}).await.unwrap_err();

    assert_eq!(refused.code(), Code::Unavailable);
    drop(folder);
}

/// Streams of events that the server holds at once.
const READERS: usize = 64;

#[tokio::test]
async fn a_host_that_is_gone_gives_up_its_place_among_those_that_read() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let mut streams = Vec::new();
    for _ in 0..READERS {
        let stream = host.read_events(ReadEventsRequest::default()).await;
        streams.push(stream.unwrap());
    }
    let full = host.read_events(ReadEventsRequest::default()).await;
    assert_eq!(full.unwrap_err().code(), Code::Unavailable);

    drop(streams);
    drop(host);

    let mut host = body.host().await;
    timeout(WITHIN, async {
        while host
            .read_events(ReadEventsRequest::default())
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_host_that_is_gone_before_its_answer_leaves_the_others_served() {
    let mut body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let gone = tokio::spawn(async move { host.say(say("k")).await });
    let asked = timeout(WITHIN, body.core.calls.recv()).await.unwrap();
    let Some(Call::Say { answer, .. }) = asked else {
        panic!("the core is not asked");
    };
    gone.abort();
    assert!(gone.await.unwrap_err().is_cancelled());
    // Nobody may be there to take it.
    drop(answer.send(Ok(1)));

    let mut host = body.host().await;
    let next = tokio::spawn(async move { host.halt(HaltRequest::default()).await });
    let halt = timeout(WITHIN, body.core.halts.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(halt.answer.send(Ok(2)).is_ok());
    let number = timeout(WITHIN, next).await.unwrap().unwrap().unwrap();
    assert_eq!(number.into_inner().number, 2);
}

#[tokio::test]
async fn a_request_that_is_too_large_does_not_reach_the_core() {
    let mut body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let spec = ConfigureRequest {
        spec: vec![0; (8 << 20) + 1].into(),
        replaces: 0,
    };
    let refused = host.configure(spec).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert_eq!(refused.message(), "the spec has more than 8 MiB");

    // More than a message of the contract may have, which the server does not read to its end.
    let halt = HaltRequest {
        reason: "x".repeat(17 << 20),
    };
    let refused = host.halt(halt).await.unwrap_err();
    assert_eq!(refused.code(), Code::OutOfRange, "{refused:?}");

    assert_eq!(body.core.calls.len() + body.core.halts.len(), 0);

    // A large one within the limit is taken.
    let halt = HaltRequest {
        reason: "x".repeat(5 << 20),
    };
    let taken = tokio::spawn(async move { host.halt(halt).await });
    let asked = timeout(WITHIN, body.core.halts.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(asked.answer.send(Ok(1)).is_ok());
    timeout(WITHIN, taken).await.unwrap().unwrap().unwrap();
}

fn secret(plugin: usize, at: usize) -> Secret {
    Secret {
        name: format!("secret-{at}"),
        placeholder: format!("placeholder-{plugin:04}-{at:04}"),
        ..Secret::default()
    }
}

fn plugin(name: &str, role: plugin::Role, contents: Contents) -> Plugin {
    Plugin {
        name: name.to_owned(),
        program: Some(Program {
            path: "/bin/true".to_owned(),
            digest: vec![0; 32].into(),
            ..Program::default()
        }),
        r#box: Some(contents),
        role: Some(role),
        ..Plugin::default()
    }
}

/// A spec with a brain and `connections` connections, each with `secrets` secrets in its box.
fn spec(connections: usize, secrets: usize) -> Spec {
    let brain = plugin::Role::Brain(Default::default());
    let mut spec = Spec {
        name: "body".to_owned(),
        plugins: vec![plugin("mind", brain, Contents::default())],
        ..Spec::default()
    };
    for number in 0..connections {
        let name = format!("desk-{number}");
        let contents = Contents {
            secrets: (0..secrets).map(|at| secret(number, at)).collect(),
            ..Contents::default()
        };
        let role = plugin::Role::Connection(Default::default());
        spec.plugins.push(plugin(&name, role, contents));
        spec.routes.push(Route {
            connection: name,
            brain: "mind".to_owned(),
            ..Route::default()
        });
    }
    spec
}

fn configure(spec: &Spec) -> ConfigureRequest {
    ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 0,
    }
}

async fn halted(body: &mut Body) {
    let mut host = body.host().await;
    let caller = tokio::spawn(async move { host.halt(HaltRequest::default()).await });
    let halt = timeout(WITHIN, body.core.halts.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(halt.answer.send(Ok(1)).is_ok());
    timeout(WITHIN, caller).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_halt_is_answered_while_a_spec_at_the_limits_is_checked() {
    let mut body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let request = configure(&spec(63, 64));
    let configured = tokio::spawn(async move { host.configure(request).await });

    halted(&mut body).await;

    let asked = timeout(WITHIN, body.core.calls.recv()).await.unwrap();
    let Some(Call::Configure { answer, .. }) = asked else {
        panic!("the spec at the limits does not reach the core");
    };
    assert!(answer.send(Ok(1)).is_ok());
    timeout(WITHIN, configured).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_spec_that_does_not_hold_is_refused_before_the_core() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let inside = body.folder.path().display().to_string();
    let mut opens_the_body = spec(1, 0);
    opens_the_body.plugins[1].r#box = Some(Contents {
        folders: vec![Folder {
            source: inside,
            target: "/work".to_owned(),
            ..Folder::default()
        }],
        ..Contents::default()
    });
    let mut private = spec(1, 0);
    private.plugins[1].r#box = Some(Contents {
        private_hosts: vec!["inner:80".to_owned()],
        ..Contents::default()
    });

    for (spec, said) in [
        (opens_the_body, "holds the body's folder"),
        (private, "private_hosts[0] is not one of the hosts"),
        (spec(64, 0), "plugins and host_connections: more than 64"),
        (spec(1, 65), "the secrets of a box: more than 64"),
    ] {
        let refused = timeout(WITHIN, host.configure(configure(&spec)))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument);
        assert!(refused.message().contains(said), "{}", refused.message());
    }

    assert_eq!(body.core.calls.len(), 0);
}

#[tokio::test]
async fn a_refusal_of_much_that_is_wrong_is_cut_and_says_how_much_more() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let mut wrong = spec(63, 64);
    for plugin in &mut wrong.plugins {
        for secret in &mut plugin.r#box.as_mut().unwrap().secrets {
            secret.placeholder.clear();
        }
    }

    let refused = timeout(WITHIN, host.configure(configure(&wrong)))
        .await
        .unwrap()
        .unwrap_err();

    assert_eq!(refused.code(), Code::InvalidArgument);
    assert!(refused.message().len() < 5 << 10);
    assert!(
        refused.message().ends_with(" more"),
        "{}",
        refused.message()
    );
}

fn heard(change: impl FnOnce(&mut Heard)) -> SayRequest {
    let mut request = say("k");
    change(request.heard.as_mut().unwrap());
    request
}

#[tokio::test]
async fn a_say_or_a_cancel_over_a_limit_does_not_reach_the_core() {
    let mut body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let attachment = |name: usize, data: usize| Attachment {
        name: "n".repeat(name),
        data: vec![0; data].into(),
        ..Attachment::default()
    };
    let mut long_source = say("k");
    long_source.source = "s".repeat(257);
    for request in [
        long_source.clone(),
        heard(|heard| heard.text = "t".repeat((1 << 20) + 1)),
        heard(|heard| heard.attachments = vec![attachment(1, 0); 65]),
        heard(|heard| heard.attachments = vec![attachment(1, (4 << 20) + 1); 2]),
        heard(|heard| heard.attachments = vec![attachment(257, 0)]),
    ] {
        let refused = timeout(WITHIN, host.say(request))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument);
    }
    for request in [
        CancelRequest::default(),
        CancelRequest {
            key: "k".to_owned(),
            reason: "r".repeat(4097),
            ..CancelRequest::default()
        },
    ] {
        let refused = timeout(WITHIN, host.cancel(request))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(refused.code(), Code::InvalidArgument);
    }
    assert_eq!(body.core.calls.len(), 0);

    // At the limit it is taken.
    long_source.source.pop();
    let said = tokio::spawn(async move { host.say(long_source).await });
    let asked = timeout(WITHIN, body.core.calls.recv()).await.unwrap();
    let Some(Call::Say { answer, .. }) = asked else {
        panic!("the core is not asked");
    };
    assert!(answer.send(Ok(1)).is_ok());
    timeout(WITHIN, said).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_long_reason_of_a_halt_is_cut_between_its_letters() {
    let mut body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let reason = format!("{}\u{e9}tail", "a".repeat(4095));
    let caller = tokio::spawn(async move { host.halt(HaltRequest { reason }).await });

    let halt = timeout(WITHIN, body.core.halts.recv())
        .await
        .unwrap()
        .unwrap();

    assert_eq!(halt.reason, "a".repeat(4095));
    assert!(halt.answer.send(Ok(1)).is_ok());
    timeout(WITHIN, caller).await.unwrap().unwrap().unwrap();
}

#[tokio::test]
async fn a_host_that_asks_for_types_gets_only_their_events() {
    let body = Body::new(Log::new(1, 6));
    let request = ReadEventsRequest {
        after: 0,
        types: vec!["said".to_owned()],
    };
    let mut stream = body
        .host()
        .await
        .read_events(request)
        .await
        .unwrap()
        .into_inner();

    for id in [2, 4, 6] {
        let next = timeout(WITHIN, stream.message()).await.unwrap().unwrap();
        let Some(Message::Event(event)) = next.unwrap().message else {
            panic!("no event");
        };
        assert_eq!(event.id, id);
    }
}

#[tokio::test]
async fn a_file_that_is_no_socket_is_left_and_nothing_is_served() {
    let folder = TempDir::new().unwrap();
    let path = folder.path().join("body.sock");
    std::fs::write(&path, "kept").unwrap();

    let (host, _core) = host::channel(Log::new(1, 0));
    assert!(serve(folder.path(), host).is_err());

    assert_eq!(std::fs::read_to_string(&path).unwrap(), "kept");
}

/// Reads until the other end closes the connection.
async fn closed(stream: &mut UnixStream) {
    let mut said = Vec::new();
    // A connection that was closed may also end with an error.
    drop(
        timeout(WITHIN, stream.read_to_end(&mut said))
            .await
            .unwrap(),
    );
}

#[tokio::test]
async fn the_end_of_the_serving_ends_the_connections() {
    let body = Body::new(Log::new(1, 0));
    let path = body.socket();
    let mut open = UnixStream::connect(&path).await.unwrap();
    let Body {
        _serving,
        folder,
        core,
    } = body;

    drop(_serving);

    closed(&mut open).await;
    timeout(WITHIN, async {
        while UnixStream::connect(&path).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    drop((folder, core));
}

/// Connections that the server holds at once.
const CONNECTIONS: usize = 256;

#[tokio::test]
async fn past_the_most_connections_a_new_one_still_halts_and_those_with_calls_stay() {
    let log = Log::new(1, 0);
    let mut body = Body::new(Arc::clone(&log));
    let mut streams = Vec::new();
    for _ in 0..READERS {
        let mut host = body.host().await;
        let stream = host.read_events(ReadEventsRequest::default()).await;
        streams.push(stream.unwrap().into_inner());
    }
    let mut idle = Vec::new();
    for _ in 0..CONNECTIONS {
        idle.push(UnixStream::connect(body.socket()).await.unwrap());
    }

    halted(&mut body).await;

    // The oldest that no call is on made room.
    closed(&mut idle[0]).await;
    log.last.store(1, Ordering::SeqCst);
    body.core.last_event.send_replace(1);
    let next = timeout(WITHIN, streams[0].message()).await.unwrap();
    assert!(next.unwrap().is_some());
}
