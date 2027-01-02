//! `body` with the real core and sandbox and the fake brain. It needs `adam-core-linux` and
//! `adam-sandbox` built beside this program, as a test of the workspace builds them.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    CancelRequest, ConfigureRequest, GetStatusRequest, Host, KindPackage, Plugin,
    ReadEventsRequest, SayRequest, Spec, event::Data, read_events_response::Message as Read,
};
use adam_contract::core::v1beta1::{Box as Contents, Folder, Program};
use adam_contract::text::v1beta2::Heard;
use prost::Message as _;
use rustix::process::{Pid, test_kill_process_group};
use sha2::{Digest as _, Sha256};
use tonic::transport::{Channel, Endpoint};

const BODY: &str = env!("CARGO_BIN_EXE_adam-conformance-link");
const TEXT: &[u8] = include_bytes!("../../../../contract/kinds/packages/text.v1beta2.binpb");
const COMMAND: &[u8] = include_bytes!("../../../../contract/kinds/packages/command.v1beta2.binpb");
const FILES: &[u8] = include_bytes!("../../../../contract/kinds/packages/files.v1beta2.binpb");

fn beside(name: &str) -> PathBuf {
    let path = Path::new(BODY).with_file_name(name);
    assert!(
        path.is_file(),
        "build {name} first: {} is not there",
        path.display()
    );
    path
}

fn program(path: &Path, arguments: &[&str]) -> Program {
    Program {
        path: path.display().to_string(),
        digest: Sha256::digest(fs::read(path).unwrap()).to_vec().into(),
        arguments: arguments.iter().map(ToString::to_string).collect(),
    }
}

fn spec(work: &Path) -> Spec {
    let folder = Folder {
        source: work.display().to_string(),
        target: "/work".to_owned(),
        writable: true,
    };
    let desk = Plugin {
        name: "desk".to_owned(),
        program: Some(program(&beside("adam-host"), &[])),
        ..Plugin::default()
    };
    let shell = Plugin {
        name: "shell".to_owned(),
        program: Some(program(&beside("adam-sandbox"), &[])),
        command_box: Some(Contents {
            folders: vec![folder],
            ..Contents::default()
        }),
        ..Plugin::default()
    };
    let mind = Plugin {
        name: "mind".to_owned(),
        program: Some(program(Path::new(BODY), &["fake", "brain"])),
        remembers: true,
        ..Plugin::default()
    };
    Spec {
        name: "demo".to_owned(),
        plugins: vec![desk, shell, mind],
        kinds: [TEXT, COMMAND, FILES]
            .map(|package| KindPackage {
                package: package.to_vec().into(),
            })
            .into(),
        host: Some(Host {
            from: "desk".to_owned(),
            trusted_sources: vec!["person".to_owned()],
            ..Host::default()
        }),
        ..Spec::default()
    }
}

/// The body, ended by a signal that it cannot catch.
struct Body(Child);

impl Body {
    fn start(folder: &Path) -> Self {
        let child = Command::new(BODY)
            .args(["body", "--core"])
            .arg(beside("adam-core-linux"))
            .arg("--dir")
            .arg(folder)
            .stdin(Stdio::null())
            .spawn()
            .unwrap();
        Self(child)
    }
}

impl Drop for Body {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn client_of(folder: &Path) -> BodyServiceClient<Channel> {
    let address = format!("unix:{}", folder.join("body.sock").display());
    BodyServiceClient::new(Endpoint::from_shared(address).unwrap().connect_lazy())
}

async fn until<T>(mut tried: impl AsyncFnMut() -> Option<T>) -> T {
    let trying = async {
        loop {
            if let Some(done) = tried().await {
                return done;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), trying)
        .await
        .expect("it did not come to that")
}

async fn say(client: &mut BodyServiceClient<Channel>, key: &str, said: &str) {
    let request = SayRequest {
        key: key.to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: said.to_owned(),
            ..Heard::default()
        }),
    };
    client.say(request).await.unwrap();
}

