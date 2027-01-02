//! The launcher of a body with real boxes: what it says of a plugin and of a command.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::io::{IoSlice, IoSliceMut, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adam_box::{Maker, Tools, VERB};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::{Config, Happened, Layout, Secrets, Server, Service, Tell};
use adam_sluice::Gateway;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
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
        ("answers_over_its_sockets", answers_over_its_sockets),
        (
            "ends_the_plugins_when_no_core_comes_back",
            ends_the_plugins_when_no_core_comes_back,
        ),
        (
            "goes_on_while_a_start_waits_for_its_gateway",
            goes_on_while_a_start_waits_for_its_gateway,
        ),
        (
            "holds_the_boxes_of_commands_to_the_rules_of_a_plugin_s_box",
            holds_the_boxes_of_commands_to_the_rules_of_a_plugin_s_box,
        ),
        (
            "the_program_serves_until_its_parent_is_gone",
            the_program_serves_until_its_parent_is_gone,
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
        self.launcher_with(None)
    }

    fn launcher_with(&self, gateway: Option<Rc<Gateway>>) -> Run {
        self.launcher_changed(|config| config.gateway = gateway)
    }

    fn launcher_changed(&self, change: impl FnOnce(&mut Config)) -> Run {
        let maker = Maker::new(Tools {
            bubblewrap: std::env::var_os("ADAM_BWRAP").map(PathBuf::from),
            session: std::env::vars_os().collect(),
            ..Tools::default()
        })
        .expect("a maker");
        let (sender, happened) = unbounded_channel();
        let mut config = Config {
            folder: self.path("bodies/b"),
            maker,
            gateway: None,
            secrets: Secrets::new(),
            outside: Vec::new(),
            unknown: None,
            max_boxes: 2,
            max_output: 1 << 20,
            kept_for: Duration::from_secs(60),
            core_back_within: Duration::from_secs(2),
        };
        change(&mut config);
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

/// Sends one frame, the open files with its first byte.
fn send(socket: &UnixStream, message: &impl prost::Message, files: &[BorrowedFd<'_>]) {
    let body = message.encode_to_vec();
    let length = u32::try_from(body.len()).expect("a length").to_be_bytes();
    let frame = [&length[..], &body].concat();
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !files.is_empty() {
        assert!(control.push(SendAncillaryMessage::ScmRights(files)));
    }
    let sent = sendmsg(
        socket,
        &[IoSlice::new(&frame)],
        &mut control,
        SendFlags::empty(),
    )
    .expect("sent");
    assert_eq!(sent, frame.len());
}

/// The next frame and the files that came with it.
fn receive<M: prost::Message + Default>(socket: &UnixStream) -> (M, Vec<OwnedFd>) {
    let mut files = Vec::new();
    let mut header = [0; 4];
    let mut done = 0;
    while done < header.len() {
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let got = recvmsg(
            socket,
            &mut [IoSliceMut::new(&mut header[done..])],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        )
        .expect("received");
        assert!(got.bytes > 0, "the connection ended");
        done += got.bytes;
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(came) = message {
                files.extend(came);
            }
        }
    }
    let mut body = vec![0; u32::from_be_bytes(header) as usize];
    (&*socket).read_exact(&mut body).expect("the rest");
    (M::decode(body.as_slice()).expect("a message"), files)
}

fn connect(path: &Path) -> UnixStream {
    let socket = UnixStream::connect(path).expect("connected");
    socket.set_read_timeout(Some(PATIENCE)).expect("a timeout");
    socket
}

fn closed(socket: &UnixStream) -> bool {
    matches!((&*socket).read(&mut [0; 1]), Ok(0))
}

fn ask(socket: &UnixStream, id: u64, request: wire::core_to_launcher::Request) {
    let message = wire::CoreToLauncher {
        id,
        request: Some(request),
    };
    send(socket, &message, &[]);
}

fn answer(socket: &UnixStream) -> (u64, wire::launcher_to_core::Message, Vec<OwnedFd>) {
    let (message, files): (wire::LauncherToCore, _) = receive(socket);
    (message.id, message.message.expect("a message"), files)
}

fn start_over(socket: &UnixStream, id: u64, start: wire::StartPlugin) -> [UnixStream; 2] {
    let (ordinary, other) = UnixStream::pair().expect("a pair");
    let (urgent, second) = UnixStream::pair().expect("a pair");
    let message = wire::CoreToLauncher {
        id,
        request: Some(wire::core_to_launcher::Request::StartPlugin(start)),
    };
    send(socket, &message, &[other.as_fd(), second.as_fd()]);
    [ordinary, urgent]
}

fn sandbox(socket: &UnixStream, id: u64, request: wire::sandbox_to_launcher::Request) {
    let message = wire::SandboxToLauncher {
        id,
        request: Some(request),
    };
    send(socket, &message, &[]);
}

fn told(socket: &UnixStream) -> (u64, wire::launcher_to_sandbox::Message) {
    let (message, _): (wire::LauncherToSandbox, _) = receive(socket);
    (message.id, message.message.expect("a message"))
}

fn answers_over_its_sockets() {
    let body = Body::new();
    let run = body.launcher();
    let folder = body.path("bodies/b");
    let connection = body.program("connection", "exec sleep 300");
    let server = body
        .runtime
        .block_on(async { Server::listen(&folder) })
        .expect("listens");
    let (done, stop) = tokio::sync::oneshot::channel::<()>();
    let client = std::thread::spawn(move || {
        talk(&folder, connection);
        done.send(()).expect("heard");
    });
    body.runtime
        .block_on(server.serve(run.service, run.happened, async {
            // Also when the client failed, which its thread then says.
            let _ = stop.await;
        }));
    client.join().expect("the client");
}

fn talk(folder: &Path, connection: core::Program) {
    use wire::core_to_launcher::Request;
    use wire::launcher_to_core::Message;
    use wire::launcher_to_sandbox::Message as Told;
    use wire::sandbox_to_launcher::Request as Ask;

    let core = connect(&folder.join("launcher.sock"));
    ask(&core, 1, Request::List(wire::List {}));
    let (id, listing, _) = answer(&core);
    assert_eq!(id, 1);
    assert_eq!(listing, Message::Listing(wire::Listing::default()));

    let mut start = plugin("connection", "one", connection);
    start.command_box = Some(core::Box {
        folders: vec![core::Folder {
            source: String::new(),
            target: "/work".to_owned(),
            writable: true,
        }],
        ..core::Box::default()
    });
    let _sockets = start_over(&core, 2, start);
    let (id, started, _) = answer(&core);
    assert_eq!(id, 2);
    assert!(matches!(started, Message::PluginStarted(_)), "{started:?}");

    // The lock of a unit goes with the answer.
    ask(
        &core,
        3,
        Request::CheckUnit(wire::CheckUnit {
            unit: "screen".to_owned(),
            reach: wire::Reach::ThisMachine.into(),
        }),
    );
    let (id, checked, files) = answer(&core);
    assert_eq!((id, files.len()), (3, 1), "{checked:?}");

    let door = Layout::of(folder).door().join("boxes.sock");
    let boxes = connect(&door);
    assert_eq!(memory_mark(&boxes, 5), 0);
    sandbox(&boxes, 6, Ask::KeepMark(wire::KeepMark { mark: 42 }));
    assert!(matches!(told(&boxes), (6, Told::MarkKept(_))));
    sandbox(
        &boxes,
        7,
        Ask::OpenBox(command("abcdefghijkl-1", "echo hi")),
    );
    let (id, opened) = told(&boxes);
    assert_eq!(id, 7);
    assert!(matches!(opened, Told::BoxOpened(_)), "{opened:?}");
    loop {
        let (id, event) = told(&boxes);
        assert_eq!(id, 0);
        let Told::BoxState(state) = event else {
            panic!("{event:?}");
        };
        if matches!(state.state, Some(wire::box_state::State::Ended(_))) {
            break;
        }
    }
    sandbox(
        &boxes,
        8,
        Ask::EraseBoxes(wire::EraseBoxes {
            key_prefix: "abcdefghijkl-".to_owned(),
        }),
    );
    assert!(matches!(told(&boxes), (8, Told::BoxesErased(_))));
    // Erasing a conversation loses no memory.
    assert_eq!(memory_mark(&boxes, 9), 42);

    // A connection that says what no message is has no more to say.
    (&boxes).write_all(&u32::MAX.to_be_bytes()).expect("sent");
    assert!(closed(&boxes));

    // A new connection takes the place of the one before, and what ran goes on.
    let again = connect(&folder.join("launcher.sock"));
    assert!(closed(&core));
    ask(
        &again,
        1,
        Request::EndPlugin(end("connection", "one", 5000)),
    );
    let (id, ended, _) = answer(&again);
    assert_eq!(id, 1);
    assert!(matches!(ended, Message::PluginEnded(_)), "{ended:?}");
}

/// The mark that the launcher keeps, as the sandbox learns it.
fn memory_mark(boxes: &UnixStream, id: u64) -> u64 {
    use wire::launcher_to_sandbox::Message as Told;
    use wire::sandbox_to_launcher::Request as Ask;

    sandbox(boxes, id, Ask::GetUnit(wire::GetUnit {}));
    match told(boxes) {
        (of, Told::Unit(unit)) if of == id => unit.memory_mark,
        other => panic!("{other:?}"),
    }
}

/// A sluice that never answers holds back the starts, and nothing else.
fn goes_on_while_a_start_waits_for_its_gateway() {
    use wire::core_to_launcher::Request;
    use wire::launcher_to_core::Message;
    use wire::launcher_to_sandbox::Message as Told;
    use wire::sandbox_to_launcher::Request as Ask;

    let body = Body::new();
    let program = body.program("connection", "exec sleep 300");
    // It ends when the test says so, and with it the wait for it.
    let over = body.path("over");
    let sluice = body.program(
        "sluice",
        &format!(
            "while [ ! -e {} ]; do sleep 0.05; done; exit 1",
            over.display()
        ),
    );
    let gateway = Gateway::new(adam_sluice::Config {
        program: PathBuf::from(sluice.path),
        folder: body.path("bodies/b/sluice"),
        every: None,
    })
    .expect("a gateway");
    let run = body.launcher_with(Some(Rc::new(gateway)));
    served_as(&body, run, move |folder| {
        let (core, _sockets) = start_connection(folder, &program, "one");
        let boxes = connect(&Layout::of(folder).door().join("boxes.sock"));
        sandbox(&boxes, 1, Ask::OpenBox(command("long", "exec sleep 300")));
        assert!(matches!(told(&boxes), (1, Told::BoxOpened(_))));

        let mut part = plugin("part", "two", program.clone());
        part.r#box = Some(core::Box {
            hosts: vec!["example.com".to_owned()],
            ..core::Box::default()
        });
        let _part = start_over(&core, 2, part.clone());
        // One that waits behind it.
        let mut other = part.clone();
        other.plugin = "other".to_owned();
        let _other = start_over(&core, 3, other);

        let asked = Instant::now();
        sandbox(
            &boxes,
            4,
            Ask::SignalBox(wire::SignalBox {
                name: name("long"),
                signal: 9,
                ..wire::SignalBox::default()
            }),
        );
        loop {
            if let (4, answer) = told(&boxes) {
                assert!(matches!(answer, Told::BoxState(_)), "{answer:?}");
                break;
            }
        }
        assert_eq!(listed(&core), 1);

        // Both are given up, the one that waits for its door and the one behind it.
        for (id, plugin) in [(5, "other"), (6, "part")] {
            ask(&core, id, Request::EndPlugin(end(plugin, "two", 0)));
            let (_, not, _) = answer(&core);
            let Message::PluginNotStarted(not) = not else {
                panic!("{not:?}");
            };
            assert_eq!(not.plugin, plugin);
            let (of, ended, _) = answer(&core);
            assert_eq!(of, id);
            assert!(matches!(ended, Message::PluginEnded(_)), "{ended:?}");
        }
        assert!(
            asked.elapsed() < Duration::from_secs(5),
            "{:?}",
            asked.elapsed()
        );

        fs::write(&over, "").expect("written");
        assert_eq!(listed(&core), 1);
    });
}

