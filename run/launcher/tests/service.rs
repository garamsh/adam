//! The launcher of a body with real boxes: what it says of a plugin and of a command.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use adam_box::{Maker, Tools, VERB};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{Config, Happened, Secrets, Service, Tell};
use sha2::{Digest as _, Sha256};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

const PATIENCE: Duration = Duration::from_secs(30);

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == VERB) {
        std::process::exit(adam_box::supervise());
    }
    let tests: &[(&str, fn())] = &[
        (
            "says_that_a_plugin_runs_and_how_it_ended",
            says_that_a_plugin_runs_and_how_it_ended,
        ),
        (
            "a_launcher_that_comes_anew_takes_up_what_runs",
            a_launcher_that_comes_anew_takes_up_what_runs,
        ),
        (
            "opens_commands_and_tells_their_end",
            opens_commands_and_tells_their_end,
        ),
        (
            "stops_forgets_and_erases_boxes",
            stops_forgets_and_erases_boxes,
        ),
    ];
    let words: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let chosen = tests
        .iter()
        .filter(|(name, _)| words.is_empty() || words.iter().any(|w| name.contains(*w)));
    if args.iter().any(|arg| arg == "--list") {
        for (name, _) in chosen {
            println!("{name}: test");
        }
        return;
    }
    for (name, test) in chosen {
        test();
        println!("test {name} ... ok");
    }
}

struct Body {
    folder: tempfile::TempDir,
    runtime: tokio::runtime::Runtime,
}

struct Run {
    service: Service,
    happened: UnboundedReceiver<Happened>,
    said: Vec<Tell>,
}

impl Body {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder.path().join("bodies/b"))
            .expect("made");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime");
        Self { folder, runtime }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn launcher(&self) -> Run {
        let maker = Maker::new(Tools {
            bubblewrap: std::env::var_os("ADAM_BWRAP").map(PathBuf::from),
            session: std::env::vars_os().collect(),
            ..Tools::default()
        })
        .expect("a maker");
        let (sender, happened) = unbounded_channel();
        let config = Config {
            folder: self.path("bodies/b"),
            maker,
            gateway: None,
            secrets: Secrets::new(),
            outside: Ok(Vec::new()),
            max_boxes: 2,
            max_output: 1 << 20,
            kept_for: Duration::from_secs(60),
        };
        let service = self
            .runtime
            .block_on(Service::open(config, sender))
            .expect("the launcher");
        Run {
            service,
            happened,
            said: Vec::new(),
        }
    }

    /// A program that is a script of the shell.
    fn program(&self, name: &str, script: &str) -> core::Program {
        let path = self.path(name);
        let content = format!("#!/bin/sh\n{script}\n");
        fs::write(&path, &content).expect("written");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("runnable");
        core::Program {
            path: path.to_str().expect("a path").to_owned(),
            digest: Sha256::digest(content.as_bytes()).to_vec().into(),
            arguments: Vec::new(),
        }
    }

    /// Acts on what happens until what was said has what `wanted` finds.
    fn until<T>(&self, run: &mut Run, what: &str, wanted: impl Fn(&Tell) -> Option<T>) -> T {
        let end = Instant::now() + PATIENCE;
        loop {
            run.said.extend(run.service.tells());
            if let Some(at) = run.said.iter().position(|t| wanted(t).is_some())
                && let Some(found) = wanted(&run.said.remove(at))
            {
                return found;
            }
            let now = Instant::now();
            assert!(now < end, "no {what}: {:?}", run.said);
            let wake = run.service.next_due().map_or(end, |due| due.min(end));
            let next = self.runtime.block_on(async {
                tokio::time::timeout(wake.saturating_duration_since(now), run.happened.recv()).await
            });
            match next {
                Ok(Some(happened)) => run.service.on(happened),
                Ok(None) => panic!("nobody watches"),
                Err(_) => run.service.due(Instant::now()),
            }
        }
    }

    fn start(&self, run: &mut Run, start: wire::StartPlugin) -> Vec<UnixStream> {
        let (ordinary, other) = UnixStream::pair().expect("a pair");
        let (urgent, second) = UnixStream::pair().expect("a pair");
        self.runtime
            .block_on(
                run.service
                    .start_plugin(start, vec![OwnedFd::from(other), OwnedFd::from(second)]),
            )
            .expect("started");
        vec![ordinary, urgent]
    }

    fn started(&self, run: &mut Run) {
        self.until(run, "start", |t| {
            matches!(t, Tell::Started(_)).then_some(())
        });
    }

    fn ended(&self, run: &mut Run) -> core::process_end::How {
        self.until(run, "end", |t| match t {
            Tell::Ended(e) => e.end.and_then(|e| e.how),
            _ => None,
        })
    }
}

