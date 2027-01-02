//! Rows of docs/architecture/failure.md, "What has to pass", with the real programs: one of them is killed while a
//! command runs, or the disk of the body is full. The command and the write of a file take place once, and what was said is not lost.
//!
//! What it needs is said in `harness`.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use adam_link::word::Word;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use adam_box::Status;
use adam_contract::body::v1beta1::ForgetRequest;
use adam_contract::body::v1beta1::event::Data;
use adam_contract::core::v1beta1::Outcome;

#[expect(dead_code, reason = "the rows look at no file that the body keeps")]
mod harness;

use adam_conformance_link::fake::model::Trouble;

use harness::{Body, let_go, until};

/// The command says that it runs, and adds its line only after what is killed has been killed.
const FIRST: &str =
    "run printf s >> /work/started; sleep 10; printf 'once\\n' >> /work/command.txt";

/// Said while the command runs. The model writes the file once it has these words.
const SECOND: &str = r#"call write {"path":"/work/second.txt","content":"said-in-between"}"#;

enum Target {
    Core,
    Launcher,
    Sandbox,
    Brain,
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_core() {
    row(Target::Core).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_launcher() {
    row(Target::Launcher).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_sandbox() {
    row(Target::Sandbox).await;
}

#[tokio::test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
async fn restart_no_loss_of_the_brain() {
    row(Target::Brain).await;
}

/// The size of the filesystem in memory that the body of the row "disk full" is in.
const SMALL_DISK: u64 = 1 << 30;

/// The folder that the filesystem is mounted on, said to the run that is inside.
const ON_SMALL_DISK: &str = "ADAM_CORE_LINUX_TEST_SMALL_DISK";

#[test]
#[ignore = "needs the programs of the other parts built, a sluice and Docker"]
fn the_disk_is_full() {
    // Nothing is filled but a filesystem that was mounted for this run, which bubblewrap does without being root.
    let disk = tempfile::tempdir().unwrap();
    let status = Command::new("bwrap")
        .args(["--dev-bind", "/", "/", "--size"])
        .arg(SMALL_DISK.to_string())
        .arg("--tmpfs")
        .arg(disk.path())
        .arg("--")
        .arg(std::env::current_exe().unwrap())
        .args(["--ignored", "--exact", "--nocapture", "on_a_small_disk"])
        .env(ON_SMALL_DISK, disk.path())
        .status()
        .unwrap();
    assert!(status.success());
}

/// Takes all the room that is left on the filesystem of `path`.
fn fill(path: &Path) {
    let mut file = File::create(path).unwrap();
    let mut size = 1 << 20;
    while size > 0 {
        if file.write_all(&vec![1; size]).is_err() {
            size /= 2;
        }
    }
}

/// Not a row of its own: the run inside the small filesystem.
#[tokio::test]
#[ignore = "run by the_disk_is_full"]
async fn on_a_small_disk() {
    // A run of all the ignored tests comes here with no filesystem of its own, and has nothing to fill.
    let Some(disk) = std::env::var_os(ON_SMALL_DISK) else {
        return;
    };
    let disk = Path::new(&disk);
    let mut body = Body::start_in(disk).await;
    body.say("first", FIRST).await;
    started(&body).await;

    let filler = disk.join("filler");
    fill(&filler);
    let refused = body.try_say("second", SECOND).await;
    assert!(refused.is_err(), "new input was taken on a full disk");
    // The command ends while the disk is full.
    let command = body.work().join("command.txt");
    let ended = async {
        while !command.exists() {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(30), ended).await;
    waited.expect("the command did not go on");
    fs::remove_file(&filler).unwrap();

    // Who said it says it again once there is room.
    let again = async {
        while body.try_say("second", SECOND).await.is_err() {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(30), again).await;
    waited.expect("no input is taken though there is room");
    through(&mut body, true).await;
    body.end().await;
}

async fn started(body: &Body) {
    let started = body.work().join("started");
    let running = async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let waited = tokio::time::timeout(Duration::from_secs(60), running).await;
    waited.expect("the command did not start");
}

async fn row(target: Target) {
    let mut body = Body::start().await;
    body.say("first", FIRST).await;
    started(&body).await;
    body.say("second", SECOND).await;

    match &target {
        Target::Core => body.kill_core().await,
        Target::Launcher => body.kill_launcher().await,
        Target::Sandbox => body.kill_part("adam-sandbox"),
        Target::Brain => body.kill_part("adam-brain-llm"),
    }

    // A sandbox that is gone offers no file to write, and the model is told that.
    through(&mut body, !matches!(target, Target::Sandbox)).await;
    body.end().await;
}

/// Sees both inputs answered, and the command and the write done once. With `must_write`, the write has to be done.
/// Reads until both inputs are answered and every action that was sent has an end, and gives the
/// ends by action.
async fn answered_and_ended(body: &mut Body) -> BTreeMap<String, Vec<(String, Outcome)>> {
    let (mut sent, mut answered) = (BTreeSet::new(), BTreeSet::new());
    let mut ends = BTreeMap::<String, Vec<(String, Outcome)>>::new();
    let mut types = BTreeMap::new();
    body.read_until(|data| {
        match data {
            Data::ActionSent(action) => {
                let content = action.content.as_ref().unwrap();
                types.insert(action.repeat_key.clone(), content.r#type.clone());
                sent.insert(action.repeat_key.clone());
            }
            Data::ActionEnded(ended) => {
                let end = ended.end.as_ref().unwrap();
                ends.entry(ended.repeat_key.clone())
                    .or_default()
                    .push((types[&ended.repeat_key].clone(), end.outcome()));
            }
            Data::Said(said) => {
                answered.extend(said.say.iter().flat_map(|say| say.answers.clone()));
            }
            _ => {}
        }
        answered.len() == 2 && sent.iter().all(|key| ends.contains_key(key))
    })
    .await;
    ends
}

async fn through(body: &mut Body, must_write: bool) {
    let ends = answered_and_ended(body).await;
    // A command that still runs has the time to end.
    tokio::time::sleep(Duration::from_secs(15)).await;

    assert!(ends.values().all(|ends| ends.len() == 1), "{ends:?}");
    let read = |file: &str| fs::read_to_string(body.work().join(file)).unwrap_or_default();
    assert_eq!(
        read("started"),
        "s",
        "the command was started again: {ends:?}"
    );
    assert_eq!(read("command.txt"), "once\n", "{ends:?}");
    let written = ends
        .values()
        .flatten()
        .any(|(what, outcome)| what == "write" && *outcome == Outcome::Done);
    assert!(written || !must_write, "{ends:?}");
    let second = if written { "said-in-between" } else { "" };
    assert_eq!(read("second.txt"), second, "{ends:?}");
}

const LAUNCHER_POINTS: &str = include_str!("../../../run/launcher/stop-points");

/// The places that this conversation never brings the launcher to. It forgets nothing, so nothing
/// is dropped or erased, and no part prints so much that its log is cut. The launcher's own test
/// stops it at the places of this list, but for the two of the log.
const NOT_REACHED: [&str; 7] = [
    "folder-identity.after",
    "folder-identity.before",
    "folder.after",
    "log.after",
    "log.before",
    "settled-name.after",
    "settled-name.before",
];

/// A conversation with a command and a write, over one death of `program` at `point`. Nothing is
/// done twice, and both inputs are answered. Gives whether the program came to the point.
async fn dies_at(program: &str, point: &str) -> bool {
    println!("== {program} {point}");
    let mut body = Body::start_stopping_at(program, point).await;
    body.say("first", FIRST).await;
    // The sandbox's row writes in a folder that is not there yet.
    let second = if program == "sandbox" {
        SECOND.replace("/work/second", "/work/made/second")
    } else {
        SECOND.to_owned()
    };
    body.say("second", &second).await;
    let ends = answered_and_ended(&mut body).await;
    // A command that still runs has the time to end.
    tokio::time::sleep(Duration::from_secs(12)).await;
    body.revive().await;

    assert!(
        ends.values().all(|ends| ends.len() == 1),
        "{point}: {ends:?}"
    );
    let read = |file: &str| fs::read_to_string(body.work().join(file)).unwrap_or_default();
    assert!(
        ["", "s"].contains(&read("started").as_str()),
        "{point}: the command was started again: {ends:?}"
    );
    assert!(
        ["", "once\n"].contains(&read("command.txt").as_str()),
        "{point}: {ends:?}"
    );
    let written = if program == "sandbox" {
        "made/second.txt"
    } else {
        "second.txt"
    };
    assert!(
        ["", "said-in-between"].contains(&read(written).as_str()),
        "{point}: {ends:?}"
    );
    if program != "sandbox" {
        forgets_under_the_stop(&mut body, point).await;
    }
    body.end().await > 0
}

/// Forgets the conversation, and then once more, which finds nothing to forget.
async fn forgets_under_the_stop(body: &mut Body, point: &str) {
    for key in ["forget", "again"] {
        within_of_a_forgetting(body, key).await;
        assert_eq!(
            body.holding("said-in-between"),
            Vec::<PathBuf>::new(),
            "{point}"
        );
    }
}

/// Dies at each of `points` in turn. Those of `not_reached`, and no others, are never come to.
async fn dies_at_points(
    program: &str,
    points: impl Iterator<Item = &str> + Clone,
    not_reached: &[&str],
) {
    let mut missed = Vec::new();
    for point in points.clone() {
        if !dies_at(program, point).await {
            missed.push(point);
        }
    }
    let expected = points
        .filter(|point| not_reached.contains(point))
        .collect::<Vec<_>>();
    assert_eq!(missed, expected, "the places that it never came to");
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn the_launcher_dies_at_each_write_0() {
    let points = LAUNCHER_POINTS.lines().step_by(4);
    dies_at_points("launcher", points, &NOT_REACHED).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn the_launcher_dies_at_each_write_1() {
    let points = LAUNCHER_POINTS.lines().skip(1).step_by(4);
    dies_at_points("launcher", points, &NOT_REACHED).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn the_launcher_dies_at_each_write_2() {
    let points = LAUNCHER_POINTS.lines().skip(2).step_by(4);
    dies_at_points("launcher", points, &NOT_REACHED).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn the_launcher_dies_at_each_write_3() {
    let points = LAUNCHER_POINTS.lines().skip(3).step_by(4);
    dies_at_points("launcher", points, &NOT_REACHED).await;
}

const CORE_POINTS: &str = include_str!("../stop-points");

/// The places of a full disk, which this conversation has none of, and of events that no record
/// goes with.
const CORE_NOT_REACHED: [&str; 8] = [
    "events.after",
    "events.before",
    // A brain that has run a command has something to forget, and has it again once it began anew.
    "forget-nothing.after",
    "forget-nothing.before",
    "probe.after",
    "probe.before",
    "reserve-release.after",
    "reserve-release.before",
];

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a core with stop-points"]
async fn the_core_dies_at_each_write_0() {
    let points = CORE_POINTS.lines().step_by(2);
    dies_at_points("core", points, &CORE_NOT_REACHED).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a core with stop-points"]
async fn the_core_dies_at_each_write_1() {
    let points = CORE_POINTS.lines().skip(1).step_by(2);
    dies_at_points("core", points, &CORE_NOT_REACHED).await;
}

const SANDBOX_POINTS: &str = include_str!("../../../parts/sandbox/stop-points");

/// The places of a write over a file and of a removal, which this conversation has neither of.
const SANDBOX_NOT_REACHED: [&str; 4] = [
    "remove.after",
    "remove.before",
    "rename.after",
    "rename.before",
];

#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a sandbox with stop-points"]
async fn the_sandbox_dies_at_each_write_of_its_file_tool() {
    dies_at_points("sandbox", SANDBOX_POINTS.lines(), &SANDBOX_NOT_REACHED).await;
}

/// `cancel` of a command that was accepted and has not started, given while the brain is dead: the
/// command never runs, the brain says that it stopped, and the body becomes idle.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn a_cancel_before_the_start() {
    let mut body = Body::start_stopping_at("launcher", "box-name.after").await;
    let held = body.hold_before_start(FIRST).await;
    body.kill_part("adam-brain-llm");
    body.cancel("cancel").await;
    until("the end of the box, not started", || {
        matches!(held.state().unwrap().status, Status::NotStarted { .. })
    })
    .await;
    let_go(&held).await;
    let events = body.read_until(|data| matches!(data, Data::Said(_))).await;
    let done = events.iter().any(|data| {
        matches!(data, Data::ActionEnded(ended)
            if ended.end.as_ref().is_some_and(|end| end.outcome() == Outcome::Done))
    });
    assert!(!done, "the cancelled command is said to be done");
    for name in ["started", "command.txt"] {
        assert!(
            !body.work().join(name).exists(),
            "the cancelled command ran"
        );
    }
    body.idle().await;
    body.end().await;
}

/// A start that takes so long that the part that sent it is gone: the one that comes after it
/// follows the box that waits, starts nothing of its own, and the command runs once.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn a_slow_start() {
    let mut body = Body::start_stopping_at("launcher", "box-name.after").await;
    let held = body.hold_before_start(FIRST).await;
    let first = body.part("adam-sandbox");
    body.kill_part("adam-sandbox");
    until("the sandbox again", || {
        body.part("adam-sandbox")
            .is_some_and(|id| Some(id) != first)
    })
    .await;
    // It has registered and was asked for the command, well within the time in which that may start.
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(
        matches!(held.state().unwrap().status, Status::Waiting),
        "the box that is held was settled"
    );
    let_go(&held).await;
    let events = body.read_until(|data| matches!(data, Data::Said(_))).await;
    assert!(
        events
            .iter()
            .any(|data| matches!(data, Data::ActionEnded(ended)
            if ended.end.as_ref().is_some_and(|end| end.outcome() == Outcome::Done))),
        "the command did not end done"
    );
    for (name, said) in [("started", "s"), ("command.txt", "once\n")] {
        let file = fs::read_to_string(body.work().join(name)).unwrap();
        assert_eq!(file, said, "the command runs once");
    }
    body.end().await;
}

/// A start that is held for longer than a command may wait for one: the command does not run, and
/// ends as stopped.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes, and a launcher with stop-points"]
async fn a_start_held_past_its_time() {
    let mut body = Body::start_stopping_at("launcher", "box-name.after").await;
    let held = body.hold_before_start(FIRST).await;
    let first = body.part("adam-sandbox");
    body.kill_part("adam-sandbox");
    until("the sandbox again", || {
        body.part("adam-sandbox")
            .is_some_and(|id| Some(id) != first)
    })
    .await;
    // A command of the brain may start within 10 s of when it was sent.
    tokio::time::sleep(Duration::from_secs(12)).await;
    let_go(&held).await;
    let events = body.read_until(|data| matches!(data, Data::Said(_))).await;
    let ends: Vec<Outcome> = events
        .iter()
        .filter_map(|data| match data {
            Data::ActionEnded(ended) => ended.end.as_ref().map(|end| end.outcome()),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        [Outcome::Cancelled],
        "the command did not end stopped"
    );
    for name in ["started", "command.txt"] {
        assert!(!body.work().join(name).exists(), "the command ran");
    }
    body.end().await;
}

/// `full` where `ADAM_STABILITY_FULL` is set, as the stability run sets it, else `short`: the
/// numbers of docs/architecture/failure.md take too long for every change.
fn times<T>(short: T, full: T) -> T {
    if std::env::var_os("ADAM_STABILITY_FULL").is_some() {
        full
    } else {
        short
    }
}

/// How soon a hung plugin has to be ended.
const HANG_LIMIT: Duration = Duration::from_secs(10);

/// Whether the process is there and has not ended.
fn lives(id: i32) -> bool {
    let stat = fs::read_to_string(format!("/proc/{id}/stat")).unwrap_or_default();
    stat.rsplit_once(") ")
        .is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
}

/// Waits until `done`, which has to be within `limit`, and gives how long it took.
async fn within(limit: Duration, what: &str, mut done: impl FnMut() -> bool) -> Duration {
    let since = tokio::time::Instant::now();
    while !done() {
        assert!(since.elapsed() < limit, "{what} was not within {limit:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    since.elapsed()
}

/// `SIGSTOP` to the plugin that runs `program`, again and again. It is ended, it is started again
/// and the work goes on.
async fn hangs(program: &str) {
    let mut body = Body::start().await;
    for round in 1..=times(2, 20) {
        within(Duration::from_secs(30), "a start of the plugin", || {
            body.part(program).is_some()
        })
        .await;
        // It has the time to attach and to register.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let held = body.part(program).unwrap();
        let id = rustix::process::Pid::from_raw(held).unwrap();
        rustix::process::kill_process(id, rustix::process::Signal::STOP).unwrap();
        let took = within(HANG_LIMIT, "the end of the hung plugin", || !lives(held)).await;
        println!("round {round}: ended after {took:?}");
        within(Duration::from_secs(30), "a new start of the plugin", || {
            body.part(program).is_some()
        })
        .await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let file = format!("round{round}.txt");
        let say = format!(r#"call write {{"path":"/work/{file}","content":"on"}}"#);
        body.say(&format!("key{round}"), &say).await;
        let number = round as u64;
        body.read_until(|data| {
            matches!(data, Data::Said(said)
                if said.say.iter().any(|say| say.answers.contains(&number)))
        })
        .await;
        let written = fs::read_to_string(body.work().join(&file)).unwrap_or_default();
        assert_eq!(written, "on", "round {round}");
    }
    body.end().await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_hung_sandbox_is_ended_and_started_again() {
    hangs("adam-sandbox").await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_hung_brain_is_ended_and_started_again() {
    hangs("adam-brain-llm").await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_hung_host_is_ended_and_started_again() {
    hangs("adam-host").await;
}

/// `SIGSTOP` to the core for longer than a part may be silent, and then `SIGCONT`, with a command that
/// runs all the while. The parts of the devices go on as the processes that they are, and the command
/// is neither cut nor run again. The brain, which lost the core, may be a new process: it takes what
/// is attached within [`HANG_LIMIT`] and loses nothing of what was heard and done.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn the_parts_of_a_core_that_hung_stay_and_the_work_goes_on() {
    const PARTS: [&str; 3] = ["adam-sandbox", "adam-host", "adam-tools"];
    const LONG: &str =
        "run printf s >> /work/started; sleep 60; printf 'once\\n' >> /work/command.txt";
    let mut body = Body::start_with_tools().await;
    // Twice and more: what ended so is not counted as a failure, and is started again as fast.
    for round in 1..=times(2, 5) {
        for file in ["started", "command.txt", "second.txt"] {
            // The first round finds none.
            let _ = fs::remove_file(body.work().join(file));
        }
        body.say(&format!("long{round}"), LONG).await;
        started(&body).await;
        let held = PARTS.map(|program| body.part(program).unwrap());
        let (began, _) = body.attached("mind").await;
        body.signal_core(rustix::process::Signal::STOP);
        tokio::time::sleep(Duration::from_secs(30)).await;
        body.signal_core(rustix::process::Signal::CONT);
        body.say(&format!("second{round}"), SECOND).await;
        let woke = tokio::time::Instant::now();
        loop {
            let (begun, up) = body.attached("mind").await;
            if up && begun > began {
                break;
            }
            assert!(
                woke.elapsed() < HANG_LIMIT,
                "round {round}: no new brain within {HANG_LIMIT:?}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        // A part that was found silent would be ended within this.
        tokio::time::sleep(HANG_LIMIT).await;
        let now = PARTS.map(|program| body.part(program).unwrap_or_default());
        assert_eq!(now, held, "round {round}: a part was ended");

        let inputs = [2 * round as u64 - 1, 2 * round as u64];
        let mut answered = BTreeSet::new();
        body.read_until(|data| {
            if let Data::Said(said) = data {
                answered.extend(said.say.iter().flat_map(|say| say.answers.clone()));
            }
            inputs.iter().all(|number| answered.contains(number))
        })
        .await;
        // A command that still runs has the time to end.
        tokio::time::sleep(Duration::from_secs(25)).await;
        let read = |file: &str| fs::read_to_string(body.work().join(file)).unwrap_or_default();
        assert_eq!(read("started"), "s", "round {round}");
        assert_eq!(read("command.txt"), "once\n", "round {round}");
    }
    body.end().await;
}

/// What is done with the body between a halt and its `resume`.
#[derive(Clone, Copy, PartialEq)]
enum Between {
    Nothing,
    CoreKilled,
    /// The sandbox is stopped before the halt, so that it signals nothing, is then killed, and
    /// `resume` comes before it is back.
    SandboxKilled,
    /// The sandbox is stopped before the halt. The stop that it has not read is lost with its
    /// connection to the core, and `resume` comes before it is back.
    LinkCut,
}

/// The inputs that wait when the halt comes.
const QUEUED: u64 = 1000;

/// Whether a process runs with `argument` as one of its arguments.
fn runs(argument: &str) -> bool {
    let all = fs::read_dir("/proc").unwrap().flatten();
    all.filter_map(|entry| fs::read(entry.path().join("cmdline")).ok())
        .any(|line| {
            line.split(|byte| *byte == 0)
                .any(|one| one == argument.as_bytes())
        })
}

/// `halt` during a command with inputs queued behind it. The command's group is signalled within
/// 1 s, nothing starts until `resume`, and nothing of the halted command after it.
async fn halts(between: Between) {
    let mut body = Body::start().await;
    // A number that no other command on this machine sleeps for.
    let seconds = format!("{}", 100_000 + std::process::id() * 10 + between as u32);
    let command = format!("run sleep {seconds}; printf on >> /work/after.txt");
    body.say("first", &command).await;
    within(Duration::from_secs(60), "the command", || runs(&seconds)).await;
    for one in 0..QUEUED {
        body.say(&format!("queued{one}"), "note").await;
    }
    assert!(runs(&seconds), "the command ended before the halt");

    let held = matches!(between, Between::SandboxKilled | Between::LinkCut);
    let sandbox = held.then(|| {
        let id = body.part("adam-sandbox").unwrap();
        let id = rustix::process::Pid::from_raw(id).unwrap();
        rustix::process::kill_process(id, rustix::process::Signal::STOP).unwrap();
        id
    });
    let number = body.halt().await;
    if let Some(sandbox) = sandbox {
        assert!(
            runs(&seconds),
            "the signal came before the sandbox was held"
        );
        if between == Between::LinkCut {
            // The stop has the time to reach the connection.
            tokio::time::sleep(Duration::from_millis(500)).await;
            let lost = body.cut_link(sandbox.as_raw_nonzero().get());
            assert!(
                lost.iter()
                    .any(|word| matches!(word.word, Some(Word::Stop(_)))),
                "no stop was lost: {lost:?}"
            );
        } else {
            rustix::process::kill_process(sandbox, rustix::process::Signal::KILL).unwrap();
        }
        body.resume(number).await;
        if between == Between::LinkCut {
            rustix::process::kill_process(sandbox, rustix::process::Signal::CONT).unwrap();
        }
        within(Duration::from_secs(60), "the end of the command", || {
            !runs(&seconds)
        })
        .await;
    } else {
        let took = within(Duration::from_secs(1), "the signal to the command", || {
            !runs(&seconds)
        })
        .await;
        println!("signalled within {took:?}");
        if between == Between::CoreKilled {
            body.kill_core().await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
        body.resume(number).await;
    }

    // The first input and all that were queued are answered.
    let mut answered = BTreeSet::new();
    let events = body
        .read_until(|data| {
            if let Data::Said(said) = data {
                answered.extend(said.say.iter().flat_map(|say| say.answers.clone()));
            }
            answered.contains(&(QUEUED + 1))
        })
        .await;
    let halted = events
        .iter()
        .position(|data| matches!(data, Data::Halt(halt) if halt.halted && halt.number == number))
        .expect("no event tells of the halt");
    let over = events[halted..]
        .iter()
        .position(|data| matches!(data, Data::Halt(halt) if !halt.halted))
        .expect("no event tells of the resume");
    let sent = events[halted..halted + over]
        .iter()
        .filter(|data| matches!(data, Data::ActionSent(_)))
        .collect::<Vec<_>>();
    assert!(sent.is_empty(), "started while halted: {sent:?}");
    let again = events[halted..]
        .iter()
        .filter_map(|data| match data {
            Data::ActionSent(sent) => sent.content.as_ref(),
            _ => None,
        })
        .filter(|content| String::from_utf8_lossy(&content.arguments).contains(&seconds))
        .collect::<Vec<_>>();
    assert!(again.is_empty(), "the halted command came again: {again:?}");
    assert!(!body.work().join("after.txt").exists(), "it ran to its end");
    body.end().await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_halt_stops_the_command() {
    for _ in 0..times(1, 50) {
        halts(Between::Nothing).await;
    }
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_halt_holds_over_a_death_of_the_core() {
    for _ in 0..times(1, 50) {
        halts(Between::CoreKilled).await;
    }
}

/// The stop that was lost with the link is sent again, both when the part is back and when it says
/// that the command runs. Either is enough: the row fails only with both taken out.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_halt_stops_the_command_over_a_cut_link() {
    for _ in 0..times(1, 50) {
        halts(Between::LinkCut).await;
    }
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_halt_stops_the_command_of_a_sandbox_that_dies() {
    for _ in 0..times(1, 20) {
        halts(Between::SandboxKilled).await;
    }
}

/// All of it dies at once, the command with it. Nothing of that is done again, both inputs are
/// answered and each action has one end.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn restart_no_loss_of_the_whole_body() {
    let mut body = Body::start().await;
    body.say("first", FIRST).await;
    started(&body).await;
    body.say("second", SECOND).await;
    body.kill_all().await;
    let ends = answered_and_ended(&mut body).await;
    // A command that still ran would have written by now.
    tokio::time::sleep(Duration::from_secs(15)).await;

    assert!(ends.values().all(|ends| ends.len() == 1), "{ends:?}");
    let read = |file: &str| fs::read_to_string(body.work().join(file)).unwrap_or_default();
    assert_eq!(
        read("started"),
        "s",
        "the command was started again: {ends:?}"
    );
    assert_eq!(
        read("command.txt"),
        "",
        "the command outlived the kill: {ends:?}"
    );
    assert!(
        ["", "said-in-between"].contains(&read("second.txt").as_str()),
        "{ends:?}"
    );
    body.end().await;
}

/// The model's API fails in each of the ways of docs/architecture/failure.md, a few times in a row.
/// The brain asks again, and what it was told is done once. No answer at all takes the brain 5
/// minutes to give up, so only the stability run waits for that.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn the_work_goes_on_after_the_models_api_fails() {
    use Trouble::{BrokenStream, Overloaded, ServerError, Silence, TooManyRequests};
    let mut body = Body::start().await;
    let mut failures = vec![TooManyRequests, ServerError, Overloaded, BrokenStream];
    if times(false, true) {
        failures.push(Silence);
    }
    for (number, failure) in (1_u64..).zip(failures) {
        let times = if failure == Silence { 1 } else { 3 };
        body.fake.trouble(&vec![failure; times]);
        let asked = body.fake.requests();
        let file = format!("api{number}.txt");
        let say = format!(r#"call write {{"path":"/work/{file}","content":"on"}}"#);
        body.say(&format!("key{number}"), &say).await;
        let waits = Duration::from_secs(if failure == Silence { 360 } else { 0 });
        tokio::time::sleep(waits).await;
        let events = body
            .read_until(|data| {
                matches!(data, Data::Said(said)
                    if said.say.iter().any(|say| say.answers.contains(&number)))
            })
            .await;
        let written = fs::read_to_string(body.work().join(&file)).unwrap_or_default();
        assert_eq!(written, "on", "{failure:?}");
        let writes = events.iter().filter(|data| {
            let Data::ActionSent(sent) = data else {
                return false;
            };
            let content = sent.content.as_ref();
            content.is_some_and(|it| String::from_utf8_lossy(&it.arguments).contains(file.as_str()))
        });
        assert_eq!(writes.count(), 1, "{failure:?}");
        let more = body.fake.requests() - asked;
        assert!(more > times as u32, "{failure:?}: asked {more} times");
    }
    body.end().await;
}

/// Gives the input number `number` that has the model call the tool, and gives how the call ended,
/// once the input is answered. `during` runs when the call has gone out.
async fn calls_a_tool(
    body: &mut Body,
    number: u64,
    call: &str,
    during: impl FnOnce(&Body),
) -> Outcome {
    body.say(&format!("tool{number}"), &format!("call notes__{call}"))
        .await;
    let mut taken = false;
    let mut sent = None;
    // A read begins at the first event: the call is the one after what was said here.
    let events = body
        .read_until(|data| match data {
            Data::Input(input) => {
                taken |= input.input.as_ref().is_some_and(|i| i.number == number);
                false
            }
            Data::ActionSent(action) if taken => {
                let content = action.content.as_ref().unwrap();
                let called = content.device.starts_with("notes");
                if called {
                    sent = Some(action.repeat_key.clone());
                }
                called
            }
            _ => false,
        })
        .await;
    drop(events);
    during(body);
    let key = sent.unwrap();
    let events = body
        .read_until(|data| {
            matches!(data, Data::Said(said)
                if said.say.iter().any(|say| say.answers.contains(&number)))
        })
        .await;
    let mut ends = events.iter().filter_map(|data| match data {
        Data::ActionEnded(ended) if ended.repeat_key == key => ended.end.as_ref(),
        _ => None,
    });
    let end = ends.next().expect("the call has no end");
    assert!(ends.next().is_none(), "the call ended twice");
    end.outcome()
}

/// The connection to a tool server dies during a call, and the server hangs during one. The call
/// has one end that is not "done", it is not made again, and the next call is answered.
#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_tool_server_connection_dies_and_the_server_hangs() {
    let mut body = Body::start_with_tools().await;
    // Until the connection has listed the tools of the server.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let first = calls_a_tool(&mut body, 1, r#"echo {"a":1}"#, |_| {}).await;
    assert_eq!(first, Outcome::Done);

    let died = calls_a_tool(&mut body, 2, r#"slow {"ms":8000}"#, |body| {
        body.kill_part("adam-tools");
    })
    .await;
    assert_ne!(died, Outcome::Done);
    tokio::time::sleep(Duration::from_secs(8)).await;
    let after = calls_a_tool(&mut body, 3, r#"echo {"a":2}"#, |_| {}).await;
    assert_eq!(after, Outcome::Done);

    // Longer than the connection waits for a call.
    let hung = calls_a_tool(&mut body, 4, r#"slow {"ms":120000}"#, |_| {}).await;
    assert_ne!(hung, Outcome::Done);
    let last = calls_a_tool(&mut body, 5, r#"echo {"a":3}"#, |_| {}).await;
    assert_eq!(last, Outcome::Done);
    body.end().await;
}

/// What is killed at a random moment of a forgetting.
#[derive(Clone, Copy)]
enum Struck {
    Brain,
    Core,
    Launcher,
    Connection,
    WholeBody,
}

async fn strike(body: &mut Body, struck: Struck) {
    let part = match struck {
        Struck::Brain => "adam-brain-llm",
        Struck::Connection => "adam-tools",
        Struck::Core => return body.kill_core().await,
        Struck::Launcher => return body.kill_launcher().await,
        Struck::WholeBody => return body.kill_all().await,
    };
    // A forgetting starts the brain anew, so there may be none at this moment.
    if let Some(id) = body.part(part).and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process(id, rustix::process::Signal::KILL);
    }
}

/// What is to be forgotten: it is said, in a command, and to the tool server.
fn words(round: u32) -> String {
    format!("word-to-forget-{round}-of-them")
}

/// A conversation of a command and a call of a tool, up to its answer.
async fn converse(body: &mut Body, round: u32) {
    let words = words(round);
    let said = format!(
        "{words}\nrun printf %s {round} > /work/round{round}; echo {words}\ncall notes__echo {{\"a\":\"{words}\"}}"
    );
    body.say(&format!("round{round}"), &said).await;
    // What was before is forgotten, so this answer is the one of this round.
    body.read_until(|data| matches!(data, Data::Said(_))).await;
}

/// The moments are spread evenly over the time that a forgetting takes with nothing killed, and a
/// little past it.
async fn forgets(struck: Struck) {
    let rounds = times(2, 50);
    let mut body = Body::start_with_tools().await;
    // Until the connection has listed the tools of the server.
    tokio::time::sleep(Duration::from_secs(5)).await;

    converse(&mut body, 0).await;
    assert!(
        !body.holding(&words(0)).is_empty(),
        "nothing kept the words"
    );
    let from = Instant::now();
    assert_eq!(body.forget("round0").await, Vec::<String>::new());
    let takes = from.elapsed();

    for round in 1..=rounds {
        let before = body.fake.requests();
        converse(&mut body, round).await;
        let last = words(round - 1);
        assert!(!body.fake.told(&last, before), "the model was told {last}");

        let key = format!("round{round}");
        let forget = ForgetRequest {
            key: key.clone(),
            brain: String::new(),
        };
        let mut client = body.client.clone();
        let call = tokio::spawn(async move { client.forget(forget).await });
        tokio::time::sleep(takes * (round - 1) * 6 / (rounds * 5)).await;
        strike(&mut body, struck).await;
        // Its answer may be lost with the core; the same call again says what is left.
        let _ = call.await;
        within_of_a_forgetting(&mut body, &key).await;

        let words = words(round);
        assert_eq!(body.holding(&words), Vec::<PathBuf>::new(), "round {round}");
        let file = body.work().join(format!("round{round}"));
        assert_eq!(fs::read_to_string(file).unwrap(), round.to_string());
    }
    let before = body.fake.requests();
    converse(&mut body, rounds + 1).await;
    assert!(!body.fake.told(&words(rounds), before));
    body.end().await;
}

async fn within_of_a_forgetting(body: &mut Body, key: &str) {
    let from = Instant::now();
    loop {
        let left = body.forget(key).await;
        if left.is_empty() {
            return;
        }
        assert!(
            from.elapsed() < Duration::from_secs(60),
            "left with {left:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn forgetting_goes_on_after_the_death_of_the_brain() {
    forgets(Struck::Brain).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn forgetting_goes_on_after_the_death_of_the_core() {
    forgets(Struck::Core).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn forgetting_goes_on_after_the_death_of_the_launcher() {
    forgets(Struck::Launcher).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn forgetting_goes_on_after_the_death_of_the_connection() {
    forgets(Struck::Connection).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn forgetting_goes_on_after_the_death_of_the_whole_body() {
    forgets(Struck::WholeBody).await;
}

#[tokio::test]
#[ignore = "takes what the_first_conversation takes"]
async fn a_hung_tool_server_connection_is_ended_and_started_again() {
    let mut body = Body::start_with_tools().await;
    within(Duration::from_secs(30), "a start of the connection", || {
        body.part("adam-tools").is_some()
    })
    .await;
    tokio::time::sleep(Duration::from_secs(5)).await;
    let held = body.part("adam-tools").unwrap();
    let id = rustix::process::Pid::from_raw(held).unwrap();
    rustix::process::kill_process(id, rustix::process::Signal::STOP).unwrap();
    let took = within(HANG_LIMIT, "the end of the hung connection", || {
        !lives(held)
    })
    .await;
    println!("ended after {took:?}");
    within(
        Duration::from_secs(60),
        "a new start of the connection",
        || body.part("adam-tools").is_some_and(|new| new != held),
    )
    .await;
    // Until the new connection has listed the tools of the server.
    tokio::time::sleep(Duration::from_secs(5)).await;
    let next = calls_a_tool(&mut body, 1, r#"echo {"a":1}"#, |_| {}).await;
    assert_eq!(next, Outcome::Done);
    body.end().await;
}

/// What one number stands for the samples of a quarter of the long run.
fn mean(part: &[u64]) -> u64 {
    part.iter().sum::<u64>() / part.len() as u64
}

/// The highest of them, for what rises and is dropped again between two starts of the body: its
/// mean over a quarter moves with where in that rise the quarter begins.
fn peak(part: &[u64]) -> u64 {
    part.iter().copied().max().unwrap_or_default()
}

/// Whether `of` the last quarter of the samples is at most a fifth above that of the second.
fn levels_off(samples: &[u64], of: fn(&[u64]) -> u64) -> bool {
    let quarter = samples.len() / 4;
    assert!(quarter > 0, "too few samples: {samples:?}");
    let early = of(&samples[quarter..2 * quarter]);
    let late = of(&samples[samples.len() - quarter..]);
    println!("second and last quarter: {early} and {late}");
    late <= early + early / 5
}

/// The script runs for eight times the time for which things are kept, while the body is stopped
/// and started again.
#[tokio::test]
#[ignore = "takes minutes, and hours with its full numbers"]
async fn a_long_run() {
    // The run lasts eight times as long as things are kept, and the body is started again every
    // two of those times. ADAM_LONG_RUN_MINUTES says how long it lasts: 240 is the row.
    let keep = match std::env::var("ADAM_LONG_RUN_MINUTES") {
        Ok(minutes) => Duration::from_secs(minutes.parse::<u64>().unwrap() * 60 / 8),
        Err(_) => Duration::from_secs(15),
    };
    let (length, between) = (keep * 8, keep * 2);
    let mut body = Body::start_keeping(keep).await;
    let (from, mut restarted) = (Instant::now(), Instant::now());
    let mut samples: [Vec<u64>; 5] = Default::default();
    let (mut number, mut after) = (0, 0);
    let mut reported = Instant::now();
    while from.elapsed() < length {
        number += 1;
        let said = format!("run printf %s {number} > /work/number");
        body.say(&format!("long{number}"), &said).await;
        body.read_on(&mut after, |data| {
            matches!(data, Data::Said(said)
                if said.say.iter().any(|say| say.answers.contains(&number)))
        })
        .await;
        let file = fs::read_to_string(body.work().join("number")).unwrap();
        assert_eq!(file, number.to_string());
        let (memory, files) = body.memory_and_files();
        let commands =
            ["outputs", "boxes", "forgotten"].map(|place| body.disk(&format!("launcher/{place}")));
        let journal = body.disk("core.db") + body.disk("core.db-wal");
        // The copies of the programs do not change, and would hide what grows.
        let disk = body.disk("") - body.disk("launcher/programs");
        let sample = [memory, files, disk, commands.iter().sum(), journal];
        for (all, one) in samples.iter_mut().zip(sample) {
            all.push(one);
        }
        if reported.elapsed() > length / 48 {
            reported = Instant::now();
            let after = from.elapsed().as_secs();
            println!(
                "-- report after {after} s and {number} commands\n{}",
                body.report()
            );
        }
        // The pace of a person or a bot.
        tokio::time::sleep(Duration::from_secs(1)).await;
        if restarted.elapsed() > between {
            body.restart().await;
            restarted = Instant::now();
        }
    }
    let names = [
        "memory",
        "open files",
        "disk",
        "kept of commands",
        "journal",
    ];
    // Each is measured before one fails.
    let mut grows = Vec::new();
    for (name, samples) in names.iter().zip(&samples) {
        println!("{name}, {} samples", samples.len());
        // The journal's write-ahead log fills up and is gone when the core stops.
        let of = if *name == "journal" { peak } else { mean };
        if !levels_off(samples, of) {
            grows.push(*name);
        }
    }
    assert!(grows.is_empty(), "grows: {grows:?}");
    body.end().await;
}