const HOST: &str = "api.example.com:443";

fn folder(source: &Path, target: &str, writable: bool) -> core::Box {
    core::Box {
        folders: vec![core::Folder {
            source: source.to_str().expect("a path").to_owned(),
            target: target.to_owned(),
            writable,
        }],
        ..core::Box::default()
    }
}

fn secret(name: &str, host: &str, placeholder: &str) -> core::Secret {
    core::Secret {
        name: name.to_owned(),
        hosts: vec![host.to_owned()],
        placeholder: placeholder.to_owned(),
    }
}

/// Each rule of what a box holds, broken once in the box of a plugin and once in the boxes of its
/// commands. Both are refused, for the same reason, before anything runs.
fn holds_the_boxes_of_commands_to_the_rules_of_a_plugin_s_box() {
    let body = Body::new();
    let program = body.program("connection", "exec sleep 300");
    let free = body.path("free");
    let outside = body.path("outside");
    for made in [&free, &outside] {
        fs::create_dir(made).expect("made");
    }
    let file = body.path("connection");
    let held = outside.join("the-core");
    fs::write(&held, "").expect("written");
    let run = body.launcher_changed(|config| {
        config.secrets = [("token", "value"), ("model", "key")]
            .map(|(name, value)| (name.to_owned(), zeroize::Zeroizing::new(value.into())))
            .into();
        config.outside = vec![adam_box::Program {
            of: "the core".to_owned(),
            names: vec![held.clone()],
        }];
    });
    let mut service = run.service;

    let with_secrets = |secrets: Vec<core::Secret>| core::Box {
        hosts: vec![HOST.to_owned()],
        secrets,
        ..folder(&free, "/work", false)
    };
    let token = |placeholder: &str| secret("token", HOST, placeholder);
    let cases: Vec<(&str, core::Box)> = vec![
        (
            "not an absolute path",
            folder(Path::new("free"), "/work", false),
        ),
        ("not a folder", folder(&file, "/work", false)),
        (
            "folder of the bodies",
            folder(&body.path("bodies"), "/work", false),
        ),
        (
            "may not write in the folder",
            folder(&outside, "/work", true),
        ),
        ("not a clean absolute path", folder(&free, "work", false)),
        (
            "not a clean absolute path",
            folder(&free, "/work/../etc", false),
        ),
        (
            "every box has something else",
            folder(&free, "/etc/work", false),
        ),
        (
            "every box has something else",
            folder(&free, "/run/adam/work", false),
        ),
        (
            "every box has for itself",
            folder(&free, "/home/agent", false),
        ),
        (
            "where the box has its program",
            folder(&free, &program.path, false),
        ),
        (
            "is not among the hosts",
            core::Box {
                private_hosts: vec!["10.0.0.1:80".to_owned()],
                ..with_secrets(Vec::new())
            },
        ),
        (
            "is not named in full",
            core::Box {
                hosts: vec!["*.local:80".to_owned()],
                private_hosts: vec!["*.local:80".to_owned()],
                ..folder(&free, "/work", false)
            },
        ),
        (
            "is not the name of a secret",
            with_secrets(vec![secret("A", HOST, "0123456789abcdef")]),
        ),
        (
            "was not given the secret",
            with_secrets(vec![secret("absent", HOST, "0123456789abcdef")]),
        ),
        (
            "which the box may not reach",
            with_secrets(vec![secret(
                "token",
                "other.example.com:443",
                "0123456789abcdef",
            )]),
        ),
        ("visible ASCII", with_secrets(vec![token("short")])),
        (
            "hold each other",
            with_secrets(vec![
                token("0123456789abcdef"),
                secret("model", HOST, "0123456789abcdefg"),
            ]),
        ),
        (
            "is there twice",
            with_secrets(vec![token("0123456789abcdef"), token("fedcba9876543210")]),
        ),
        (
            "this launcher has no gateway",
            with_secrets(vec![token("0123456789abcdef")]),
        ),
    ];

    let mut reason = |start: wire::StartPlugin| {
        let (ordinary, other) = UnixStream::pair().expect("a pair");
        let (urgent, second) = UnixStream::pair().expect("a pair");
        let sockets = vec![OwnedFd::from(other), OwnedFd::from(second)];
        let refused = body
            .runtime
            .block_on(service.start_plugin(start, sockets))
            .expect_err("refused");
        drop((ordinary, urgent));
        refused.to_string()
    };
    let start = || plugin("connection", "one", program.clone());
    for (expected, broken) in cases {
        let mut own = start();
        own.r#box = Some(broken.clone());
        let told = reason(own);
        assert!(told.contains(expected), "box, {expected}: {told}");

        let mut commands = start();
        commands.command_box = Some(broken);
        let told = reason(commands);
        assert!(told.contains(expected), "command_box, {expected}: {told}");
    }

    // What only a command box can break.
    let mut commands = start();
    commands.command_box = Some(core::Box {
        sockets: vec![core::LocalSocket {
            name: "desk".to_owned(),
            source: "/nowhere".to_owned(),
        }],
        ..folder(&free, "/work", false)
    });
    assert!(reason(commands).contains("get no socket of the machine"));

    // A brain has no secret in either.
    for in_commands in [false, true] {
        let mut brain = start();
        brain.key = "model".to_owned();
        let holding = Some(with_secrets(vec![token("0123456789abcdef")]));
        if in_commands {
            brain.command_box = holding;
        } else {
            brain.r#box = holding;
        }
        let told = reason(brain);
        assert!(told.contains("a brain's box has no secret"), "{told}");
    }

    // A brain's key is the secret of nothing, also not of its own commands.
    let mut commands = start();
    commands.key = "model".to_owned();
    commands.command_box = Some(with_secrets(vec![secret(
        "model",
        HOST,
        "0123456789abcdef",
    )]));
    assert!(reason(commands).contains("a brain's box has no secret"));
    assert!(service.plugins().is_empty());
}