fn plugin(name: &str, instance: &str, program: core::Program) -> wire::StartPlugin {
    wire::StartPlugin {
        plugin: name.to_owned(),
        instance: instance.to_owned(),
        program: Some(program),
        ..wire::StartPlugin::default()
    }
}

fn end(name: &str, instance: &str, grace_ms: u32) -> wire::EndPlugin {
    wire::EndPlugin {
        plugin: name.to_owned(),
        instance: instance.to_owned(),
        grace_ms,
    }
}

fn says_that_a_plugin_runs_and_how_it_ended() {
    use core::process_end::How;
    let body = Body::new();
    let mut run = body.launcher();

    let short = body.program("short", "exit 7");
    let _sockets = body.start(&mut run, plugin("short", "one", short.clone()));
    body.started(&mut run);
    assert_eq!(body.ended(&mut run), How::ExitStatus(7));

    let again = body
        .runtime
        .block_on(
            run.service
                .start_plugin(plugin("short", "one", short), vec![null(), null()]),
        )
        .map(drop)
        .expect_err("the name was used");
    assert_eq!(again.to_string(), "short was started as one before");

    let long = body.program("long", "exec sleep 300");
    let _sockets = body.start(&mut run, plugin("long", "one", long));
    body.started(&mut run);
    assert_eq!(run.service.plugins().len(), 1);
    run.service.end_plugin(&end("long", "one", 5000));
    assert_eq!(body.ended(&mut run), How::Signal(15));
    assert!(run.service.plugins().is_empty());

    // One that ended is answered from what was kept of it, and one that never was is lost.
    run.service.end_plugin(&end("short", "one", 0));
    assert_eq!(body.ended(&mut run), How::ExitStatus(7));
    run.service.end_plugin(&end("long", "../x", 0));
    assert_eq!(body.ended(&mut run), How::Lost(core::Lost {}));
}

fn a_launcher_that_comes_anew_takes_up_what_runs() {
    let body = Body::new();
    let mut run = body.launcher();
    let long = body.program("long", "exec sleep 300");
    let _sockets = body.start(&mut run, plugin("long", "one", long));
    body.started(&mut run);
    drop(run);

    let mut run = body.launcher();
    assert_eq!(run.service.plugins().len(), 1);
    run.service.end_plugin(&end("long", "one", 0));
    assert_eq!(body.ended(&mut run), core::process_end::How::Signal(9));
}

fn null() -> OwnedFd {
    fs::File::open("/dev/null").expect("/dev/null").into()
}

fn name(key: &str) -> Option<wire::BoxName> {
    Some(wire::BoxName {
        repeat_key: key.to_owned(),
        sending: 1,
    })
}

fn command(key: &str, script: &str) -> wire::OpenBox {
    wire::OpenBox {
        name: name(key),
        command: ["sh", "-c", script].map(str::to_owned).into(),
        start_within: Some(prost_types::Duration {
            seconds: 20,
            nanos: 0,
        }),
        max_output_bytes: 4096,
        ..wire::OpenBox::default()
    }
}

/// A connection that may open boxes, which write in a folder of their own.
fn connection(body: &Body, run: &mut Run) -> Vec<UnixStream> {
    let connection = body.program("connection", "exec sleep 300");
    let mut start = plugin("connection", "one", connection);
    start.command_box = Some(core::Box {
        folders: vec![core::Folder {
            source: String::new(),
            target: "/work".to_owned(),
            writable: true,
        }],
        ..core::Box::default()
    });
    let sockets = body.start(run, start);
    body.started(run);
    sockets
}

