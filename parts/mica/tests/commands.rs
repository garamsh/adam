//! The `command` actions against the fake node API, which runs the scripts with this machine's
//! shell.

mod fake_node;
#[path = "shared/scratch.rs"]
mod scratch;

use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use adam_mica_link::api::{ApiError, Endpoint, Exec, NodeApi};
use adam_mica_link::command::{Cancelled, Error as CommandError, Event, Open, Outcome, Sending};
use adam_mica_link::command::{Started, Stop};
use adam_mica_link::{Computer, Settings};
use adam_sdk::key::Key;
use adam_sdk::kinds::messages::command::start_end::How;
use adam_sdk::kinds::messages::command::{Signal, SignalFailureReason, Start, StartFailureReason};
use http_body_util::{BodyExt, Full};
use hyper::Request;
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use scratch::Scratch;
use tokio::sync::Semaphore;

type Test = Result<(), Box<dyn Error>>;

struct Unit {
    computer: Computer,
    folder: Scratch,
}

async fn unit() -> Result<Unit, Box<dyn Error>> {
    let folder = Scratch::new()?;
    let endpoint = fake_node::start(folder.path()).await?;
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

/// A second connection to the same computer, which knows nothing of the first one's commands.
async fn started_again(unit: &Unit) -> Result<Computer, Box<dyn Error>> {
    Ok(Computer::connect(&Settings {
        endpoint: fake_node::start(unit.folder.path()).await?,
        folder: None,
        state: Some(format!("{}/.adam", unit.folder.path().display())),
    })
    .await?)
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
        environment: [("GREETING".into(), "a 'b'\nc\n".into())].into(),
        ..script("pwd; printf '%s' \"$GREETING\"; echo err >&2; echo once >>../runs; exit 3")
    };
    let started = unit.computer.start(ONE, &start).await?;
    assert_eq!(started, Started::Started);
    let (output, outcome) = ended(&unit, ONE).await?;
    let working = unit.folder.path().join("sub").canonicalize()?;
    assert_eq!(output, format!("{}\na 'b'\nc\nerr\n", working.display()));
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
    let one = sent("7-1", 1);
    let start = script("sleep 30 & echo up; wait");
    unit.computer.start(one, &start).await?;
    printed(&unit, one, "up").await?;
    assert_eq!(unit.computer.ask(one).await?, Open::Running);
    let signal = |signal: &str| Signal {
        origin: 7,
        number: 1,
        signal: signal.into(),
    };
    let unknown = unit
        .computer
        .signal(sent("s-1", 1), &signal("NOPE"))
        .await?;
    assert_eq!(unknown, Err(SignalFailureReason::UnknownSignal));
    assert_eq!(
        unit.computer.signal(sent("s-2", 1), &signal("INT")).await?,
        Ok(())
    );
    let (_, outcome) = ended(&unit, one).await?;
    assert_eq!(how(&outcome)?, (How::Signal(2), None));
    let gone = unit.computer.signal(sent("s-3", 1), &signal("INT")).await?;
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
async fn a_stop_signals_what_runs_before_it_reads_the_start_mark() -> Test {
    for why in [Stop::Cancel, Stop::Halt] {
        let unit = unit().await?;
        let start =
            script("ln -sfT connection .adam/commands/k-1.1/start; echo $$ >group; sleep 60");
        unit.computer.start(ONE, &start).await?;
        // A follow reads the start mark, so the file is looked at.
        let until = Instant::now() + Duration::from_secs(5);
        let group = loop {
            let read = std::fs::read_to_string(unit.folder.path().join("group"));
            match read {
                Ok(group) if group.ends_with('\n') => break group,
                _ if Instant::now() > until => return Err("it did not start".into()),
                _ => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        };

        // One that has not learned the command's group.
        let again = started_again(&unit).await?;
        match why {
            Stop::Cancel => drop(again.cancel(ONE, why).await?),
            Stop::Halt => drop(again.halt(&[ONE], &[]).await?),
        }

        gone(group.trim()).await?;
    }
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
    let three = Sending {
        key: "k-3",
        number: 1,
    };
    unit.computer
        .start(three, &script("echo up; sleep 30"))
        .await?;
    printed(&unit, three, "up").await?;
    unit.computer.halt(&[ONE, two], &[]).await?;
    for sending in [ONE, two] {
        let (_, outcome) = ended(&unit, sending).await?;
        assert_eq!(how(&outcome)?, (How::Signal(15), Some(Stop::Halt)));
    }
    // The one that was not named is another's.
    assert_eq!(unit.computer.ask(three).await?, Open::Running);
    unit.computer.cancel(three, Stop::Cancel).await?;
    ended(&unit, three).await?;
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
    assert!(folder.join("out").exists() && folder.join("forgotten").is_symlink());
    let aged = std::process::Command::new("touch")
        .args(["-h", "-d", "8 days ago"])
        .arg(folder.join("forgotten"))
        .status()?;
    assert!(aged.success());
    unit.computer.forget_commands(&[]).await?;
    assert!(!folder.exists());
    Ok(())
}

#[tokio::test]
async fn a_pkill_of_a_commands_text_leaves_the_supervisors() -> Test {
    let unit = unit().await?;
    let marker = format!("adam-pkill-{}", std::process::id());
    let start = script(&format!("echo up; sleep 30; true {marker}"));
    unit.computer.start(ONE, &start).await?;
    printed(&unit, ONE, "up").await?;
    let two = Sending {
        key: "k-2",
        number: 1,
    };
    let start = script(&format!("pkill -f {marker}; sleep 5"));
    unit.computer.start(two, &start).await?;
    for sending in [ONE, two] {
        let (_, outcome) = ended(&unit, sending).await?;
        assert_eq!(how(&outcome)?, (How::Signal(15), None));
    }
    Ok(())
}

/// Runs the supervisor of a command folder that holds `before`, as one that came late would.
fn supervise(folder: &std::path::Path, before: &str) -> Result<std::path::PathBuf, Box<dyn Error>> {
    let command = folder.join("command");
    std::fs::create_dir(&command)?;
    std::fs::write(command.join("script"), "echo ran >>runs")?;
    let prepared = std::process::Command::new("sh")
        .args(["-c", before])
        .current_dir(&command)
        .status()?;
    assert!(prepared.success());
    let supervisor = concat!(
        include_str!("../src/scripts/alive.sh"),
        include_str!("../src/scripts/supervisor.sh")
    );
    std::process::Command::new("sh")
        .args(["-c", supervisor, "adam-supervisor"])
        .args([command.as_os_str(), folder.as_os_str()])
        .args(["100", "/bin/sh"])
        .status()?;
    Ok(command)
}

#[test]
fn a_supervisor_that_cannot_make_the_start_mark_starts_nothing() -> Test {
    let folder = Scratch::new()?;
    let command = supervise(folder.path(), "ln -s connection start")?;
    assert!(!folder.path().join("runs").exists());
    assert!(!command.join("status").exists());
    Ok(())
}

#[test]
fn a_cancel_that_came_before_the_command_keeps_it_from_running() -> Test {
    let folder = Scratch::new()?;
    let command = supervise(folder.path(), "ln -s cancel stop")?;
    assert!(!folder.path().join("runs").exists());
    let status = std::fs::read_to_string(command.join("status"))?;
    assert_eq!(status, "signal 15 0 0 cancel\n");
    Ok(())
}

/// The words of a file that names a process: its number, its start time and the boot id.
fn process(folder: &std::path::Path, name: &str) -> Result<[String; 3], Box<dyn Error>> {
    let text = std::fs::read_to_string(folder.join(name))?;
    let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    words.try_into().map_err(|_| "not three words".into())
}

fn kill(signal: &str, target: &str) -> Result<bool, Box<dyn Error>> {
    Ok(std::process::Command::new("kill")
        .args(["-s", signal, "--", target])
        .stderr(std::process::Stdio::null())
        .status()?
        .success())
}

async fn gone(group: &str) -> Test {
    let at = Instant::now();
    while kill("0", &format!("-{group}"))? {
        assert!(
            at.elapsed() < Duration::from_secs(5),
            "the group {group} lives"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_supervisor_is_known_by_its_start_time_and_boot() -> Test {
    let unit = unit().await?;
    unit.computer
        .start(ONE, &script("echo up; sleep 30"))
        .await?;
    printed(&unit, ONE, "up").await?;
    let folder = unit.folder.path().join(".adam/commands/k-1.1");
    let [pid, began, boot] = process(&folder, "supervisor")?;
    for other in [
        format!("{pid} 1 {boot}\n"),
        format!("{pid} {began} other\n"),
    ] {
        std::fs::write(folder.join("supervisor"), other)?;
        assert_eq!(unit.computer.ask(ONE).await?, Open::Unknown);
    }
    std::fs::write(folder.join("supervisor"), format!("{pid} {began} {boot}\n"))?;
    assert_eq!(unit.computer.ask(ONE).await?, Open::Running);
    unit.computer.cancel(ONE, Stop::Cancel).await?;
    ended(&unit, ONE).await?;
    Ok(())
}

#[tokio::test]
async fn a_stop_reaches_a_command_whose_supervisor_is_gone() -> Test {
    let unit = unit().await?;
    // In the second, the group's first process ends and leaves another.
    for (number, text) in [
        (1, "echo up; sleep 30"),
        (2, "sleep 30 >/dev/null & echo up; sleep 1"),
    ] {
        let sending = Sending { number, ..ONE };
        unit.computer.start(sending, &script(text)).await?;
        printed(&unit, sending, "up").await?;
        let folder = unit
            .folder
            .path()
            .join(format!(".adam/commands/k-1.{number}"));
        let [supervisor, ..] = process(&folder, "supervisor")?;
        assert!(kill("KILL", &supervisor)?);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        let [group, began, boot] = process(&folder, "pgid")?;

        // A number whose process started at another time is someone else's. Asked of a connection
        // that was not there at the start, which has only the file to go by.
        if number == 1 {
            std::fs::write(folder.join("pgid"), format!("{group} 1 {boot}\n"))?;
            let cancelled = started_again(&unit)
                .await?
                .cancel(sending, Stop::Cancel)
                .await?;
            assert_eq!(cancelled, Cancelled::Unseen);
            assert!(kill("0", &format!("-{group}"))?);
            std::fs::write(folder.join("pgid"), format!("{group} {began} {boot}\n"))?;
        }
        let cancelled = unit.computer.cancel(sending, Stop::Cancel).await?;
        assert_eq!(cancelled, Cancelled::Signalled);
        gone(&group).await?;
        let cancelled = unit.computer.cancel(sending, Stop::Cancel).await?;
        assert_eq!(cancelled, Cancelled::Unseen);
    }
    Ok(())
}

/// A process that ended is there until its parent collects it, which takes a while on a busy
/// computer and has no end where nobody does.
#[tokio::test]
async fn a_command_that_ended_and_was_not_collected_does_not_run() -> Test {
    let unit = unit().await?;
    // The second leaves a process that does not end by the first signal.
    for (number, text, left) in [
        (1, "echo up; exec sleep 60", false),
        (
            2,
            "(trap '' TERM; echo up; while :; do sleep 1; done) & exec sleep 60",
            true,
        ),
    ] {
        let sending = Sending { number, ..ONE };
        unit.computer.start(sending, &script(text)).await?;
        printed(&unit, sending, "up").await?;
        let folder = format!(".adam/commands/k-1.{number}");
        let folder = unit.folder.path().join(folder);
        let [supervisor, ..] = process(&folder, "supervisor")?;
        let [group, ..] = process(&folder, "pgid")?;
        assert!(kill("KILL", &supervisor)?);
        let stat = || std::fs::read_to_string(format!("/proc/{group}/stat"));
        let after_name = stat()?.rsplit(") ").next().unwrap_or_default().to_owned();
        let parent = after_name.split(' ').nth(1).ok_or("no parent")?.to_owned();
        assert!(kill("STOP", &parent)?);

        let first = unit.computer.halt(&[sending], &[]).await?;
        while !stat()?.contains(") Z ") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let second = unit.computer.halt(&[sending], &[]).await?;

        let name = format!("k-1.{number}");
        assert_eq!(first.told, [name.as_str()], "{text}");
        let named: &[&str] = if left { &[&name] } else { &[] };
        assert_eq!(second.told, named, "{text}");
        assert!(second.unreached.is_empty(), "{text}");
        assert!(stat()?.contains(") Z "), "it was collected meanwhile");
        kill("KILL", &parent)?;
    }
    Ok(())
}

#[tokio::test]
async fn nothing_is_done_where_another_memory_is() -> Test {
    let unit = unit().await?;
    std::fs::write(unit.folder.path().join(".adam/mark"), "another\n")?;

    let start = unit.computer.start(ONE, &script("true")).await;
    let ask = unit.computer.ask(ONE).await;
    let cancel = unit.computer.cancel(ONE, Stop::Cancel).await;
    let halt = unit.computer.halt(&[ONE], &[]).await;

    assert!(matches!(start, Err(CommandError::Changed)), "{start:?}");
    assert!(matches!(ask, Err(CommandError::Changed)), "{ask:?}");
    assert!(matches!(cancel, Err(CommandError::Changed)), "{cancel:?}");
    assert!(matches!(halt, Err(CommandError::Changed)), "{halt:?}");
    assert!(!unit.folder.path().join(".adam/commands").exists());
    Ok(())
}

#[tokio::test]
async fn output_past_the_most_from_a_process_left_behind_is_said_to_be_cut() -> Test {
    let unit = unit().await?;
    let start = script("sleep 4 & head -c 16777226 /dev/zero");
    unit.computer.start(ONE, &start).await?;
    let (_, outcome) = ended(&unit, ONE).await?;
    let Outcome::Ended { end, .. } = outcome else {
        return Err("no end".into());
    };
    assert_eq!(end.output_bytes, 16 * 1024 * 1024);
    assert!(end.dropped_bytes >= 1);
    Ok(())
}

#[tokio::test]
async fn a_user_without_a_name_is_told_by_its_number_and_runs_commands() -> Test {
    let named = unit().await?;
    assert_eq!(named.computer.user(), said_by("id", "-un")?);

    // `id` of GNU for such a user: it prints the number, says why and fails.
    let id = "#!/bin/sh\ncase $1 in\n-un) echo 1000; echo 'id: cannot find name for user ID 1000' >&2; exit 1 ;;\n*) echo 1000 ;;\nesac\n";
    let folder = Scratch::new()?;
    let programs = folder.path().join(".programs");
    std::fs::create_dir(&programs)?;
    // `install` makes the program: a process that another test starts could hold a file that is written here
    // open, and Linux starts no program that is open for writing.
    let text = folder.path().join("id.txt");
    std::fs::write(&text, id)?;
    let made = std::process::Command::new("install")
        .args(["-m", "700"])
        .args([text, programs.join("id")])
        .status()?;
    assert!(made.success());
    let computer = Computer::connect(&Settings {
        endpoint: fake_node::start(folder.path()).await?,
        folder: None,
        state: Some(format!("{}/.adam", folder.path().display())),
    })
    .await?;
    let unit = Unit { computer, folder };

    assert_eq!(unit.computer.user(), "1000");
    unit.computer.start(ONE, &script("echo runs")).await?;
    printed(&unit, ONE, "runs\n").await
}

/// What a program of this machine prints.
fn said_by(program: &str, argument: &str) -> Result<String, Box<dyn Error>> {
    let said = std::process::Command::new(program).arg(argument).output()?;
    Ok(String::from_utf8(said.stdout)?.trim().to_owned())
}

/// A computer in `folder` whose mark is `mark`.
async fn marked(mark: &[u8]) -> Result<(Computer, Scratch), Box<dyn Error>> {
    let folder = Scratch::new()?;
    std::fs::create_dir(folder.path().join(".adam"))?;
    std::fs::write(folder.path().join(".adam/mark"), mark)?;
    let computer = Computer::connect(&Settings {
        endpoint: fake_node::start(folder.path()).await?,
        folder: None,
        state: Some(format!("{}/.adam", folder.path().display())),
    })
    .await?;
    Ok((computer, folder))
}

#[tokio::test]
async fn a_mark_that_is_none_is_another_memory() -> Test {
    for damaged in [&b"short"[..], &[b'a'; 4_000_000][..], &b"two\nlines\n"[..]] {
        let (computer, folder) = marked(damaged).await?;

        let kept = std::fs::read_to_string(folder.path().join(".adam/mark"))?;

        assert_eq!(computer.mark(), kept.trim());
        assert_eq!(computer.mark().len(), 32);
    }
    Ok(())
}

#[tokio::test]
async fn a_status_cannot_say_anything_of_another_command() -> Test {
    let unit = unit().await?;
    let other = Sending {
        key: "k-2",
        number: 1,
    };
    let forged =
        r#"printf '%s' 'exit 0 0 0 -\nnever k-2.1' >.adam/commands/k-1.1/status; sleep 30"#;
    unit.computer.start(ONE, &script(forged)).await?;
    printed_nothing_until(&unit, "k-1.1/status").await?;
    unit.computer
        .start(other, &script("sleep 1; echo on"))
        .await?;

    let mut follows = unit.computer.follow_all(&[(ONE, 0), (other, 0)]).await?;
    loop {
        match follows.next().await? {
            Some((1, Event::Ended(outcome))) => {
                assert_eq!(how(&outcome)?.0, How::ExitStatus(0));
                return Ok(());
            }
            Some((1, Event::Never)) => return Err("the other command never starts".into()),
            Some(_) => {}
            None => return Err("the other command has no end".into()),
        }
    }
}

/// Waits until the file of a command is there.
async fn printed_nothing_until(unit: &Unit, file: &str) -> Test {
    let path = unit.folder.path().join(".adam/commands").join(file);
    let until = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < until, "no {file}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_status_far_too_long_ends_only_its_own_command() -> Test {
    let unit = unit().await?;
    let other = Sending {
        key: "k-2",
        number: 1,
    };
    let long = "truncate -s 100000000 .adam/commands/k-1.1/status; sleep 30";
    unit.computer.start(ONE, &script(long)).await?;
    printed_nothing_until(&unit, "k-1.1/status").await?;
    unit.computer.start(other, &script("echo on")).await?;

    let mut follows = unit.computer.follow_all(&[(ONE, 0), (other, 0)]).await?;
    let (mut unreadable, mut ended) = (false, false);
    while !(unreadable && ended) {
        match follows.next().await?.ok_or("the follow ended")? {
            (0, Event::Unreadable(why)) => {
                assert!(why.len() < 1000, "{}", why.len());
                unreadable = true;
            }
            (1, Event::Ended(_)) => ended = true,
            _ => {}
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_quiet_command_is_not_held_up_by_one_that_printed_much() -> Test {
    let unit = unit().await?;
    let other = Sending {
        key: "k-2",
        number: 1,
    };
    let much = 4_000_000;
    let noisy = format!("head -c {much} /dev/zero; touch done-1");
    unit.computer.start(ONE, &script(&noisy)).await?;
    unit.computer
        .start(other, &script("echo b; touch done-2"))
        .await?;
    let until = Instant::now() + Duration::from_secs(10);
    while !["done-1", "done-2"]
        .iter()
        .all(|name| unit.folder.path().join(name).exists())
    {
        assert!(Instant::now() < until);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    let mut follows = unit.computer.follow_all(&[(ONE, 0), (other, 0)]).await?;
    let mut of_the_noisy = 0;
    loop {
        match follows.next().await? {
            Some((0, Event::Output { data, .. })) => of_the_noisy += data.len(),
            Some((1, Event::Output { .. })) => break,
            Some(_) => {}
            None => return Err("no output of the quiet one".into()),
        }
    }

    assert!(of_the_noisy <= 64 * 1024, "{of_the_noisy}");
    Ok(())
}

#[tokio::test]
async fn a_command_whose_supervisor_never_comes_is_lost() -> Test {
    let unit = unit().await?;
    let folder = unit.folder.path().join(".adam/commands/k-1.1");
    std::fs::create_dir_all(&folder)?;
    std::os::unix::fs::symlink("supervisor", folder.join("start"))?;
    let mut follow = unit.computer.follow(ONE, 0).await?;

    let lost = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            match follow.next().await? {
                Event::Running(_) => {}
                other => return Ok::<_, CommandError>(other),
            }
        }
    })
    .await??;

    assert_eq!(lost, Event::Lost);
    Ok(())
}

#[tokio::test]
async fn bodies_that_run_more_execs_together_than_the_computer_takes_are_served_in_turn() -> Test {
    let folder = Scratch::new()?;
    let endpoint = fake_node::start(folder.path()).await?;
    let mut execs = tokio::task::JoinSet::new();
    for _ in 0..3 {
        let api = NodeApi::new(&endpoint)?;
        for _ in 0..8 {
            let api = api.clone();
            execs.spawn(async move { api.run(&Exec::script("sleep 0.2", [])).await });
        }
    }

    while let Some(ran) = execs.join_next().await {
        ran??;
    }
    Ok(())
}

#[tokio::test]
async fn a_signal_to_another_memory_is_not_sent() -> Test {
    let unit = unit().await?;
    let one = sent("7-1", 1);
    unit.computer.start(one, &script("sleep 5")).await?;
    printed_nothing_until(&unit, "7-1.1/pgid").await?;
    std::fs::write(unit.folder.path().join(".adam/mark"), "another\n")?;

    let sent = unit
        .computer
        .signal(
            sent("s-1", 1),
            &Signal {
                origin: 7,
                number: 1,
                signal: "KILL".into(),
            },
        )
        .await;

    assert!(matches!(sent, Err(CommandError::Changed)), "{sent:?}");
    Ok(())
}

#[tokio::test]
async fn one_body_runs_no_more_than_eight_short_execs_at_once() -> Test {
    let folder = Scratch::new()?;
    let api = NodeApi::new(&fake_node::start(folder.path()).await?)?;
    let inside = Scratch::new()?;
    let at = inside.path().to_str().ok_or("a path")?;
    let script = r#"mkdir "$1/$$"; ls "$1" | wc -l; sleep 0.3; rmdir "$1/$$""#;
    let mut execs = tokio::task::JoinSet::new();
    for _ in 0..24 {
        let (api, exec) = (api.clone(), Exec::script(script, [at.to_owned()]));
        execs.spawn(async move { api.run(&exec).await });
    }

    while let Some(ran) = execs.join_next().await {
        let seen: usize = String::from_utf8(ran??.stdout)?.trim().parse()?;
        assert!(seen <= 8, "{seen}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_of_a_short_script_is_no_longer_than_its_most() -> Test {
    let folder = Scratch::new()?;
    let api = NodeApi::new(&fake_node::start(folder.path()).await?)?;

    let ran = api.run(&Exec::script("head -c 70000 /dev/zero", [])).await;

    assert!(matches!(ran, Err(ApiError::Broken(_))), "{ran:?}");
    Ok(())
}

#[tokio::test]
async fn a_count_of_bytes_that_is_no_number_makes_up_no_output() -> Test {
    let unit = unit().await?;
    let odd = "echo hi; echo 'exit 0 x 0 -' >.adam/commands/k-1.1/status; sleep 30";
    unit.computer.start(ONE, &script(odd)).await?;
    printed_nothing_until(&unit, "k-1.1/status").await?;
    let mut follow = unit.computer.follow(ONE, 0).await?;
    let mut output = 0;

    loop {
        match follow.next().await {
            Ok(Event::Running(_)) => {}
            Ok(Event::Output { data, .. }) => output += data.len(),
            _ => break,
        }
        assert!(output < 100, "{output}");
    }
    Ok(())
}

#[tokio::test]
async fn a_name_without_a_folder_is_not_confirmed_by_a_connection_that_did_not_start_it() -> Test {
    let unit = unit().await?;
    let asked = Sending {
        key: "k-2",
        number: 1,
    };
    let again = started_again(&unit).await?;
    assert_eq!(again.ask(asked).await?, Open::NotStarted);

    // One that was asked about, and one that was never heard of.
    let unconfirmed = again.halt(&[asked], &[ONE]).await?;
    let own = unit.computer.halt(&[ONE], &[]).await?;

    assert_eq!(unconfirmed.unreached, ["k-2.1", "k-1.1"]);
    assert_eq!(own.unreached, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn a_command_whose_folder_is_gone_is_stopped_by_the_connection_that_started_it() -> Test {
    let unit = unit().await?;
    unit.computer
        .start(ONE, &script("echo up; sleep 30"))
        .await?;
    printed(&unit, ONE, "up").await?;
    let folder = unit.folder.path().join(".adam/commands/k-1.1");
    let [group, ..] = process(&folder, "pgid")?;
    std::fs::remove_dir_all(unit.folder.path().join(".adam"))?;

    let halted = unit.computer.halt(&[ONE], &[]).await;

    assert!(matches!(halted, Err(CommandError::Changed)), "{halted:?}");
    gone(&group).await
}

/// A process left in the group without the command's name may be anybody's once the group's first
/// process is gone: the number may have been used again.
#[tokio::test]
async fn a_process_that_nothing_tells_to_be_the_commands_is_not_signalled() -> Test {
    let unit = unit().await?;
    unit.computer
        .start(
            ONE,
            &script("env -i sleep 60 >/dev/null 2>&1 & echo $! >left"),
        )
        .await?;
    ended(&unit, ONE).await?;
    let left = std::fs::read_to_string(unit.folder.path().join("left"))?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let halted = unit.computer.halt(&[], &[ONE]).await?;

    assert_eq!(halted.unreached, ["k-1.1"]);
    assert!(kill("0", left.trim())?);
    kill("KILL", left.trim())?;
    Ok(())
}

/// The `KILL` also reaches what was there at the signal, with or without the name.
#[tokio::test]
async fn a_process_without_the_name_that_was_signalled_is_still_killed() -> Test {
    let unit = unit().await?;
    let text = "(trap '' TERM; exec env -i sleep 60) >/dev/null 2>&1 & echo $! >left; echo up; \
                sleep 60";
    unit.computer.start(ONE, &script(text)).await?;
    printed(&unit, ONE, "up").await?;
    let left = std::fs::read_to_string(unit.folder.path().join("left"))?;
    tokio::time::sleep(Duration::from_millis(200)).await;

    let cancelled = unit.computer.cancel(ONE, Stop::Cancel).await?;

    assert_eq!(cancelled, Cancelled::Signalled);
    let at = Instant::now();
    while std::fs::read_to_string(format!("/proc/{}/stat", left.trim()))
        .is_ok_and(|stat| !stat.contains(") Z "))
    {
        assert!(at.elapsed() < Duration::from_secs(20), "it lives");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

/// The connection reads the command's group before the command can remove its files.
#[test]
fn a_command_waits_until_its_group_was_read() -> Test {
    let folder = Scratch::new()?;
    let command = folder.path().join("command");
    std::fs::create_dir(&command)?;
    std::fs::write(command.join("script"), "echo ran >>runs")?;
    let supervisor = concat!(
        include_str!("../src/scripts/files.sh"),
        include_str!("../src/scripts/alive.sh"),
        include_str!("../src/scripts/supervisor.sh")
    );
    let mut running = std::process::Command::new("sh")
        .args(["-c", supervisor, "adam-supervisor"])
        .args([command.as_os_str(), folder.path().as_os_str()])
        .args(["100", "/bin/sh"])
        .spawn()?;
    std::thread::sleep(Duration::from_secs(1));
    assert!(command.join("pgid").exists());
    assert!(!folder.path().join("runs").exists());

    std::os::unix::fs::symlink("go", command.join("go"))?;

    assert!(running.wait()?.success());
    assert!(folder.path().join("runs").exists());
    Ok(())
}

#[tokio::test]
async fn a_tests_folder_goes_with_what_still_runs_in_it() -> Test {
    let folder = Scratch::new()?;
    let path = folder.path().to_owned();
    // One that writes on, one folder closed to removal and a link that loops.
    std::process::Command::new("sh")
        .args(["-c", "ln -s go go; mkdir shut; : >shut/file; chmod 0 shut"])
        .current_dir(&path)
        .status()?;
    // It is told the folder's name, so it makes the folder again after a removal.
    let mut writing = std::process::Command::new("sh")
        .args([
            "-c",
            r#"while :; do mkdir -p "$1/more"; sleep 0.01; done"#,
            "sh",
        ])
        .arg(&path)
        .spawn()?;
    // It only works there.
    let mut waiting = std::process::Command::new("sleep")
        .arg("60")
        .current_dir(&path)
        .spawn()?;
    while !path.join("more").exists() {
        std::thread::sleep(Duration::from_millis(10));
    }

    drop(folder);

    std::thread::sleep(Duration::from_millis(100));
    let ended = [writing.try_wait()?, waiting.try_wait()?];
    let left = path.exists();
    for process in [&mut writing, &mut waiting] {
        process.kill()?;
        process.wait()?;
    }
    assert!(ended.iter().all(Option::is_some), "{ended:?}");
    assert!(!left);
    Ok(())
}

/// What lies under the state folder, without the mark of the computer.
fn kept(unit: &Unit) -> Result<Vec<String>, Box<dyn Error>> {
    let mut found = Vec::new();
    for folder in ["commands", "writes"] {
        if let Ok(entries) = std::fs::read_dir(unit.folder.path().join(".adam").join(folder)) {
            for entry in entries {
                found.push(format!("{folder}/{}", entry?.file_name().display()));
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Waits until no process that was started for the commands of `old-` is left. A supervisor whose folder is
/// gone takes a second to end.
async fn none_of_old_runs(unit: &Unit) -> Test {
    let folder = format!("{}/.adam/commands/old-", unit.folder.path().display());
    let until = Instant::now() + Duration::from_secs(4);
    loop {
        let mut left = Vec::new();
        for entry in std::fs::read_dir("/proc")? {
            let process = entry?.path();
            // One that ended meanwhile, and what is no process.
            let arguments = std::fs::read(process.join("cmdline")).unwrap_or_default();
            if String::from_utf8_lossy(&arguments).contains(&folder) {
                left.push(process);
            }
        }
        if left.is_empty() {
            return Ok(());
        }
        if Instant::now() > until {
            return Err(format!("still there: {left:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn sent(key: &str, number: u32) -> Sending<'_> {
    Sending { key, number }
}

#[tokio::test]
async fn a_forgotten_conversation_leaves_nothing_and_starts_nothing() -> Test {
    let unit = unit().await?;
    let work = unit.folder.path();
    unit.computer
        .start(sent("old-1", 1), &script("echo said >made; cat made"))
        .await?;
    ended(&unit, sent("old-1", 1)).await?;
    let endless = script("trap '' TERM; echo up; while echo >>ticks; do sleep 0.05; done");
    for key in ["old-2", "old-3", "b-1"] {
        unit.computer.start(sent(key, 1), &endless).await?;
        printed(&unit, sent(key, 1), "up").await?;
    }
    // One whose folder is gone is known here by its group.
    std::fs::remove_dir_all(work.join(".adam/commands/old-3.1"))?;
    std::fs::create_dir_all(work.join(".adam/writes"))?;
    std::fs::create_dir(work.join("sub"))?;
    let temporary = work.join("sub/.adam-old-4.tmp");
    std::fs::write(&temporary, "said")?;
    let note = work.join(".adam/writes/old-4");
    std::fs::write(note, temporary.to_string_lossy().as_bytes())?;
    std::fs::write(work.join(".adam/writes/old-5.ab12cd"), "half a note")?;
    std::fs::write(work.join(".adam/writes/b-4"), "/none")?;

    assert!(unit.computer.erase("old-").await?);

    none_of_old_runs(&unit).await?;
    // The last is the signal's own note that it was sent.
    let left = ["commands/erased.old-", "commands/b-1.1", "writes/b-4"];
    let mut left = left.map(str::to_owned);
    left.sort();
    assert_eq!(kept(&unit)?, left);
    assert!(!temporary.exists());
    assert!(work.join("made").exists(), "a file of the computer's own");
    assert_eq!(unit.computer.ask(sent("b-1", 1)).await?, Open::Running);
    let kill = Signal {
        origin: 0xb,
        number: 1,
        signal: "KILL".into(),
    };
    assert_eq!(unit.computer.signal(sent("b-2", 1), &kill).await?, Ok(()));
    ended(&unit, sent("b-1", 1)).await?;
    let ticks = || std::fs::metadata(work.join("ticks")).map(|m| m.len());
    let before = ticks()?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(ticks()?, before, "a command of it still runs");

    // One that the computer hears of late.
    let late = unit
        .computer
        .start(sent("old-9", 1), &script("echo >late"))
        .await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(late, Started::Repeated);
    assert!(!work.join("late").exists());
    // The signal keeps its own note that it was sent.
    let mut left = left.to_vec();
    left.insert(1, "commands/b-2.1".to_owned());
    assert_eq!(kept(&unit)?, left);
    Ok(())
}

#[tokio::test]
async fn a_command_that_is_starting_when_its_conversation_is_forgotten_ends() -> Test {
    for after in [0, 5, 10, 20, 30, 50, 80, 120] {
        let unit = unit().await?;
        let start = script("echo up; while echo >>ticks; do sleep 0.02; done");
        let (started, erased) =
            tokio::join!(unit.computer.start(sent("old-1", 1), &start), async {
                tokio::time::sleep(Duration::from_millis(after)).await;
                unit.computer.erase("old-").await
            });
        started?;
        assert!(erased?);
        assert_eq!(kept(&unit)?, ["commands/erased.old-"], "after {after} ms");
        none_of_old_runs(&unit).await?;
        let ticks = || std::fs::metadata(unit.folder.path().join("ticks")).map_or(0, |m| m.len());
        let before = ticks();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(ticks(), before, "after {after} ms");
    }
    Ok(())
}

#[tokio::test]
async fn a_mark_of_a_forgotten_conversation_goes_after_7_days() -> Test {
    let unit = unit().await?;
    unit.computer.erase("old-").await?;
    unit.computer.erase("new-").await?;
    // The question of one that came late makes a folder.
    unit.computer.ask(sent("old-1", 1)).await?;
    let aged = std::process::Command::new("touch")
        .args(["-h", "-d", "8 days ago"])
        .arg(unit.folder.path().join(".adam/commands/erased.old-"))
        .status()?;
    assert!(aged.success());

    unit.computer.forget_commands(&[]).await?;

    assert_eq!(kept(&unit)?, ["commands/erased.new-"]);
    Ok(())
}

#[tokio::test]
async fn an_erase_of_no_key_prefix_does_nothing() -> Test {
    let unit = unit().await?;
    for prefix in ["", "..", "*", "a/b"] {
        let erased = unit.computer.erase(prefix).await;
        assert!(
            matches!(erased, Err(CommandError::Invalid(_))),
            "{erased:?}"
        );
    }
    Ok(())
}

/// Nothing tells whose the process is, so it is not ended, and nobody is told that all is gone.
#[tokio::test]
async fn a_forgotten_conversation_is_not_erased_while_a_process_of_it_may_run() -> Test {
    let unit = unit().await?;
    let text = "echo said; env -i sleep 60 >/dev/null 2>&1 & echo $! >left";
    unit.computer.start(sent("old-1", 1), &script(text)).await?;
    ended(&unit, sent("old-1", 1)).await?;
    let left = std::fs::read_to_string(unit.folder.path().join("left"))?;
    let folder = unit.folder.path().join(".adam/commands/old-1.1");

    let erased = unit.computer.erase("old-").await?;
    let (said, lives) = (folder.join("out").exists(), kill("0", left.trim())?);
    kill("KILL", left.trim())?;

    assert!(!erased && lives);
    assert!(!said, "what it printed");
    assert!(unit.computer.erase("old-").await?);
    assert_eq!(kept(&unit)?, ["commands/erased.old-"]);
    Ok(())
}

#[tokio::test]
async fn a_supervisor_of_a_forgotten_conversation_ends_with_what_reads_the_output() -> Test {
    let unit = unit().await?;
    let sending = sent("old-1", 1);
    unit.computer
        .start(sending, &script("echo up; sleep 60"))
        .await?;
    printed(&unit, sending, "up").await?;
    let folder = unit.folder.path().join(".adam/commands/old-1.1");
    let [group, ..] = process(&folder, "pgid")?;
    let [supervisor, ..] = process(&folder, "supervisor")?;
    // As before the command has said which its group is.
    std::fs::remove_file(folder.join("pgid"))?;

    let erased = started_again(&unit).await?.erase("old-").await?;
    let left = gone(&supervisor).await;
    kill("KILL", &format!("-{group}"))?;

    left?;
    assert!(erased);
    none_of_old_runs(&unit).await
}

/// A node API that keeps the answer of a `start` until it is let go, and says of each stop that it
/// is answered.
async fn holding_starts(
    folder: PathBuf,
    go: Arc<Semaphore>,
    told: Arc<Semaphore>,
) -> std::io::Result<Endpoint> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let execs = fake_node::Execs::default();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (folder, execs) = (folder.clone(), execs.clone());
            let (go, told) = (Arc::clone(&go), Arc::clone(&told));
            tokio::spawn(async move {
                let service = service_fn(move |request: Request<Incoming>| {
                    let (folder, execs) = (folder.clone(), execs.clone());
                    let (go, told) = (Arc::clone(&go), Arc::clone(&told));
                    async move {
                        let (head, body) = request.into_parts();
                        let body = body.collect().await?.to_bytes();
                        let said = String::from_utf8_lossy(&body);
                        let (start, stop) =
                            (said.contains("echo noroom"), said.contains("signalled"));
                        let request = Request::from_parts(head, Full::new(body));
                        let Ok(answer) = fake_node::serve(folder, execs, request).await;
                        if start {
                            drop(go.acquire().await);
                        }
                        if stop {
                            told.add_permits(1);
                        }
                        Ok::<_, hyper::Error>(answer)
                    }
                });
                let http = hyper::server::conn::http1::Builder::new();
                let _ = http.serve_connection(TokioIo::new(stream), service).await;
            });
        }
    });
    Ok(Endpoint {
        url,
        namespace: "test".into(),
        name: "computer".into(),
        token: "placeholder".into(),
        token_file: None,
        ca_pem: None,
        gateway: None,
        gateway_puts_token: false,
    })
}

/// What the file holds, once it is there.
async fn written(file: &Path) -> Result<String, Box<dyn Error>> {
    let until = Instant::now() + Duration::from_secs(10);
    while !file.is_symlink() && !file.exists() {
        assert!(Instant::now() < until, "no {}", file.display());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(std::fs::read_to_string(file).unwrap_or_default())
}

#[tokio::test]
async fn a_stop_before_the_answer_of_a_start_reaches_the_command() -> Test {
    for (why, removed) in [
        (Stop::Cancel, ".adam/commands"),
        (Stop::Halt, ".adam/commands"),
        (Stop::Halt, ".adam"),
    ] {
        let folder = Scratch::new()?;
        let (go, told) = (Arc::new(Semaphore::new(0)), Arc::new(Semaphore::new(0)));
        let path = folder.path().display().to_string();
        let held = holding_starts(folder.path().to_owned(), Arc::clone(&go), Arc::clone(&told));
        let computer = Computer::connect(&Settings {
            endpoint: held.await?,
            folder: None,
            state: Some(format!("{path}/.adam")),
        })
        .await?;
        let removes = script(&format!(
            "rm -rf {path}/{removed}; echo $$ >{path}/group.tmp; mv {path}/group.tmp {path}/group; sleep 30"
        ));
        let starting = computer.clone();
        let started = tokio::spawn(async move { starting.start(ONE, &removes).await });
        let group = written(&folder.path().join("group")).await?;

        let stopping = computer.clone();
        let stopped = tokio::spawn(async move {
            match why {
                Stop::Cancel => stopping.cancel(ONE, why).await.map(drop),
                Stop::Halt => stopping.halt(&[ONE], &[]).await.map(drop),
            }
        });
        // The computer has answered a stop that did not name the group.
        drop(told.acquire().await?);
        go.add_permits(1);

        match stopped.await? {
            // The mark of the computer's memory was among what was removed.
            Ok(()) | Err(CommandError::Changed) => {}
            Err(error) => return Err(error.into()),
        }
        assert!(matches!(started.await??, Started::Started));
        gone(group.trim())
            .await
            .map_err(|error| format!("{why:?} {removed}: {error}"))?;
    }
    Ok(())
}

#[tokio::test]
async fn a_connection_that_knows_no_group_answers_for_what_runs() -> Test {
    for why in [Stop::Cancel, Stop::Halt] {
        let unit = unit().await?;
        let path = unit.folder.path().display().to_string();
        let removes = script(&format!(
            "rm -rf {path}/.adam/commands; echo $$ >{path}/group.tmp; mv {path}/group.tmp {path}/group; sleep 30"
        ));
        unit.computer.start(ONE, &removes).await?;
        let group = written(&unit.folder.path().join("group")).await?;
        let again = started_again(&unit).await?;

        assert_eq!(again.ask(ONE).await?, Open::Running);
        match why {
            Stop::Cancel => assert_eq!(again.cancel(ONE, why).await?, Cancelled::Signalled),
            Stop::Halt => assert_eq!(again.halt(&[ONE], &[]).await?.told, ["k-1.1"]),
        }

        gone(group.trim()).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_start_of_a_core_whose_memory_was_dropped_starts_nothing() -> Test {
    let unit = unit().await?;
    unit.computer.keep_core_mark(b"before").await?;
    let other = started_again(&unit).await?;
    assert_eq!(other.forsake().await?, None);
    other.keep_core_mark(b"the next").await?;

    let started = unit.computer.start(ONE, &script("echo ran >ran")).await?;

    assert_eq!(started, Started::Forgotten);
    assert!(!unit.folder.path().join("ran").exists());
    Ok(())
}

/// A computer may hold other files where the connection keeps its own: a link to a folder of work
/// in the place of one of its folders, or a name that it gives to nothing.
fn foreign(work: &std::path::Path) -> std::io::Result<[PathBuf; 3]> {
    let held = work.join("project");
    std::fs::create_dir(&held)?;
    // Names that the connection could give, behind a link that it did not make.
    let files = ["kept", "old-1.1", "old-1"].map(|name| held.join(name));
    for file in &files {
        std::fs::write(file, "work")?;
    }
    Ok(files)
}

fn age(path: &std::path::Path) -> Test {
    let aged = std::process::Command::new("touch")
        .args(["-h", "-d", "8 days ago"])
        .arg(path)
        .status()?;
    assert!(aged.success(), "{path:?}");
    Ok(())
}

#[tokio::test]
async fn nothing_is_removed_through_a_link_in_the_place_of_a_folder_of_the_connection() -> Test {
    for folder in [".adam/commands", ".adam/writes"] {
        for clean in [
            "the whole memory",
            "a conversation",
            "a write",
            "what was let go",
        ] {
            let unit = unit().await?;
            let work = unit.folder.path();
            let files = foreign(work)?;
            std::fs::remove_dir_all(work.join(folder)).ok();
            std::os::unix::fs::symlink(work.join("project"), work.join(folder))?;
            let old = work.join("project/forgotten");
            std::fs::write(&old, "")?;
            age(&old)?;

            match clean {
                "the whole memory" => assert_eq!(unit.computer.forsake().await?, None),
                "a conversation" => assert!(unit.computer.erase("old-").await?),
                "a write" => unit.computer.forget_write("old-1").await?,
                _ => {
                    unit.computer.forget_commands(&["old-1"]).await?;
                }
            }

            for file in files {
                assert!(file.exists(), "{folder}, {clean}: {file:?}");
            }
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_name_that_the_connection_gives_to_nothing_stays() -> Test {
    let unit = unit().await?;
    let work = unit.folder.path();
    unit.computer
        .start(sent("old-1", 1), &script("echo said"))
        .await?;
    ended(&unit, sent("old-1", 1)).await?;
    let commands = work.join(".adam/commands");
    let writes = work.join(".adam/writes");
    std::fs::create_dir_all(&writes)?;
    std::fs::create_dir(commands.join("mine"))?;
    std::fs::create_dir(commands.join("old-notes"))?;
    std::fs::write(commands.join("erased."), "")?;
    std::fs::write(writes.join("mine"), "/none")?;
    std::fs::write(writes.join("old-draft.md"), "/none")?;
    std::os::unix::fs::symlink("erased", commands.join("erased.mine"))?;
    age(&commands.join("erased.mine"))?;

    unit.computer.forget_commands(&[]).await?;
    assert!(unit.computer.erase("old-").await?);
    assert_eq!(unit.computer.forsake().await?, None);

    let mut left = [
        "commands/erased.",
        "commands/erased.mine",
        "commands/mine",
        "commands/old-notes",
        "writes/mine",
        "writes/old-draft.md",
    ]
    .map(str::to_owned);
    left.sort();
    assert_eq!(kept(&unit)?, left);
    Ok(())
}

#[tokio::test]
async fn what_is_kept_under_a_name_of_the_part_is_removed() -> Test {
    // The numbers of a name are written with letters as well as digits.
    let key = Key::numbered(0xd3c2_9ecc_f390_b22a, 0x1c1c).to_string();
    let sending = Sending {
        key: &key,
        number: 1,
    };
    for clean in ["the whole memory", "a conversation", "what was let go"] {
        let unit = unit().await?;
        unit.computer.start(sending, &script("echo said")).await?;
        ended(&unit, sending).await?;
        let record = unit.folder.path().join(format!(".adam/commands/{key}.1"));
        let writes = unit.folder.path().join(".adam/writes");
        std::fs::create_dir_all(&writes)?;
        std::fs::write(writes.join(&key), "/none")?;

        match clean {
            "the whole memory" => assert_eq!(unit.computer.forsake().await?, None),
            "a conversation" => assert!(unit.computer.erase("d3c29eccf390b22a-").await?),
            _ => {
                unit.computer.forget_commands(&[&key]).await?;
                age(&record.join("forgotten"))?;
                unit.computer.forget_commands(&[]).await?;
            }
        }

        assert!(!record.exists(), "{clean}");
        if clean != "what was let go" {
            assert!(!writes.join(&key).exists(), "{clean}");
        }
    }
    Ok(())
}