/// Serves a launcher of the body to `client` until that returns.
fn served(body: &Body, client: impl FnOnce(&Path) + Send + 'static) {
    served_as(body, body.launcher(), client);
}

fn served_as(body: &Body, run: Run, client: impl FnOnce(&Path) + Send + 'static) {
    let folder = body.path("bodies/b");
    let server = body
        .runtime
        .block_on(async { Server::listen(&folder) })
        .expect("listens");
    let (done, stop) = tokio::sync::oneshot::channel::<()>();
    let client = std::thread::spawn(move || {
        client(&folder);
        done.send(()).expect("heard");
    });
    body.runtime
        .block_on(server.serve(run.service, run.happened, async {
            let _ = stop.await;
        }));
    client.join().expect("the client");
}

fn listed(core: &UnixStream) -> usize {
    ask(
        core,
        9,
        wire::core_to_launcher::Request::List(wire::List {}),
    );
    loop {
        match answer(core) {
            (9, wire::launcher_to_core::Message::Listing(listing), _) => {
                return listing.plugins.len();
            }
            (0, ..) => {}
            other => panic!("{other:?}"),
        }
    }
}

fn start_connection(
    folder: &Path,
    program: &core::Program,
    instance: &str,
) -> (UnixStream, [UnixStream; 2]) {
    let core = connect(&folder.join("launcher.sock"));
    let mut start = plugin("connection", instance, program.clone());
    start.command_box = Some(core::Box {
        folders: vec![core::Folder {
            source: String::new(),
            target: "/work".to_owned(),
            writable: true,
        }],
        ..core::Box::default()
    });
    let sockets = start_over(&core, 1, start);
    let (_, started, _) = answer(&core);
    assert!(
        matches!(started, wire::launcher_to_core::Message::PluginStarted(_)),
        "{started:?}"
    );
    (core, sockets)
}

