//! The `command` actions against the fake node API, which runs the scripts with this machine's
//! shell.

#[path = "support/fake.rs"]
mod fake;

use std::error::Error;
use std::time::{Duration, Instant};

use adam_contract::command::v1alpha1::start_end::How;
use adam_contract::command::v1alpha1::{Signal, SignalFailureReason, Start, StartFailureReason};
use adam_mica::command::{Cancelled, Event, Open, Outcome, Sending, Started, Stop};
use adam_mica::{Computer, Settings};
use tempfile::TempDir;

type Test = Result<(), Box<dyn Error>>;

struct Unit {
    computer: Computer,
    folder: TempDir,
}

async fn unit() -> Result<Unit, Box<dyn Error>> {
    let folder = TempDir::new_in(env!("CARGO_TARGET_TMPDIR"))?;
    let endpoint = fake::start(folder.path()).await?;
    let state = format!("{}/.adam", folder.path().display());
    let computer = Computer::connect(&Settings {
        endpoint,
        folder: None,
        state: Some(state),
    })
    .await?;
    Ok(Unit { computer, folder })
}

const ONE: Sending<'static> = Sending {
    key: "k-1",
    number: 1,
};

fn script(script: &str) -> Start {
    Start {
        script: script.into(),
        ..Start::default()
    }
}

