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
    Event, GetStatusRequest, HaltRequest, ReadEventsRequest, SayRequest, Status as BodyStatus,
    read_events_response::Message,
};
use adam_contract::text::v1alpha1::Heard;
use adam_core::body::{Call, EventLog, Read, Serving, WAITING_CALLS, serve};
use hyper_util::rt::TokioIo;
use tempfile::TempDir;
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::timeout;
use tonic::transport::{Channel, Endpoint, Uri};
use tonic::{Code, Status};

/// No step of a test takes longer.
const WITHIN: Duration = Duration::from_secs(30);

/// Events numbered from `first` to the last one told, each with a large source.
struct Log {
    first: u64,
    last: watch::Sender<u64>,
    /// How many events were read from the log.
    read: AtomicU64,
}

impl Log {
    fn new(first: u64, last: u64) -> Arc<Self> {
        Arc::new(Self {
            first,
            last: watch::Sender::new(last),
            read: AtomicU64::new(0),
        })
    }
}

impl EventLog for Log {
    fn read(&self, after: u64, most: usize) -> Result<Read, Status> {
        let last = *self.last.borrow();
        if after > last || after + 1 < self.first {
            return Ok(Read::Expired(self.first - 1));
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
        Ok(Read::Events(events))
    }

    fn last(&self) -> watch::Receiver<u64> {
        self.last.subscribe()
    }
}

struct Body {
    folder: TempDir,
    serving: Serving,
}

impl Body {
    fn new(log: Arc<Log>) -> Self {
        let folder = TempDir::new().unwrap();
        let serving = serve(folder.path(), log).unwrap();
        Self { folder, serving }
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

    let _serving = serve(folder.path(), Log::new(1, 0)).unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    std::os::unix::net::UnixStream::connect(&path).unwrap();
}

#[tokio::test]
async fn a_halt_reaches_the_core_while_other_calls_fill_their_queue() {
    let mut body = Body::new(Log::new(1, 0));
    let host = body.host().await;
    // One more than the queue holds, and the core takes none of them.
    for number in 0..=WAITING_CALLS {
        let mut host = host.clone();
        tokio::spawn(async move { host.say(say(&number.to_string())).await });
    }
    timeout(WITHIN, async {
        while body.serving.calls.len() < WAITING_CALLS {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();

    let mut caller = host.clone();
    let answer = tokio::spawn(async move { caller.halt(HaltRequest::default()).await });
    let halt = timeout(WITHIN, body.serving.halts.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(halt.reply.send(Ok(7)).is_ok());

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

    let later = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        log.last.send_replace(41);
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
    let Some(Call::Status(reply)) = timeout(WITHIN, body.serving.calls.recv()).await.unwrap()
    else {
        panic!("the core is not asked for its status");
    };
    let status = BodyStatus {
        run_id: "run".to_owned(),
        ..BodyStatus::default()
    };
    assert!(reply.send(Ok(status)).is_ok());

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
    assert_eq!(body.serving.calls.len(), 0);
}

#[tokio::test]
async fn a_core_that_is_gone_is_unavailable() {
    let body = Body::new(Log::new(1, 0));
    let mut host = body.host().await;
    let Body {
        folder,
        mut serving,
    } = body;
    serving.calls.close();

    let refused = host.get_status(GetStatusRequest {}).await.unwrap_err();

    assert_eq!(refused.code(), Code::Unavailable);
    drop(folder);
}
