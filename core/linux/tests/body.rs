//! A host over `body.sock`: it halts the body, reads the status and resumes, and the halt outlives the core.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    ConfigureRequest, GetStatusRequest, HaltRequest, Plugin, ResumeRequest, SayRequest, Spec,
    Status,
};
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
    let other = ResumeRequest { number: number + 1 };
    let halt = client
        .resume(other)
        .await
        .unwrap()
        .into_inner()
        .halt
        .unwrap();
    assert!(
        halt.halted,
        "a number that is not the last one ended the halt"
    );
    let last = ResumeRequest { number };
    let halt = client
        .resume(last)
        .await
        .unwrap()
        .into_inner()
        .halt
        .unwrap();
    assert!(!halt.halted);
    core.end().await;
}

#[tokio::test]
async fn what_is_not_done_yet_says_so() {
    let folder = tempfile::tempdir().unwrap();
    let (core, mut client) = Core::start(folder.path()).await;
    let refused = client.say(SayRequest::default()).await.unwrap_err();
    assert_eq!(refused.code(), Code::Unimplemented);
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
