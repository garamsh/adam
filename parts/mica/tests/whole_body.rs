//! Rows of docs/architecture/failure.md, "What has to pass", that need the MICA connection with the whole body around
//! it. The body and what it needs are said in the harness of the core's tests, which names no provider of computers.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

#[path = "../../../core/linux/tests/harness/mod.rs"]
#[expect(dead_code, reason = "these rows kill only the connection")]
mod harness;

use std::fs;
use std::time::Duration;

use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::Outcome;

use harness::{Body, Far, until};

/// The MICA connection, with the fake of the node API that the tests of this part use.
const MICA: Far = Far {
    part: "adam-mica-link",
    server: "examples/fake-node",
    token: "placeholder",
    settings: &[("namespace", "team"), ("sandbox", "computer")],
};

/// What is done to the MICA connection while its command runs.
#[derive(Clone, Copy)]
enum Fault {
    Kill,
    /// It is stopped for longer than the command takes, and then goes on.
    Hang,
}

/// The MICA connection dies or hangs with the whole body around it: the command that runs on its
/// computer runs once and ends done, and what was said meanwhile is not lost.
async fn the_mica_connection(fault: Fault) {
    let mut body = Body::start_on(MICA).await;
    let work = body.work().to_str().unwrap().to_owned();
    let command =
        format!("run printf s >> {work}/started; sleep 5; printf 'once\\n' >> {work}/command.txt");
    body.say("first", &command).await;
    let started = body.work().join("started");
    until("the command", || started.exists()).await;
    let second =
        format!(r#"call write {{"path":"{work}/second.txt","content":"said-in-between"}}"#);
    body.say("second", &second).await;

    let connection = body.part("adam-mica-link").unwrap();
    let connection = rustix::process::Pid::from_raw(connection).unwrap();
    match fault {
        Fault::Kill => {
            rustix::process::kill_process(connection, rustix::process::Signal::KILL).unwrap();
        }
        Fault::Hang => {
            rustix::process::kill_process(connection, rustix::process::Signal::STOP).unwrap();
            tokio::time::sleep(Duration::from_secs(12)).await;
            // One that was taken for dead is gone by now.
            let _ = rustix::process::kill_process(connection, rustix::process::Signal::CONT);
        }
    }

    let mut command = None;
    let events = body
        .read_until(|data| match data {
            Data::ActionSent(sent) if command.is_none() => {
                command = Some(sent.repeat_key.clone());
                false
            }
            Data::ActionEnded(ended) => Some(&ended.repeat_key) == command.as_ref(),
            _ => false,
        })
        .await;
    assert!(
        matches!(events.last(), Some(Data::ActionEnded(ended))
            if ended.end.as_ref().is_some_and(|end| end.outcome() == Outcome::Done)),
        "the command did not end done"
    );
    body.idle().await;
    let written = body.work().join("second.txt");
    until("what was said meanwhile", || written.exists()).await;
    for (name, said) in [("started", "s"), ("command.txt", "once\n")] {
        let file = fs::read_to_string(body.work().join(name)).unwrap();
        assert_eq!(file, said, "the command runs once");
    }
    body.end().await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and the MICA connection with its fake node API"]
async fn the_mica_connection_is_killed() {
    the_mica_connection(Fault::Kill).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and the MICA connection with its fake node API"]
async fn the_mica_connection_hangs() {
    the_mica_connection(Fault::Hang).await;
}