/// Follows to the end and gives the output.
async fn ended(unit: &Unit, sending: Sending<'_>) -> Result<(String, Outcome), Box<dyn Error>> {
    let mut follow = unit.computer.follow(sending, 0).await?;
    let mut output = Vec::new();
    loop {
        match follow.next().await? {
            Event::Running(_) => {}
            Event::Output { offset, data } => {
                assert_eq!(offset, output.len() as u64);
                output.extend_from_slice(&data);
            }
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

/// Waits until the command has printed `text`.
async fn printed(unit: &Unit, sending: Sending<'_>, text: &str) -> Test {
    let mut follow = unit.computer.follow(sending, 0).await?;
    let mut output = String::new();
    while !output.contains(text) {
        match follow.next().await? {
            Event::Running(_) => {}
            Event::Output { data, .. } => output.push_str(std::str::from_utf8(&data)?),
            other => return Err(format!("ended before printing: {other:?}").into()),
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_command_runs_once_and_its_end_is_read_from_the_computer() -> Test {
    let unit = unit().await?;
    std::fs::create_dir(unit.folder.path().join("sub"))?;
    let start = Start {
        folder: "sub".into(),
        environment: [("GREETING".into(), "a b\nc".into())].into(),
        ..script("pwd; printf '%s' \"$GREETING\"; echo err >&2; echo once >>../runs; exit 3")
    };
    let started = unit.computer.start(ONE, &start).await?;
    assert_eq!(started, Started::Started);
    let (output, outcome) = ended(&unit, ONE).await?;
    let working = unit.folder.path().join("sub").canonicalize()?;
    assert_eq!(output, format!("{}\na b\ncerr\n", working.display()));
    assert_eq!(how(&outcome)?, (How::ExitStatus(3), None));
    let Outcome::Ended { end, .. } = &outcome else {
        return Err("no end".into());
    };
    assert_eq!(end.output_bytes, output.len() as u64);
    assert_eq!(
        (&end.head[..], &end.tail[..]),
        (output.as_bytes(), output.as_bytes())
    );
    assert_eq!(std::fs::read_to_string(&end.output_path)?, output);

    assert_eq!(unit.computer.start(ONE, &start).await?, Started::Repeated);
    assert_eq!(unit.computer.ask(ONE).await?, Open::Ended(outcome.clone()));
    assert_eq!(ended(&unit, ONE).await?.1, outcome);
    assert_eq!(
        std::fs::read_to_string(unit.folder.path().join("runs"))?,
        "once\n"
    );
    Ok(())
}

#[tokio::test]
async fn a_long_output_is_cut_into_pieces_head_and_tail() -> Test {
    let unit = unit().await?;
    let start = script("head -c 200000 /dev/zero | tr '\\0' a; printf the-end");
    unit.computer.start(ONE, &start).await?;
    let (output, outcome) = ended(&unit, ONE).await?;
    assert_eq!(output.len(), 200_007);
    let Outcome::Ended { end, .. } = outcome else {
        return Err("no end".into());
    };
    assert_eq!((end.head.len(), end.tail.len()), (16 * 1024, 24 * 1024));
    assert!(end.tail.ends_with(b"the-end"));
    assert_eq!(end.dropped_bytes, 0);
    Ok(())
}

#[tokio::test]
async fn output_beyond_the_most_that_is_kept_is_counted() -> Test {
    let unit = unit().await?;
    unit.computer
        .start(ONE, &script("head -c 16777226 /dev/zero"))
        .await?;
    let (output, outcome) = ended(&unit, ONE).await?;
    let Outcome::Ended { end, .. } = outcome else {
        return Err("no end".into());
    };
    assert_eq!(output.len(), 16 * 1024 * 1024);
    assert_eq!(
        (end.output_bytes, end.dropped_bytes),
        (16 * 1024 * 1024, 10)
    );
    Ok(())
}

#[tokio::test]
async fn a_folder_that_is_not_there_fails_the_start() -> Test {
    let unit = unit().await?;
    let start = Start {
        folder: "nothing".into(),
        ..script("true")
    };
    unit.computer.start(ONE, &start).await?;
    let (_, outcome) = ended(&unit, ONE).await?;
    assert_eq!(outcome, Outcome::Failed(StartFailureReason::Folder));
    Ok(())
}

#[tokio::test]
async fn an_end_does_not_wait_for_what_the_command_left_behind() -> Test {
    let unit = unit().await?;
    let at = Instant::now();
    unit.computer
        .start(ONE, &script("sleep 4 & echo done"))
        .await?;
    let (output, outcome) = ended(&unit, ONE).await?;
    assert_eq!(output, "done\n");
    assert_eq!(how(&outcome)?, (How::ExitStatus(0), None));
    assert!(at.elapsed() < Duration::from_secs(3));
    Ok(())
}

#[tokio::test]
async fn a_signal_reaches_the_whole_group_and_a_status_of_its_own_is_no_signal() -> Test {
    let unit = unit().await?;
    let start = script("sleep 30 & echo up; wait");
    unit.computer.start(ONE, &start).await?;
    printed(&unit, ONE, "up").await?;
    assert_eq!(unit.computer.ask(ONE).await?, Open::Running);
    let signal = |signal: &str| Signal {
        start_key: ONE.key.into(),
        signal: signal.into(),
    };
    let unknown = unit.computer.signal(&signal("NOPE")).await?;
    assert_eq!(unknown, Err(SignalFailureReason::UnknownSignal));
    assert_eq!(unit.computer.signal(&signal("INT")).await?, Ok(()));
    let (_, outcome) = ended(&unit, ONE).await?;
    assert_eq!(how(&outcome)?, (How::Signal(2), None));
    let gone = unit.computer.signal(&signal("INT")).await?;
    assert_eq!(gone, Err(SignalFailureReason::NotRunning));

    let two = Sending {
        key: "k-2",
        number: 1,
    };
    unit.computer.start(two, &script("exit 138")).await?;
    let (_, outcome) = ended(&unit, two).await?;
    assert_eq!(how(&outcome)?, (How::ExitStatus(138), None));
    Ok(())
}

#[tokio::test]
async fn a_cancel_ends_a_command_that_ignores_the_first_signal() -> Test {
    let unit = unit().await?;
    let start = script("trap '' TERM; echo up; sleep 30");
    unit.computer.start(ONE, &start).await?;
    printed(&unit, ONE, "up").await?;
    let at = Instant::now();
    let cancelled = unit.computer.cancel(ONE, Stop::Cancel).await?;
    assert_eq!(cancelled, Cancelled::Signalled);
    let (_, outcome) = ended(&unit, ONE).await?;
    assert_eq!(how(&outcome)?, (How::Signal(9), Some(Stop::Cancel)));
    assert!(at.elapsed() >= Duration::from_secs(9));
    let cancelled = unit.computer.cancel(ONE, Stop::Cancel).await?;
    assert_eq!(cancelled, Cancelled::Ended);
    Ok(())
}

#[tokio::test]
async fn a_halt_ends_every_command() -> Test {
    let unit = unit().await?;
    let two = Sending {
        key: "k-2",
        number: 1,
    };
    for sending in [ONE, two] {
        unit.computer
            .start(sending, &script("echo up; sleep 30"))
            .await?;
        printed(&unit, sending, "up").await?;
    }
    unit.computer.halt().await?;
    for sending in [ONE, two] {
        let (_, outcome) = ended(&unit, sending).await?;
        assert_eq!(how(&outcome)?, (How::Signal(15), Some(Stop::Halt)));
    }
    Ok(())
}

#[tokio::test]
async fn what_was_said_not_to_start_never_starts() -> Test {
    let unit = unit().await?;
    let start = script("echo ran >>runs");
    let two = Sending {
        key: "k-2",
        number: 1,
    };
    assert_eq!(unit.computer.ask(ONE).await?, Open::NotStarted);
    let cancelled = unit.computer.cancel(two, Stop::Cancel).await?;
    assert_eq!(cancelled, Cancelled::Never);
    for sending in [ONE, two] {
        // The `exec` that was still on its way.
        let started = unit.computer.start(sending, &start).await?;
        assert_eq!(started, Started::Repeated);
        assert_eq!(unit.computer.ask(sending).await?, Open::NotStarted);
        let mut follow = unit.computer.follow(sending, 0).await?;
        assert_eq!(follow.next().await?, Event::Never);
    }
    // A supervisor that was slower than the question.
    let held = Sending {
        key: "k-3",
        number: 1,
    };
    let state = unit.folder.path().join(".adam/commands/k-3.1");
    std::fs::create_dir_all(&state)?;
    assert_eq!(unit.computer.ask(held).await?, Open::NotStarted);
    assert!(!unit.folder.path().join("runs").exists());

    // The next sending of the same action runs.
    let again = Sending { number: 2, ..ONE };
    unit.computer.start(again, &start).await?;
    ended(&unit, again).await?;
    assert_eq!(
        std::fs::read_to_string(unit.folder.path().join("runs"))?,
        "ran\n"
    );
    Ok(())
}

#[tokio::test]
async fn a_command_whose_supervisor_is_gone_has_no_known_end() -> Test {
    let unit = unit().await?;
    unit.computer
        .start(ONE, &script("echo up; sleep 3"))
        .await?;
    printed(&unit, ONE, "up").await?;
    let folder = unit.folder.path().join(".adam/commands/k-1.1");
    let supervisor = std::fs::read_to_string(folder.join("supervisor"))?;
    let pid = supervisor.split(' ').next().ok_or("no pid")?;
    let killed = std::process::Command::new("kill")
        .args(["-s", "KILL", pid])
        .status()?;
    assert!(killed.success());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(unit.computer.ask(ONE).await?, Open::Unknown);
    let mut follow = unit.computer.follow(ONE, 3).await?;
    loop {
        match follow.next().await? {
            Event::Running(_) => {}
            other => {
                assert_eq!(other, Event::Lost);
                return Ok(());
            }
        }
    }
}

#[tokio::test]
async fn an_output_goes_only_after_the_core_let_go() -> Test {
    let unit = unit().await?;
    unit.computer.start(ONE, &script("echo kept")).await?;
    ended(&unit, ONE).await?;
    let folder = unit.folder.path().join(".adam/commands/k-1.1");
    unit.computer.forget_commands(&["k-1"]).await?;
    assert!(folder.join("out").exists() && folder.join("forgotten").exists());
    let long_ago = std::time::SystemTime::now() - Duration::from_secs(8 * 24 * 60 * 60);
    std::fs::File::options()
        .write(true)
        .open(folder.join("forgotten"))?
        .set_modified(long_ago)?;
    unit.computer.forget_commands(&[]).await?;
    assert!(!folder.exists());
    Ok(())
}
