//! The rows of docs/architecture/failure.md, "What has to pass", that run on one PC with the PC
//! sandbox. Each test is one row.
//!
//! They are ignored by `cargo test` while the programs of a body are not in the repository; `run.sh`
//! runs them. One that lacks something fails and names it.

mod common;

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::core::v1alpha1::Outcome;
use adam_stability::body::Body;
use adam_stability::fake::{ApiFailure, FakeModel};
use adam_stability::fault::Fault;
use adam_stability::needs::Missing;
use adam_stability::script::{NUMBERS_FILE, Task};
use adam_stability::stop::{self, Program, SUPERVISOR_POINT};
use adam_stability::{measure, stage, times};
use rustix::process::Pid;

use common::{
    SETTLE, Target, Test, give_script, hit, judged, processes, random, seed, start, until,
};

const TARGETS: [Target; 5] = [
    Target::Brain,
    Target::Core,
    Target::Launcher,
    Target::Sandbox,
    Target::WholeBody,
];

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// Runs the script once and kills `target` at random moments, at most `kills` times.
async fn killed_run(
    target: Target,
    kills: u32,
    seed: &mut u64,
) -> Result<(Body, FakeModel, u32), adam_stability::Error> {
    let (mut body, model) = start()?;
    give_script(&body).await?;
    let mut done = 0;
    while done < kills && !body.status().await.is_ok_and(|status| status.idle) {
        tokio::time::sleep(Duration::from_millis(100 + random(seed, 3000))).await;
        if hit(&mut body, target, Fault::Kill)? {
            done += 1;
        }
    }
    Ok((body, model, done))
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn restart_no_loss() -> Test {
    let mut seed = seed();
    for target in TARGETS {
        let mut left = times(3, 300);
        while left > 0 {
            let (body, _model, done) = killed_run(target, left, &mut seed).await?;
            assert_eq!(judged(&body).await?, [], "after {done} kills of {target:?}");
            assert!(done > 0, "no kill of {target:?} fell into the run");
            left -= done;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn restart_at_each_write() -> Test {
    let mut missing = stage().err().map_or_else(Vec::new, |one| one.0);
    let mut points = Vec::new();
    for program in [Program::Core, Program::Launcher, Program::Brain] {
        match program.points(root()) {
            Ok(names) => points.extend(names.into_iter().map(|name| (program, name))),
            Err(one) => missing.extend(one.0),
        }
    }
    if !missing.is_empty() {
        return Err(Missing(missing).into());
    }
    // The connection has no writes of its own beside the launcher's and its supervisor's.
    for (program, point) in points {
        let (mut body, _model) = start()?;
        let target = match program {
            Program::Core => Target::Core,
            Program::Launcher => Target::Launcher,
            Program::Brain => Target::Brain,
        };
        if point.starts_with(SUPERVISOR_POINT) {
            stop::arm(&body.folder(), "supervisor", &point, 1)?;
            give_script(&body).await?;
            until(&format!("a supervisor at {point}"), SETTLE, || {
                Ok(!stop::held_supervisors(&body.folder()).is_empty())
            })
            .await?;
            stop::disarm(&body.folder(), "supervisor")?;
            // The launcher and every box end, the held supervisor with them.
            let mut all = processes(&body, Target::Launcher)?;
            for launcher in all.clone() {
                all.extend(adam_stability::fault::below(launcher, None)?);
            }
            for pid in all {
                adam_stability::fault::put(Fault::Kill, pid)?;
            }
        } else {
            let name = program.names()[0];
            stop::arm(&body.folder(), name, &point, 1)?;
            // Started anew, so that the points of its start are passed with the file there.
            hit(&mut body, target, Fault::Kill)?;
            give_script(&body).await?;
            until(&format!("a stop at {point}"), SETTLE, || {
                Ok(!stopped(&body, target)?.is_empty())
            })
            .await?;
            stop::disarm(&body.folder(), name)?;
            for pid in stopped(&body, target)? {
                adam_stability::fault::put(Fault::Kill, pid)?;
            }
        }
        assert_eq!(judged(&body).await?, [], "after a stop at {point}");
    }
    Ok(())
}

/// The processes of the target that stopped themselves.
fn stopped(body: &Body, target: Target) -> Result<Vec<Pid>, adam_stability::Error> {
    let mut found = processes(body, target)?;
    found.retain(|pid| stop::is_stopped(pid.as_raw_nonzero().get()));
    Ok(found)
}

/// Holds the supervisor of the first command at the point before its start mark.
async fn held_before_start() -> Result<(Body, FakeModel), adam_stability::Error> {
    let mut missing = stage().err().map_or_else(Vec::new, |one| one.0);
    let names = Program::Launcher.points(root()).unwrap_or_else(|one| {
        missing.extend(one.0);
        Vec::new()
    });
    if !missing.is_empty() {
        return Err(Missing(missing).into());
    }
    let point = names
        .into_iter()
        .find(|name| {
            name.starts_with(SUPERVISOR_POINT)
                && name.contains("start")
                && name.ends_with(".before")
        })
        .ok_or_else(|| Missing(vec!["a stop point before the start mark".to_owned()]))?;
    let (body, model) = start()?;
    stop::arm(&body.folder(), "supervisor", &point, 1)?;
    body.say(&Task { number: 1 }).await?;
    until("the supervisor is held", Duration::from_secs(60), || {
        Ok(!stop::held_supervisors(&body.folder()).is_empty())
    })
    .await?;
    stop::disarm(&body.folder(), "supervisor")?;
    Ok((body, model))
}

fn numbers(body: &Body) -> String {
    fs::read_to_string(body.work().join(NUMBERS_FILE)).unwrap_or_default()
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_cancel_before_the_start() -> Test {
    let (mut body, _model) = held_before_start().await?;

    for pid in processes(&body, Target::Brain)? {
        adam_stability::fault::put(Fault::Kill, pid)?;
    }
    let cancel = contract::CancelRequest {
        key: "cancel-1".to_owned(),
        ..contract::CancelRequest::default()
    };
    body.client().await?.cancel(cancel).await?;
    hit(&mut body, Target::Launcher, Fault::Kill)?;
    body.idle(Duration::from_secs(60)).await?;

    assert_eq!(numbers(&body), "", "the cancelled command ran");
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_slow_start() -> Test {
    let (mut body, _model) = held_before_start().await?;

    // The core asks the connection that was started anew for its open actions.
    hit(&mut body, Target::Sandbox, Fault::Kill)?;
    tokio::time::sleep(Duration::from_secs(20)).await;
    for marks in stop::held_supervisors(&body.folder()) {
        stop::release(&marks)?;
    }
    body.idle(SETTLE).await?;

    assert_eq!(numbers(&body), "1\n", "the command runs once");
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn no_action_twice() -> Test {
    let (body, model) = start()?;
    give_script(&body).await?;
    assert_eq!(judged(&body).await?, [], "without a kill");
    let reference = model.requests().to_vec();
    let mut seed = seed();

    for target in TARGETS {
        let (body, model, _) = killed_run(target, times(1, 20), &mut seed).await?;
        assert_eq!(judged(&body).await?, [], "kills of {target:?}");
        let events = body.events().await?;
        let uncertain = events.data().any(|data| {
            matches!(data, Data::ActionEnded(ended)
                if ended.end.as_ref().is_some_and(|end| end.outcome() == Outcome::Uncertain))
        });
        if !uncertain {
            assert_eq!(model.requests(), reference, "kills of {target:?}");
        }
        // Each `uncertain` end was told to the brain: the model's requests name it.
        assert!(!uncertain || model.requests().iter().any(|one| one.contains("uncertain")));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_plugin_hangs() -> Test {
    let (mut body, _model) = start()?;
    give_script(&body).await?;
    for target in [Target::Brain, Target::Sandbox] {
        for _ in 0..times(1, 20) {
            let hung = processes(&body, target)?;
            assert!(!hung.is_empty(), "{target:?} does not run");
            hit(&mut body, target, Fault::Stop)?;

            let gone = until("the hung plugin is ended", Duration::from_secs(10), || {
                let now = processes(&body, target)?;
                Ok(hung.iter().all(|pid| !now.contains(pid)))
            })
            .await?;
            println!("{target:?} was ended after {gone:?}");
            until("it is started again", Duration::from_secs(30), || {
                Ok(!processes(&body, target)?.is_empty())
            })
            .await?;
        }
    }
    assert_eq!(judged(&body).await?, []);
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_core_hangs() -> Test {
    let (mut body, _model) = start()?;
    give_script(&body).await?;
    for _ in 0..times(1, 20) {
        let hung = processes(&body, Target::Core)?;
        assert!(!hung.is_empty(), "the core does not run");
        hit(&mut body, Target::Core, Fault::Stop)?;

        until(
            "the hung core is started again",
            Duration::from_secs(30),
            || {
                let now = processes(&body, Target::Core)?;
                Ok(!now.is_empty() && hung.iter().all(|pid| !now.contains(pid)))
            },
        )
        .await?;
    }
    assert_eq!(judged(&body).await?, []);
    Ok(())
}

/// Whether a command of the task holds its lock no longer, which says that its group is gone.
fn lock_is_free(body: &Body, task: &Task) -> Result<bool, adam_stability::Error> {
    Ok(Command::new("flock")
        .args(["-n", &task.lock_file(), "true"])
        .current_dir(body.work())
        .status()?
        .success())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn halt() -> Test {
    // The tasks whose command outlasts `run`, so that the halt falls during one.
    let long: Vec<Task> = Task::all().filter(Task::outlasts_run).collect();
    let (mut body, _model) = start()?;
    for round in 0..times(2, 100) {
        let task = &long[round % long.len()];
        body.say(task).await?;
        until("the command runs", Duration::from_secs(60), || {
            Ok(!lock_is_free(&body, task)?)
        })
        .await?;
        for number in 0..1000 {
            let text = contract::SayRequest {
                key: format!("queued-{round}-{number}"),
                source: "person".to_owned(),
                heard: Some(adam_contract::text::v1alpha1::Heard {
                    text: "wait".to_owned(),
                    ..Default::default()
                }),
                ..Default::default()
            };
            body.client().await?.say(text).await?;
        }

        let halted = Instant::now();
        let number = body
            .client()
            .await?
            .halt(contract::HaltRequest::default())
            .await?
            .into_inner()
            .number;
        until(
            "the command's group is signalled",
            Duration::from_secs(1),
            || lock_is_free(&body, task),
        )
        .await?;
        println!("round {round}: signalled within {:?}", halted.elapsed());
        if round % 2 == 1 {
            hit(&mut body, Target::Core, Fault::Kill)?;
        }
        let sent = body.events().await?.sent().len();
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(
            body.events().await?.sent().len(),
            sent,
            "started while halted"
        );

        let resume = contract::ResumeRequest { number };
        body.client().await?.resume(resume).await?;
        body.idle(SETTLE).await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_models_api_fails() -> Test {
    let failures = [
        ApiFailure::Status(429),
        ApiFailure::Status(500),
        ApiFailure::Status(529),
        ApiFailure::CutStream,
        ApiFailure::Silence,
    ];
    let (body, mut model) = start()?;
    for (place, failure) in failures.into_iter().enumerate() {
        let task = Task {
            number: place as u32 + 1,
        };
        model.fail(Some(failure));
        let before = body.events().await?.sent().len();
        body.say(&task).await?;
        tokio::time::sleep(times(Duration::from_secs(5), Duration::from_secs(60))).await;
        assert_eq!(
            body.events().await?.sent().len(),
            before,
            "an action was sent while the API gave {failure:?}"
        );

        model.fail(None);
        body.idle(SETTLE).await?;
        assert!(
            numbers(&body)
                .lines()
                .any(|line| line == task.number.to_string())
        );
    }
    Ok(())
}

/// What runs the body with a disk of 64 MiB at `folder`, which no right of root is needed for.
fn small_disk(folder: &Path) -> Vec<String> {
    let folder = folder.display().to_string();
    [
        "bwrap",
        "--dev-bind",
        "/",
        "/",
        "--size",
        "67108864",
        "--tmpfs",
    ]
    .map(str::to_owned)
    .into_iter()
    .chain([folder, "--".to_owned()])
    .collect()
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn the_disk_is_full() -> Test {
    let (programs, model) = stage()?;
    if Command::new("bwrap").arg("--version").output().is_err() {
        return Err(Missing(vec!["bwrap, for a disk that can be filled".to_owned()]).into());
    }
    let disk = std::env::temp_dir().join(format!("adam-disk-{}", std::process::id()));
    fs::create_dir_all(&disk)?;
    let body = Body::start_on(&programs, &model, &small_disk(&disk), &disk)?;
    let filler = body.seen(&disk.join("filler"))?;
    body.say(&Task { number: 1 }).await?;
    body.say(&Task { number: 10 }).await?;

    let zeros = vec![0; 1 << 20];
    let mut file = fs::File::create(&filler)?;
    while std::io::Write::write_all(&mut file, &zeros).is_ok() {}
    assert!(
        body.say(&Task { number: 2 }).await.is_err(),
        "new input was taken"
    );
    let halt = contract::HaltRequest::default();
    let number = body.client().await?.halt(halt).await?.into_inner().number;
    let resume = contract::ResumeRequest { number };
    body.client().await?.resume(resume).await?;

    fs::remove_file(&filler)?;
    body.say(&Task { number: 2 }).await?;
    body.idle(SETTLE).await?;
    for one in ["1", "10", "2"] {
        assert!(
            numbers(&body).lines().any(|line| line == one),
            "{one} is lost"
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "needs the programs of a body; run.sh runs it"]
async fn a_long_run() -> Test {
    let length = times(Duration::from_secs(120), Duration::from_secs(72 * 3600));
    let between_restarts = times(Duration::from_secs(30), Duration::from_secs(3600));
    let (mut body, _model) = start()?;
    let from = Instant::now();
    let mut restarted = Instant::now();
    let (mut memory, mut files, mut disk) = (Vec::new(), Vec::new(), Vec::new());
    let tasks: Vec<Task> = Task::all().collect();
    let mut given = 0;
    while from.elapsed() < length {
        // The script over and over; a key that was used is the same input, so each gets its own.
        body.say(&tasks[given % tasks.len()]).await?;
        given += 1;
        body.idle(SETTLE).await?;
        let (mut kib, mut open) = (0, 0);
        for pid in processes(&body, Target::WholeBody)? {
            let one = measure::process(pid.as_raw_nonzero().get())?;
            kib += one.0;
            open += one.1;
        }
        memory.push(kib);
        files.push(open);
        disk.push(measure::disk(&body.folder()));
        if restarted.elapsed() > between_restarts {
            body.restart()?;
            restarted = Instant::now();
        }
    }
    assert!(measure::levels_off(&memory), "memory: {memory:?}");
    assert!(measure::levels_off(&files), "open files: {files:?}");
    assert!(measure::levels_off(&disk), "disk: {disk:?}");

    let all = processes(&body, Target::WholeBody)?;
    drop(body);
    tokio::time::sleep(Duration::from_secs(10)).await;
    let left: Vec<_> = all
        .iter()
        .filter(|pid| Path::new(&format!("/proc/{}", pid.as_raw_nonzero())).exists())
        .collect();
    assert!(left.is_empty(), "left over: {left:?}");
    Ok(())
}
