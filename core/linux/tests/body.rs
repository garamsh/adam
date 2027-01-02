//! A host over `body.sock`: it halts the body, reads the status and resumes, and the halt outlives the core.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::path::Path;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    GetStatusRequest, HaltRequest, ResumeRequest, SayRequest, Status,
};
use adam_core_linux::body::serve;
use adam_core_linux::way::{Remote, Run};
use tonic::Code;
use tonic::transport::Channel;

struct Core {
    remote: Remote,
    run: JoinHandle<()>,
    server: tokio::task::JoinHandle<()>,
}

impl Core {
    async fn start(folder: &Path) -> (Self, BodyServiceClient<Channel>) {
        let run = Run::open(folder, Vec::new()).unwrap();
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