/// Waits until the computer of the body has been registered.
async fn attached(client: &mut BodyServiceClient<Channel>) {
    let request = ReadEventsRequest {
        after: 0,
        types: Vec::new(),
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    let reading = async {
        loop {
            let next = events.message().await.unwrap().unwrap();
            if let Some(Read::Event(event)) = next.message
                && let Some(Data::Unit(unit)) = event.data
                && unit.unit == "shell/shell"
                && unit.registered
            {
                return;
            }
        }
    };
    let read = tokio::time::timeout(Duration::from_secs(60), reading).await;
    assert!(read.is_ok(), "the computer is not there");
}

/// The answers that were said since the body began, once there are `count`.
async fn answers(client: &mut BodyServiceClient<Channel>, count: usize) -> Vec<String> {
    let mut answers = Vec::new();
    let reading = async {
        let request = ReadEventsRequest {
            after: 0,
            types: Vec::new(),
        };
        let mut events = client.read_events(request).await.unwrap().into_inner();
        while answers.len() < count {
            let next = events.message().await.unwrap().unwrap();
            let Some(Read::Event(event)) = next.message else {
                continue;
            };
            if let Some(Data::Said(said)) = event.data
                && let Some(words) = said.say
                && words.text.starts_with("done")
            {
                answers.push(words.text);
            }
        }
    };
    let read = tokio::time::timeout(Duration::from_secs(60), reading).await;
    assert!(read.is_ok(), "answers so far: {answers:?}");
    answers
}

#[tokio::test]
async fn a_body_with_no_boxes_does_a_command_and_goes_on_after_a_new_start() {
    let folder = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let body = Body::start(folder.path());
    let mut client = client_of(folder.path());
    let configure = ConfigureRequest {
        spec: spec(work.path()).encode_to_vec().into(),
        replaces: 0,
    };
    until(async || client.configure(configure.clone()).await.ok()).await;
    attached(&mut client).await;

    say(&mut client, "one", "From a person:\nrun echo hello").await;
    let first = "done\nheard: From a person:\nexit 0: hello";
    assert_eq!(answers(&mut client, 1).await, [first]);

    // Ended in the middle of a command: what was done is not done again, and the rest is done.
    say(
        &mut client,
        "two",
        "run echo once >> runs; echo $$ > shell; touch began; sleep 60\nrun echo after >> runs",
    )
    .await;
    until(async || work.path().join("began").exists().then_some(())).await;
    drop(body);
    let _body = Body::start(folder.path());
    let mut client = client_of(folder.path());
    let status = GetStatusRequest::default();
    until(async || client.get_status(status).await.ok()).await;
    // The new body serves only when all that the one before it started is gone.
    let shell = fs::read_to_string(work.path().join("shell")).unwrap();
    let shell = Pid::from_raw(shell.trim().parse().unwrap()).unwrap();
    assert!(
        test_kill_process_group(shell).is_err(),
        "the command of the body that ended goes on"
    );
    let answered = answers(&mut client, 2).await;
    assert!(
        answered[1].starts_with("done\n") && answered[1].ends_with("exit 0:"),
        "{answered:?}"
    );
    let runs = fs::read_to_string(work.path().join("runs")).unwrap();
    assert_eq!(runs, "once\nafter\n");

    // A cancel stops the line at work, and the ones after it do not begin.
    say(
        &mut client,
        "three",
        "run touch held; sleep 60\nrun touch never",
    )
    .await;
    until(async || work.path().join("held").exists().then_some(())).await;
    let cancel = CancelRequest {
        key: "four".to_owned(),
        ..CancelRequest::default()
    };
    client.cancel(cancel).await.unwrap();
    say(&mut client, "five", "say still here\nrun echo again").await;
    let answered = answers(&mut client, 3).await;
    assert_eq!(answered[2], "done\ndone\nexit 0: again");
    assert!(!work.path().join("never").exists());
}
