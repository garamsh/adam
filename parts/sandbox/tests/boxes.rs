//! The socket to the launcher, which the test plays.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::error::Error;
use std::time::Duration;

use adam_contract::launcher::v1beta2 as wire;
use adam_sandbox::boxes::{Away, Boxes};
use adam_sdk::channel::channel;
use tokio::net::UnixListener;
use tokio::time::timeout;

type Failed = Box<dyn Error>;

const SOON: Duration = Duration::from_secs(20);

fn look(key: &str) -> wire::sandbox_to_launcher::Request {
    wire::sandbox_to_launcher::Request::LookAtBox(wire::LookAtBox {
        name: Some(wire::BoxName {
            repeat_key: key.to_owned(),
            sending: 1,
        }),
    })
}

fn of(answer: Result<wire::launcher_to_sandbox::Message, Away>) -> Option<String> {
    match answer {
        Ok(wire::launcher_to_sandbox::Message::BoxState(state)) => {
            state.name.map(|name| name.repeat_key)
        }
        _ => None,
    }
}

#[tokio::test]
async fn each_gets_its_own_answer_and_the_launcher_is_reached_again() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("boxes.sock");
    let (boxes, _reaching) = Boxes::reach(path.clone(), |_| {});
    assert_eq!(boxes.ask(look("early")).await, Err(Away));

    let listener = UnixListener::bind(&path)?;
    let launcher = async {
        for round in 0..2 {
            let (socket, _) = listener.accept().await?;
            let (mut sender, mut receiver) = channel::<wire::LauncherToSandbox, _>(socket);
            if round == 1 {
                // Gone without an answer.
                receiver.receive().await?;
                continue;
            }
            let mut asked = Vec::<wire::SandboxToLauncher>::new();
            for _ in 0..2 {
                asked.push(receiver.receive().await?.ok_or("no request")?);
            }
            // The later one first.
            for request in asked.into_iter().rev() {
                let Some(wire::sandbox_to_launcher::Request::LookAtBox(look)) = request.request
                else {
                    return Err("another request".into());
                };
                let state = wire::BoxState {
                    name: look.name,
                    ..wire::BoxState::default()
                };
                sender
                    .send(&wire::LauncherToSandbox {
                        id: request.id,
                        message: Some(wire::launcher_to_sandbox::Message::BoxState(state)),
                    })
                    .await?;
            }
        }
        let (_socket, _) = listener.accept().await?;
        std::future::pending::<Result<(), Failed>>().await
    };
    let asking = async {
        boxes.wait().await;
        let (one, two) = tokio::join!(boxes.ask(look("one")), boxes.ask(look("two")));
        assert_eq!(of(one).as_deref(), Some("one"));
        assert_eq!(of(two).as_deref(), Some("two"));
        // The connection is closed after the round, and the one after it drops what is asked.
        tokio::time::sleep(Duration::from_millis(100)).await;
        boxes.wait().await;
        assert_eq!(boxes.ask(look("dropped")).await, Err(Away));
        Ok::<_, Failed>(())
    };
    timeout(SOON, async {
        tokio::select! {
            done = asking => done,
            failed = launcher => failed,
        }
    })
    .await?
}
