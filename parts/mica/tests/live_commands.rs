//! The `command` actions on a real MICA computer. Run by hand, with `--features live`.

#![cfg(feature = "live")]

mod real_computer;

use std::error::Error;
use std::time::Duration;

use adam_mica_link::command::{Cancelled, Event, Follow, Open, Outcome, Sending, Stop};
use adam_sdk::kinds::messages::command::start_end::How;
use adam_sdk::kinds::messages::command::{Signal, Start, StartFailureReason};

type Test = Result<(), Box<dyn Error>>;

fn script(script: &str) -> Start {
    Start {
        script: script.into(),
        ..Start::default()
    }
}

fn first(key: &str) -> Sending<'_> {
    Sending { key, number: 1 }
}

/// Reads until the output holds `text`, and gives the offset behind what was read.
async fn printed(follow: &mut Follow, text: &str) -> Result<u64, Box<dyn Error>> {
    let mut output = String::new();
    let mut behind = 0;
    while !output.contains(text) {
        match follow.next().await? {
            Event::Running(_) => {}
            Event::Output { offset, data } => {
                behind = offset + data.len() as u64;
                output.push_str(std::str::from_utf8(&data)?);
            }
            other => return Err(format!("ended before printing: {other:?}").into()),
        }
    }
    Ok(behind)
}

async fn ended(follow: &mut Follow) -> Result<(String, Outcome), Box<dyn Error>> {
    let mut output = Vec::new();
    loop {
        match follow.next().await? {
            Event::Running(_) => {}
            Event::Output { data, .. } => output.extend_from_slice(&data),
            Event::Ended(outcome) => return Ok((String::from_utf8(output)?, outcome)),
            other => return Err(format!("no end but {other:?}").into()),
        }
    }
}

fn how(outcome: &Outcome) -> Result<(How, Option<Stop>), String> {
    match outcome {
        Outcome::Ended { end, stopped } => Ok((end.how.ok_or("no how")?, *stopped)),
        Outcome::Failed(reason) => Err(format!("did not start: {reason:?}")),
    }
}

#[tokio::test]
async fn the_command_actions_hold_on_a_real_computer() -> Test {
    let unit = real_computer::connect("commands").await?;
    unit.sh("true").await?;
    let computer = &unit.computer;

    // A cut and a new follow from where the first stopped.
    let start = Start {
        folder: unit.folder.clone(),
        environment: [("GREETING".into(), "a b\nc".into())].into(),
        ..script("printf '%s\\n' \"$GREETING\"; echo err >&2; sleep 40; echo late; exit 3")
    };
    computer.start(first("k-1"), &start).await?;
    let mut follow = computer.follow(first("k-1"), 0).await?;
    let behind = printed(&mut follow, "err\n").await?;
    drop(follow);
    computer.start(first("k-1"), &start).await?;
    assert_eq!(computer.ask(first("k-1")).await?, Open::Running);
    let mut follow = computer.follow(first("k-1"), behind).await?;
    // Longer than the silence that ends a follow.
    let (rest, outcome) = ended(&mut follow).await?;
    assert_eq!(rest, "late\n");
    assert_eq!(how(&outcome)?, (How::ExitStatus(3), None));
    assert_eq!(
        computer.ask(first("k-1")).await?,
        Open::Ended(outcome.clone())
    );
    let Outcome::Ended { end, .. } = outcome else {
        return Err("no end".into());
    };
    assert_eq!(&end.head[..], b"a b\nc\nerr\nlate\n");

    computer
        .start(first("7-2"), &script("sleep 30 & echo up; wait"))
        .await?;
    let mut follow = computer.follow(first("7-2"), 0).await?;
    printed(&mut follow, "up").await?;
    let signal = Signal {
        origin: 7,
        number: 2,
        signal: "INT".into(),
    };
    assert_eq!(computer.signal(first("s-1"), &signal).await?, Ok(()));
    // The shell's background child ignores INT; the shell itself does not.
    let (_, outcome) = ended(&mut follow).await?;
    assert_eq!(how(&outcome)?, (How::Signal(2), None));

    computer
        .start(first("k-3"), &script("trap '' TERM; echo up; sleep 30"))
        .await?;
    printed(&mut computer.follow(first("k-3"), 0).await?, "up").await?;
    let cancelled = computer.cancel(first("k-3"), Stop::Cancel).await?;
    assert_eq!(cancelled, Cancelled::Signalled);
    let (_, outcome) = ended(&mut computer.follow(first("k-3"), 0).await?).await?;
    assert_eq!(how(&outcome)?, (How::Signal(9), Some(Stop::Cancel)));

    for key in ["k-4", "k-5"] {
        computer
            .start(first(key), &script("echo up; sleep 30"))
            .await?;
        printed(&mut computer.follow(first(key), 0).await?, "up").await?;
    }
    computer.halt(&[first("k-4"), first("k-5")], &[]).await?;
    for key in ["k-4", "k-5"] {
        let (_, outcome) = ended(&mut computer.follow(first(key), 0).await?).await?;
        assert_eq!(how(&outcome)?, (How::Signal(15), Some(Stop::Halt)));
    }

    assert_eq!(computer.ask(first("k-6")).await?, Open::NotStarted);
    computer
        .start(first("k-6"), &script("echo ran >ran"))
        .await?;
    let mut follow = computer.follow(first("k-6"), 0).await?;
    assert_eq!(follow.next().await?, Event::Never);

    let nowhere = Start {
        folder: "/nothing".into(),
        ..script("true")
    };
    computer.start(first("k-7"), &nowhere).await?;
    let (_, outcome) = ended(&mut computer.follow(first("k-7"), 0).await?).await?;
    assert_eq!(outcome, Outcome::Failed(StartFailureReason::Folder));

    computer
        .start(first("k-8"), &script("head -c 17000000 /dev/zero"))
        .await?;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let Open::Ended(Outcome::Ended { end, .. }) = computer.ask(first("k-8")).await? else {
        return Err("no end".into());
    };
    assert_eq!((end.output_bytes, end.dropped_bytes), (16_777_216, 222_784));
    computer.forget_commands(&["k-8"]).await?;

    unit.end().await
}
