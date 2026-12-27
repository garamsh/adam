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
    ConfigureRequest, Event, GetStatusRequest, HaltRequest, ReadEventsRequest, SayRequest,
    Status as BodyStatus, read_events_response::Message,
};
use adam_contract::text::v1alpha1::Heard;
use adam_core::body::{Serving, serve};
use adam_core::host::{self, Call, Events, Failed, Found, Inbox};
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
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
}

impl Log {
    fn new(first: u64, last: u64) -> Arc<Self> {
        Arc::new(Self {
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
                source: "x".repeat(64 * 1024),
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