fn state_of(body: &Body, run: &mut Run, key: &str) -> wire::box_state::State {
    body.until(run, "end of the box", |t| match t {
        Tell::Box(b) if b.name.as_ref().is_some_and(|n| n.repeat_key == key) => b
            .state
            .clone()
            .filter(|s| !matches!(s, wire::box_state::State::Running(_))),
        _ => None,
    })
}

fn output(body: &Body, path: &str) -> String {
    let file = Path::new(path).file_name().expect("a file");
    fs::read_to_string(body.path("bodies/b/launcher/outputs").join(file)).expect("the output")
}

fn opens_commands_and_tells_their_end() {
    use wire::box_state::State;
    let body = Body::new();
    let mut run = body.launcher();
    let none = run
        .service
        .open_box(&command("early", "true"))
        .expect_err("no connection");
    assert_eq!(none.to_string(), "no plugin may open boxes");
    let _sockets = connection(&body, &mut run);

    let path = run
        .service
        .open_box(&command("say", "echo hi; pwd; exit 3"))
        .expect("opened");
    let State::Ended(end) = state_of(&body, &mut run, "say") else {
        panic!("did not run");
    };
    assert_eq!(end.how, Some(core::process_end::How::ExitStatus(3)));
    assert_eq!(output(&body, &path), "hi\n/work\n");

    let used = run
        .service
        .open_box(&command("say", "true"))
        .expect_err("used");
    assert!(
        matches!(
            used,
            adam_launcher::ServiceError::Commands(adam_launcher::CommandError::Exists)
        ),
        "{used}"
    );

    for key in ["one", "two"] {
        run.service
            .open_box(&command(key, "exec sleep 300"))
            .expect("opened");
    }
    let full = run
        .service
        .open_box(&command("three", "true"))
        .expect_err("too many");
    assert_eq!(
        full.to_string(),
        "2 commands run already, and no more may at the same time"
    );
    // The name was not used.
    assert!(run.service.boxes().expect("the boxes").len() == 3);
    for key in ["one", "two"] {
        // One that does not run yet takes no signal.
        body.until(&mut run, "start of the box", |t| match t {
            Tell::Box(b) if b.name.as_ref().is_some_and(|n| n.repeat_key == key) => {
                matches!(b.state, Some(State::Running(_))).then_some(())
            }
            _ => None,
        });
        run.service
            .signal_box(&wire::SignalBox {
                name: name(key),
                signal: 9,
                ..wire::SignalBox::default()
            })
            .expect("signalled");
        assert!(matches!(state_of(&body, &mut run, key), State::Ended(_)));
    }
}

fn stops_forgets_and_erases_boxes() {
    use wire::box_state::State;
    let body = Body::new();
    let mut run = body.launcher();
    let _sockets = connection(&body, &mut run);

    let stopped = run
        .service
        .signal_box(&wire::SignalBox {
            name: name("never"),
            signal: 15,
            why: "a person said so".to_owned(),
            ..wire::SignalBox::default()
        })
        .expect("stopped");
    let Some(State::NotStarted(not)) = stopped.state else {
        panic!("{stopped:?}");
    };
    assert_eq!(
        not.reason,
        "it was stopped before it started: a person said so"
    );
    assert!(run.service.open_box(&command("never", "true")).is_err());

    run.service
        .open_box(&command("done", "true"))
        .expect("opened");
    state_of(&body, &mut run, "done");
    run.service.forget_box("done").expect("forgotten");
    assert!(run.service.open_box(&command("done", "true")).is_err());
    let looked = run
        .service
        .look_at_box(name("done").as_ref())
        .expect("looked");
    assert!(matches!(looked.state, Some(State::Ended(_))), "{looked:?}");

    let key = "abcdefghijkl-1";
    let path = run
        .service
        .open_box(&command(key, "echo kept; exec sleep 300"))
        .expect("opened");
    run.service.erase_boxes("abcdefghijkl-").expect("erasing");
    let result = body.until(&mut run, "erasure", |t| match t {
        Tell::Erased(_, result) => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    let file = Path::new(&path).file_name().expect("a file");
    assert!(!body.path("bodies/b/launcher/outputs").join(file).exists());
    assert!(run.service.open_box(&command(key, "true")).is_err());
}
