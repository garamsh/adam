//! A host over `body.sock`: it halts the body, reads the status and resumes, and the halt outlives the core.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::input::What;
use adam_contract::body::v1beta1::{
    CancelRequest, ConfigureRequest, GetStatusRequest, HaltRequest, Host, Plugin,
    ReadEventsRequest, ResumeRequest, SayRequest, Spec, Status, event::Data,
    read_events_response::Message as Read,
};
use adam_contract::core::v1beta1::Trust;
use adam_contract::text::v1beta2::Heard;
use adam_core_linux::body::spec::Part;
use adam_core_linux::body::{self, serve};
use adam_core_linux::parts::{self, Starter};
use adam_core_linux::way::{Remote, Run};
use prost::Message as _;
use tokio::sync::mpsc;
use tonic::Code;
use tonic::transport::Channel;

struct Core {
    remote: Remote,
    run: JoinHandle<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Core {
    async fn start(folder: &Path) -> (Self, BodyServiceClient<Channel>) {
        let run = Run::open(folder, body::kinds).unwrap();
        let (remote, id) = (run.remote(), run.id());
        let run = thread::spawn(move || run.run(|_| {}).unwrap());
        let socket = folder.join("body.sock");
        let (at, to) = (socket.clone(), remote.clone());
        let server = tokio::spawn(async move { serve(&at, to, id).await.unwrap() });
        let address = format!("unix:{}", socket.display());
        let client = loop {
            if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        (
            Self {
                remote,
                run,
                server,
            },
            client,
        )
    }

    async fn end(self) {
        self.server.abort();
        let _ = self.server.await;
        self.remote.end();
        self.run.join().unwrap();
    }
}

async fn status(client: &mut BodyServiceClient<Channel>) -> Status {
    let response = client.get_status(GetStatusRequest {}).await.unwrap();
    response.into_inner().status.unwrap()
}

#[tokio::test]
async fn a_halt_holds_over_a_restart_until_it_is_resumed() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    assert!(!status(&mut client).await.halt.unwrap().halted);
    let halt = HaltRequest {
        reason: "stop".to_owned(),
    };
    let number = client.halt(halt).await.unwrap().into_inner().number;
    let before = status(&mut client).await;
    assert!(before.halt.unwrap().halted);
    core.end().await;

    let (core, mut client) = Core::start(folder.path()).await;
    let after = status(&mut client).await;
    assert_ne!(after.run_id, before.run_id);
    assert_eq!(after.halt.unwrap().number, number);
    for never in [0, number + 1] {
        let refused = client.resume(ResumeRequest { number: never }).await;
        assert_eq!(
            refused.unwrap_err().code(),
            Code::InvalidArgument,
            "{never}"
        );
    }
    let again = HaltRequest::default();
    let newer = client.halt(again).await.unwrap().into_inner().number;
    let refused = client.resume(ResumeRequest { number }).await;
    assert_eq!(refused.unwrap_err().code(), Code::FailedPrecondition);
    assert!(status(&mut client).await.halt.unwrap().halted);

    let last = ResumeRequest { number: newer };
    let resumed = client.resume(last).await.unwrap().into_inner();
    assert!(!resumed.halt.unwrap().halted);
    // A halt that is over stays so, and the same call again says how it is: a newer one is not ended by it.
    let third = client.halt(HaltRequest::default()).await.unwrap();
    for over in [number, newer] {
        let again = client.resume(ResumeRequest { number: over }).await;
        let halt = again.unwrap().into_inner().halt.unwrap();
        assert!(
            halt.halted && halt.number == third.get_ref().number,
            "{over}"
        );
    }
    core.end().await;
}

/// Says which part starts and which ends.
struct Says(mpsc::UnboundedSender<String>);

struct Running(String, mpsc::UnboundedSender<String>);

impl Drop for Running {
    fn drop(&mut self) {
        // The test is over when nobody hears it.
        let _ = self.1.send(format!("end {}", self.0));
    }
}

impl Starter for Says {
    type Running = Running;

    fn start(&mut self, part: &Part) -> std::io::Result<Running> {
        let _ = self.0.send(format!("start {}", part.name));
        Ok(Running(part.name.clone(), self.0.clone()))
    }
}

fn spec(plugins: &[(&str, &str)], replaces: u64) -> ConfigureRequest {
    let plugins = plugins
        .iter()
        .map(|(name, key)| Plugin {
            name: (*name).to_owned(),
            key: (*key).to_owned(),
            remembers: !key.is_empty(),
            ..Plugin::default()
        })
        .collect();
    let spec = Spec {
        name: "demo".to_owned(),
        plugins,
        ..Spec::default()
    };
    ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces,
    }
}