fn ends_the_plugins_when_no_core_comes_back() {
    use wire::launcher_to_sandbox::Message as Told;
    use wire::sandbox_to_launcher::Request as Ask;

    // As long as `Body::launcher` says.
    let within = Duration::from_secs(2);
    let body = Body::new();
    let program = body.program("connection", "exec sleep 300");
    let first = program.clone();
    served(&body, move |folder| {
        let door = Layout::of(folder).door().join("boxes.sock");
        let (core, _sockets) = start_connection(folder, &first, "one");
        let boxes = connect(&door);
        sandbox(&boxes, 1, Ask::OpenBox(command("long", "exec sleep 300")));
        assert!(matches!(told(&boxes), (1, Told::BoxOpened(_))));

        // A core that is back in time finds its plugins, also long after.
        drop(core);
        std::thread::sleep(within / 4);
        let core = connect(&folder.join("launcher.sock"));
        std::thread::sleep(within + within / 2);
        assert_eq!(listed(&core), 1);

        drop(core);
        std::thread::sleep(within + within / 2);
        let (core, _again) = start_connection_after_end(folder, &first);
        // The command went on.
        let boxes = connect(&door);
        sandbox(&boxes, 2, Ask::ListBoxes(wire::ListBoxes {}));
        let (_, Told::BoxListing(listing)) = told(&boxes) else {
            panic!("no listing");
        };
        assert!(
            listing
                .boxes
                .iter()
                .any(|b| matches!(b.state, Some(wire::box_state::State::Running(_)))),
            "{listing:?}"
        );
        sandbox(
            &boxes,
            3,
            Ask::SignalBox(wire::SignalBox {
                name: name("long"),
                signal: 9,
                ..wire::SignalBox::default()
            }),
        );
        assert!(matches!(told(&boxes), (3, Told::BoxState(_))));
        drop(core);
    });

    // A launcher that took a plugin up and never heard from a core ends it too.
    served(&body, move |folder| {
        std::thread::sleep(within + within / 2);
        let core = connect(&folder.join("launcher.sock"));
        assert_eq!(listed(&core), 0);
    });
}