#[tokio::test]
async fn a_spec_takes_parts_in_and_out_and_outlives_the_core() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let (says, mut said) = mpsc::unbounded_channel();
    let keeping = tokio::spawn(parts::keep(core.remote.configured(), Says(says)));
    assert_eq!(status(&mut client).await.revision, 0);

    let first = spec(&[("llm", "model"), ("desk", "")], 0);
    let revision = client.configure(first.clone()).await.unwrap();
    assert_eq!(revision.into_inner().revision, 1);
    assert_eq!(said.recv().await.unwrap(), "start llm");
    assert_eq!(said.recv().await.unwrap(), "start desk");
    // Asked again, as when the answer was lost.
    let again = ConfigureRequest {
        replaces: 7,
        ..first
    };
    let revision = client.configure(again).await.unwrap();
    assert_eq!(revision.into_inner().revision, 1);

    let stale = client.configure(spec(&[("llm", "model")], 7)).await;
    assert_eq!(stale.unwrap_err().code(), Code::FailedPrecondition);
    let wrong = client.configure(spec(&[("Not A Name", "")], 0)).await;
    assert_eq!(wrong.unwrap_err().code(), Code::InvalidArgument);

    let second = spec(&[("llm", "model"), ("arm", "")], 1);
    let revision = client.configure(second).await.unwrap();
    assert_eq!(revision.into_inner().revision, 2);
    assert_eq!(said.recv().await.unwrap(), "end desk");
    assert_eq!(said.recv().await.unwrap(), "start arm");
    // A host reads why a part of the spec has no unit. A part that remembers is no unit.
    let units = status(&mut client).await.units;
    let [arm] = &units[..] else {
        panic!("{units:?}");
    };
    assert_eq!((arm.unit.as_str(), arm.registered), ("arm", false));
    assert_eq!(arm.reason, "it is not attached yet");
    core.end().await;
    // With the core gone, the parts are ended.
    keeping.await.unwrap();
    let mut ended = vec![said.recv().await.unwrap(), said.recv().await.unwrap()];
    ended.sort();
    assert_eq!(ended, ["end arm", "end llm"]);

    let (core, mut client) = Core::start(folder.path()).await;
    assert_eq!(status(&mut client).await.revision, 2);
    let (says, mut said) = mpsc::unbounded_channel();
    let keeping = tokio::spawn(parts::keep(core.remote.configured(), Says(says)));
    assert_eq!(said.recv().await.unwrap(), "start llm");
    assert_eq!(said.recv().await.unwrap(), "start arm");
    core.end().await;
    keeping.await.unwrap();
}

async fn read(
    client: &mut BodyServiceClient<Channel>,
    after: u64,
    types: &[&str],
) -> tonic::Streaming<adam_contract::body::v1beta1::ReadEventsResponse> {
    let request = ReadEventsRequest {
        after,
        types: types.iter().map(|one| (*one).to_owned()).collect(),
    };
    client.read_events(request).await.unwrap().into_inner()
}

/// The next event: its number and what it says.
async fn next(
    events: &mut tonic::Streaming<adam_contract::body::v1beta1::ReadEventsResponse>,
) -> (u64, Data) {
    let next = tokio::time::timeout(Duration::from_secs(20), events.message());
    match next.await.unwrap().unwrap().unwrap().message.unwrap() {
        Read::Event(event) => (event.id, event.data.unwrap()),
        Read::Expired(expired) => panic!("expired, goes on after {}", expired.after),
    }
}

#[tokio::test]
async fn events_are_read_from_a_cursor_that_goes_on_after_a_restart() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let mut events = read(&mut client, 0, &[]).await;
    client
        .configure(spec(&[("llm", "model")], 0))
        .await
        .unwrap();
    let halt = HaltRequest {
        reason: "stop".to_owned(),
    };
    let number = client.halt(halt).await.unwrap().into_inner().number;
    let (first, data) = next(&mut events).await;
    assert!(matches!(data, Data::Spec(spec) if spec.revision == 1));
    let (second, data) = next(&mut events).await;
    assert!(matches!(data, Data::Halt(halt) if halt.halted && halt.number == number));
    assert_eq!((first, second), (1, 2));
    assert_eq!(status(&mut client).await.last_event, 2);
    drop(events);
    core.end().await;

    let (core, mut client) = Core::start(folder.path()).await;
    let mut halts = read(&mut client, 0, &["halt"]).await;
    assert_eq!(next(&mut halts).await.0, 2);
    client.resume(ResumeRequest { number }).await.unwrap();
    let (id, data) = next(&mut halts).await;
    assert!(matches!(data, Data::Halt(halt) if !halt.halted && halt.number == number));
    assert_eq!(id, 3);

    let mut ahead = read(&mut client, 100, &[]).await;
    match ahead.message().await.unwrap().unwrap().message.unwrap() {
        Read::Expired(expired) => assert_eq!(expired.after, 3),
        Read::Event(event) => panic!("event {}", event.id),
    }
    drop((halts, ahead));
    core.end().await;
}

fn say(key: &str, brain: &str) -> SayRequest {
    SayRequest {
        key: key.to_owned(),
        brain: brain.to_owned(),
        source: "person".to_owned(),
        heard: Some(Heard::default()),
    }
}

#[tokio::test]
async fn body_sock_is_the_users_alone() {
    let folder = tempfile::tempdir().unwrap();
    let (core, _client) = Core::start(folder.path()).await;

    let socket = std::fs::metadata(folder.path().join("body.sock")).unwrap();

    assert_eq!(socket.permissions().mode() & 0o777, 0o600);
    core.end().await;
}

#[tokio::test]
async fn a_file_that_is_no_socket_is_left_and_nothing_is_served() {
    let folder = tempfile::tempdir().unwrap();
    let run = Run::open(folder.path(), body::kinds).unwrap();
    let path = folder.path().join("body.sock");
    std::fs::write(&path, "of somebody").unwrap();

    let serving = serve(&path, run.remote(), run.id());
    let refused = tokio::time::timeout(Duration::from_secs(10), serving).await;

    assert!(matches!(refused, Ok(Err(_))), "it is served");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "of somebody");
}

#[tokio::test]
async fn what_the_host_says_is_trusted_only_from_a_source_that_the_spec_names() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let mut configure = spec(&[("llm", "model")], 0);
    let mut demo = Spec::decode(configure.spec.clone()).unwrap();
    demo.host = Some(Host {
        to: "llm".to_owned(),
        trusted_sources: vec!["person".to_owned()],
        ..Host::default()
    });
    configure.spec = demo.encode_to_vec().into();
    client.configure(configure).await.unwrap();
    client.say(say("a", "")).await.unwrap();
    let web = SayRequest {
        source: "web".to_owned(),
        ..say("b", "")
    };
    client.say(web).await.unwrap();

    let mut inputs = read(&mut client, 0, &["input"]).await;

    for (source, trust) in [("person", Trust::Trusted), ("web", Trust::Untrusted)] {
        let (_, data) = next(&mut inputs).await;
        let Data::Input(taken) = data else {
            panic!("{data:?}");
        };
        let Some(What::Said(said)) = taken.input.unwrap().what else {
            panic!("not what was said");
        };
        assert_eq!((said.source.as_str(), said.trust()), (source, trust));
    }
    drop(inputs);
    core.end().await;
}

#[tokio::test]
async fn what_is_said_is_taken_once_and_outlives_the_core() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let refused = client.say(say("a", "")).await.unwrap_err();
    assert_eq!(refused.code(), Code::FailedPrecondition);
    client
        .configure(spec(&[("llm", "model")], 0))
        .await
        .unwrap();

    let first = client.say(say("a", "")).await.unwrap().into_inner().input;
    let again = client
        .say(say("a", "llm"))
        .await
        .unwrap()
        .into_inner()
        .input;
    assert_eq!(first, again);
    let refused = client.say(say("b", "nobody")).await.unwrap_err();
    assert_eq!(refused.code(), Code::NotFound);
    let refused = client.say(say("", "")).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument);
    assert!(!status(&mut client).await.idle);
    let mut inputs = read(&mut client, 0, &["input"]).await;
    let (_, data) = next(&mut inputs).await;
    let Data::Input(taken) = data else {
        panic!("{data:?}");
    };
    assert_eq!(
        (taken.brain.as_str(), taken.input.unwrap().number),
        ("llm", first)
    );
    drop(inputs);
    core.end().await;

    let (core, mut client) = Core::start(folder.path()).await;
    let again = client.say(say("a", "")).await.unwrap().into_inner().input;
    assert_eq!(first, again);
    let mut other = say("a", "");
    other.heard = Some(Heard {
        text: "something else".to_owned(),
        ..Heard::default()
    });
    let refused = client.say(other.clone()).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument);
    let cancel = CancelRequest {
        key: "stop".to_owned(),
        ..CancelRequest::default()
    };
    let cancelled = client
        .cancel(cancel.clone())
        .await
        .unwrap()
        .into_inner()
        .input;
    assert!(cancelled > first);
    core.end().await;

    // Both keys are known after another start.
    let (core, mut client) = Core::start(folder.path()).await;
    let refused = client.say(other).await.unwrap_err();
    assert_eq!(refused.code(), Code::InvalidArgument);
    let again = client.cancel(cancel).await.unwrap().into_inner().input;
    assert_eq!(again, cancelled);
    core.end().await;
}