/// Starts the connection anew at a launcher that has ended the one before.
fn start_connection_after_end(
    folder: &Path,
    program: &core::Program,
) -> (UnixStream, [UnixStream; 2]) {
    let core = connect(&folder.join("launcher.sock"));
    assert_eq!(listed(&core), 0);
    drop(core);
    start_connection(folder, program, "two")
}

fn the_program_serves_until_its_parent_is_gone() {
    let body = Body::new();
    let folder = body.path("bodies/b");
    let key = body.path("key");
    fs::write(&key, "the key\n").expect("written");
    let program = env!("CARGO_BIN_EXE_adam-launcher");
    let mut launcher = std::process::Command::new("sh")
        .args([
            "-c",
            // 8 is a file that came along and was not named.
            r#"exec "$0" --dir "$1" --parent-fd 3 --key model=4 3<&0 4<"$2" 8<"$2""#,
        ])
        .args([Path::new(program), &folder, &key])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("started");
    let socket = folder.join("launcher.sock");
    let until = Instant::now() + PATIENCE;
    while UnixStream::connect(&socket).is_err() {
        assert!(Instant::now() < until, "it does not listen");
        std::thread::sleep(Duration::from_millis(20));
    }
    let core = connect(&socket);
    let mut start = plugin(
        "brain",
        "one",
        body.program("brain", "ls /proc/self/fd; exec sleep 300"),
    );
    start.key = "model".to_owned();
    let _sockets = start_over(&core, 4, start);
    let (id, started, _) = answer(&core);
    assert!(
        matches!(started, wire::launcher_to_core::Message::PluginStarted(_)),
        "{id} {started:?}"
    );
    // What the core sent, what the launcher was started with and what it opened itself: a plugin has
    // its seven and no other. The last is the one that lists them.
    let log = Layout::of(&folder).logs().join("brain.log");
    while fs::read_to_string(&log).unwrap_or_default().lines().count() < 8 {
        assert!(Instant::now() < until, "nothing is listed");
        std::thread::sleep(Duration::from_millis(20));
    }
    let listed = fs::read_to_string(&log).expect("the log");
    assert_eq!(listed, "0\n1\n2\n3\n4\n5\n6\n7\n");
    drop(launcher.stdin.take());
    let status = launcher.wait().expect("ended");
    assert!(status.success(), "{status}");

    // What runs goes on, and the next launcher has it.
    let run = body.launcher();
    assert_eq!(run.service.plugins().len(), 1);
    let mut run = run;
    run.service.end_plugin(&end("brain", "one", 0));
    assert_eq!(body.ended(&mut run), core::process_end::How::Signal(9));

    for wrong in [&["--max-boxes", "1"][..], &["--dir", "/nowhere"]] {
        let refused = std::process::Command::new(program)
            .args(wrong)
            .stderr(std::process::Stdio::null())
            .status()
            .expect("ran");
        assert!(!refused.success(), "{wrong:?}");
    }
    assert!(!Path::new("/nowhere").exists());
}
