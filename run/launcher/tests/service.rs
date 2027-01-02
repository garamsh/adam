//! The launcher of a body with real boxes: what it says of a plugin and of a command.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::io::{IoSlice, IoSliceMut, Read as _, Seek as _, Write as _};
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
    // A core in a process of its own, which connects and stays.
    if let [verb, socket] = args.as_slice()
        && verb == "core"
    {
        let _core = UnixStream::connect(socket).expect("connected");
        std::thread::sleep(PATIENCE);
        return;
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
        (
            "erases_and_leaves_the_names_free",
            erases_and_leaves_the_names_free,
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
        (
            "refuses_a_second_launcher_and_a_body_that_others_open",
            refuses_a_second_launcher_and_a_body_that_others_open,
        ),
        (
            "waits_for_the_lock_of_the_one_before",
            waits_for_the_lock_of_the_one_before,
        ),
        (
            "looks_at_a_folder_anew_at_each_command",
            looks_at_a_folder_anew_at_each_command,
        ),
        (
            "starts_no_command_while_too_much_output_is_kept",
            starts_no_command_while_too_much_output_is_kept,
        ),
        (
            "takes_up_what_a_crash_or_a_disk_spoiled",
            takes_up_what_a_crash_or_a_disk_spoiled,
        ),
        (
            "ends_a_box_whose_supervisor_hangs",
            ends_a_box_whose_supervisor_hangs,
        ),
        (
            "keeps_the_log_of_a_plugin_within_its_limit",
            keeps_the_log_of_a_plugin_within_its_limit,
        ),
        (
            "ends_a_plugin_whose_socket_was_made_anew",
            ends_a_plugin_whose_socket_was_made_anew,
        ),
        (
            "keeps_no_unit_out_for_a_brain_that_did_not_start",
            keeps_no_unit_out_for_a_brain_that_did_not_start,
        ),
        (
            "gives_no_box_what_another_one_writes_in",
            gives_no_box_what_another_one_writes_in,
        ),
        (
            "a_box_reaches_only_what_is_its_own",
            a_box_reaches_only_what_is_its_own,
        ),
        (
            "gives_each_box_the_limits_of_its_rules",
            gives_each_box_the_limits_of_its_rules,
        ),
        (
            "the_program_keeps_itself_to_itself",
            the_program_keeps_itself_to_itself,
        ),
        (
            "what_runs_outlives_the_program_s_end",
            what_runs_outlives_the_program_s_end,
        ),
        (
            "the_program_gives_the_core_its_weight",
            the_program_gives_the_core_its_weight,
        ),
        (
            "no_command_replaces_the_program_of_the_launcher",
            no_command_replaces_the_program_of_the_launcher,
        ),
        (
            "answers_a_start_before_it_tells_what_followed",
            answers_a_start_before_it_tells_what_followed,
        ),
        ("keeps_no_lock_of_a_unit", keeps_no_lock_of_a_unit),
        (
            "lists_no_plugin_that_never_ran",
            lists_no_plugin_that_never_ran,
        ),
        (
            "no_command_replaces_the_program_of_the_command_line",
            no_command_replaces_the_program_of_the_command_line,
        ),
        (
            "a_box_s_way_out_is_its_body_s_sluice_and_has_no_secret",
            a_box_s_way_out_is_its_body_s_sluice_and_has_no_secret,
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

fn runs(body: &Body, run: &mut Run, key: &str) {
    body.until(run, "running box", |t| match t {
        Tell::Box(b) if b.name.as_ref().is_some_and(|n| n.repeat_key == key) => {
            matches!(b.state, Some(wire::box_state::State::Running(_))).then_some(())
        }
        _ => None,
    });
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
    run.service
        .erase_boxes("abcdefghijkl-", false)
        .expect("erasing");
    let result = body.until(&mut run, "erasure", |t| match t {
        Tell::Erased(_, result) => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    let file = Path::new(&path).file_name().expect("a file");
    assert!(!body.path("bodies/b/launcher/outputs").join(file).exists());
    assert!(run.service.open_box(&command(key, "true")).is_err());
}

/// An erasing under which the names stay free: a start that was on its way ends with it, none
/// opens while it goes on, and what opens after it is new.
fn erases_and_leaves_the_names_free() {
    let body = Body::new();
    let mut run = body.launcher();
    let _sockets = connection(&body, &mut run);

    let key = "abcdefghijkl-1";
    let ran = body.path("ran");
    let script = format!("echo on >>{}; exec sleep 300", ran.display());
    // Asked for, and perhaps not started yet.
    run.service
        .open_box(&command(key, &script))
        .expect("opened");
    run.service
        .erase_boxes("abcdefghijkl-", true)
        .expect("erasing");
    let late = command("abcdefghijkl-2", "true");
    assert!(run.service.open_box(&late).is_err(), "while it is erased");
    let result = body.until(&mut run, "erasure", |t| match t {
        Tell::Erased(_, result) => Some(result.clone()),
        _ => None,
    });
    assert_eq!(result, Ok(()));
    let said = std::fs::read_to_string(&ran).unwrap_or_default();

    run.service
        .open_box(&late)
        .expect("a later command of the conversation");
    let state = state_of(&body, &mut run, "abcdefghijkl-2");
    assert!(
        matches!(state, wire::box_state::State::Ended(_)),
        "{state:?}"
    );
    assert_eq!(
        std::fs::read_to_string(&ran).unwrap_or_default(),
        said,
        "the command from before ran again"
    );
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
            ..wire::EraseBoxes::default()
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

fn config_of(body: &Body) -> Config {
    Config {
        folder: body.path("bodies/b"),
        maker: Maker::new(Tools {
            bubblewrap: std::env::var_os("ADAM_BWRAP").map(PathBuf::from),
            session: std::env::vars_os().collect(),
            ..Tools::default()
        })
        .expect("a maker"),
        gateway: None,
        secrets: Secrets::new(),
        outside: Vec::new(),
        unknown: None,
        max_boxes: 2,
        max_output: 1 << 20,
        kept_for: Duration::from_secs(60),
        core_back_within: Duration::from_secs(2),
    }
}

fn not_opened(body: &Body) -> String {
    let (sender, _happened) = unbounded_channel();
    body.runtime
        .block_on(Service::open(config_of(body), sender))
        .map(drop)
        .expect_err("refused")
        .to_string()
}

fn refuses_a_second_launcher_and_a_body_that_others_open() {
    let body = Body::new();
    let first = body.launcher();
    assert!(not_opened(&body).contains("another launcher runs"));
    drop(first);
    let folder = body.path("bodies/b");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o750)).expect("opened");
    assert!(not_opened(&body).contains("its owner alone opens"));
}

fn waits_for_the_lock_of_the_one_before() {
    let body = Body::new();
    drop(body.launcher());
    // As a process holds it that was to become a program when its launcher ended.
    let lock = Layout::of(body.path("bodies/b")).launcher().join("lock");
    let held = fs::File::options()
        .read(true)
        .write(true)
        .open(lock)
        .expect("the lock");
    held.lock().expect("held");
    let let_go = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        held.unlock().expect("let go");
    });
    drop(body.launcher());
    let_go.join().expect("let go");
}

/// Opens a command and returns its last state.
fn ran(body: &Body, run: &mut Run, key: &str, script: &str) -> wire::box_state::State {
    run.service.open_box(&command(key, script)).expect("opened");
    state_of(body, run, key)
}

fn looks_at_a_folder_anew_at_each_command() {
    let body = Body::new();
    let (work, link) = (body.path("work"), body.path("link"));
    fs::create_dir(&work).expect("made");
    std::os::unix::fs::symlink(&work, &link).expect("linked");
    let mut run = body.launcher();
    let program = body.program("connection", "exec sleep 300");
    let mut start = plugin("connection", "one", program);
    start.command_box = Some(folder(&link, "/work", true));
    let _sockets = body.start(&mut run, start);
    body.started(&mut run);

    let targets = [work.clone(), body.path("bodies"), body.path("bodies/b")];
    for (number, to) in targets.iter().enumerate() {
        fs::remove_file(&link).expect("unlinked");
        std::os::unix::fs::symlink(to, &link).expect("linked");
        let state = ran(&body, &mut run, &format!("looks{number}"), "true");
        let ended = matches!(state, wire::box_state::State::Ended(_));
        assert_eq!(ended, number == 0, "{}: {state:?}", to.display());
    }
}

fn starts_no_command_while_too_much_output_is_kept() {
    let body = Body::new();
    let mut run = body.launcher_changed(|config| config.max_output = 10);
    let _sockets = connection(&body, &mut run);
    ran(&body, &mut run, "much", "echo twelve bytes");
    let refused = run
        .service
        .open_box(&command("more", "true"))
        .expect_err("too much is kept")
        .to_string();
    assert!(
        refused.contains("no command starts from 10 on"),
        "{refused}"
    );

    run.service.forget_box("much").expect("forgotten");
    ran(&body, &mut run, "more", "true");

    // The usual entry is short enough to take no block of its own.
    run.service.forget_box("more").expect("forgotten");
    let entry = Layout::of(body.path("bodies/b")).forgotten().join("more");
    let text = fs::read_link(entry).expect("the entry");
    assert!(text.as_os_str().len() < 60, "{}", text.display());
}

fn takes_up_what_a_crash_or_a_disk_spoiled() {
    let body = Body::new();
    let mut run = body.launcher();
    let _sockets = connection(&body, &mut run);
    ran(&body, &mut run, "whole", "true");
    ran(&body, &mut run, "broken", "true");
    drop(run);

    let at = Layout::of(body.path("bodies/b"));
    fs::write(at.boxes().join("broken/1/end"), "{").expect("spoiled");
    fs::create_dir_all(at.boxes().join("cut/1")).expect("made");
    fs::create_dir_all(at.boxes().join(".dropped-half/1")).expect("made");
    // A plugin whose record a death cut short.
    let plugins = at.plugins();
    let order = fs::read(plugins.join("connection/one.start")).expect("the start");
    fs::create_dir_all(plugins.join("cut/first")).expect("made");
    fs::write(plugins.join("cut/first.start"), order).expect("written");

    let mut run = body.launcher();
    assert_eq!(run.service.plugins().len(), 1);
    let keys: Vec<String> = run
        .service
        .boxes()
        .map(|all| {
            all.into_iter()
                .filter_map(|b| b.name.map(|n| n.repeat_key))
                .collect()
        })
        .unwrap_or_default();
    assert!(!keys.iter().any(|k| k.contains("dropped")), "{keys:?}");
    assert!(!at.boxes().join(".dropped-half").exists());
    ran(&body, &mut run, "next", "true");
}

fn ends_a_box_whose_supervisor_hangs() {
    use rustix::process::{Signal, kill_process};
    let body = Body::new();
    let mut run = body.launcher();
    let _sockets = connection(&body, &mut run);
    let other = body.program("other", "exec sleep 300");
    let _other = body.start(&mut run, plugin("other", "one", other));
    body.started(&mut run);
    run.service
        .open_box(&command("hangs", "exec sleep 300"))
        .expect("opened");
    runs(&body, &mut run, "hangs");

    let at = Layout::of(body.path("bodies/b"));
    for record in [at.boxes().join("hangs/1"), at.plugins().join("other/one")] {
        let supervisor = adam_box::Record::at(record)
            .supervisor()
            .expect("looked")
            .expect("a supervisor");
        kill_process(supervisor, Signal::STOP).expect("stopped");
    }
    run.service
        .signal_box(&wire::SignalBox {
            name: name("hangs"),
            signal: 15,
            kill_after_ms: 1,
            why: "cancel".to_owned(),
        })
        .expect("asked");
    run.service.end_plugin(&end("other", "one", 1));

    let lost = core::process_end::How::Lost(core::Lost {});
    let state = state_of(&body, &mut run, "hangs");
    assert!(
        matches!(&state, wire::box_state::State::Ended(e) if e.how == Some(lost)),
        "{state:?}"
    );
    assert_eq!(body.ended(&mut run), lost);
    assert_eq!(run.service.plugins().len(), 1);
}

fn keeps_the_log_of_a_plugin_within_its_limit() {
    let body = Body::new();
    let mut run = body.launcher();
    let logs = Layout::of(body.path("bodies/b")).logs();
    let most: u64 = 16 << 20;
    for name in ["long.log", "core.log"] {
        let log = fs::File::create(logs.join(name)).expect("made");
        log.set_len(most).expect("made long");
        (&log)
            .seek(std::io::SeekFrom::End(0))
            .and_then(|_| (&log).write_all(b"the end"))
            .expect("written");
    }
    run.service.look();
    assert_eq!(fs::metadata(logs.join("long.log")).expect("there").len(), 0);
    let kept = fs::read(logs.join("long.log.1")).expect("kept");
    assert_eq!(kept.len() as u64, most);
    assert!(kept.ends_with(b"the end"));
    // The core's is kept by whoever opened it.
    assert!(fs::metadata(logs.join("core.log")).expect("there").len() > most);
}

fn ends_a_plugin_whose_socket_was_made_anew() {
    use std::os::unix::net::UnixListener;
    let body = Body::new();
    let socket = body.path("desk.sock");
    let first = UnixListener::bind(&socket).expect("bound");
    let mut run = body.launcher();
    let program = body.program("desk", "exec sleep 300");
    let mut start = plugin("desk", "one", program);
    start.r#box = Some(core::Box {
        sockets: vec![core::LocalSocket {
            name: "desk".to_owned(),
            source: socket.to_str().expect("a path").to_owned(),
        }],
        ..core::Box::default()
    });
    let _sockets = body.start(&mut run, start);
    body.started(&mut run);

    // One that is only gone ends nothing.
    fs::remove_file(&socket).expect("removed");
    run.service.look();
    assert!(run.service.tells().is_empty());

    // The first still holds its file, so the new one is another.
    let _second = UnixListener::bind(&socket).expect("bound");
    run.service.look();
    assert_eq!(body.ended(&mut run), core::process_end::How::Signal(15));
    drop(first);
}

fn keeps_no_unit_out_for_a_brain_that_did_not_start() {
    let body = Body::new();
    let mut run = body.launcher_changed(|config| {
        config.secrets = [("model".to_owned(), zeroize::Zeroizing::new(b"key".to_vec()))].into();
    });
    let here = wire::Reach::ThisMachine;

    let program = body.program("brain", "exec sleep 300");
    let mut start = plugin("brain", "one", program.clone());
    start.key = "model".to_owned();
    let _sockets = body.start(&mut run, start);
    // Its lock is held from the moment it is on its way.
    assert!(run.service.check_unit(here).is_err());
    body.started(&mut run);
    run.service.end_plugin(&end("brain", "one", 0));
    body.ended(&mut run);
    assert!(run.service.check_unit(here).is_ok());

    let mut start = plugin("brain", "two", program);
    start.key = "model".to_owned();
    if let Some(program) = &mut start.program {
        program.digest = vec![0; 32].into();
    }
    let sockets = vec![null(), null()];
    let refused = body
        .runtime
        .block_on(run.service.start_plugin(start, sockets));
    if refused.is_ok() {
        body.until(&mut run, "refusal", |t| {
            matches!(t, Tell::NotStarted(_)).then_some(())
        });
    }
    assert!(run.service.check_unit(here).is_ok());
}

fn gives_no_box_what_another_one_writes_in() {
    let body = Body::new();
    let (work, other) = (body.path("work"), body.path("other"));
    let (inner, link) = (work.join("data"), work.join("link"));
    for made in [&work, &other, &inner] {
        fs::create_dir(made).expect("made");
    }
    std::os::unix::fs::symlink(&other, &link).expect("linked");
    let program = body.program("p", "exec sleep 300");
    let of = |name: &str, source: &Path| {
        let mut start = plugin(name, "one", program.clone());
        start.r#box = Some(folder(source, "/data", false));
        start
    };

    let mut run = body.launcher();
    let mut writer = plugin("writer", "one", program.clone());
    writer.r#box = Some(folder(&work, "/data", true));
    let _writer = body.start(&mut run, writer);
    body.started(&mut run);
    // The next launcher knows what those have that run.
    drop(run);
    let mut run = body.launcher();
    for (name, source) in [("one", &inner), ("two", &link)] {
        let sockets = vec![null(), null()];
        let refused = body
            .runtime
            .block_on(run.service.start_plugin(of(name, source), sockets))
            .expect_err("another box could change it")
            .to_string();
        assert!(refused.contains("where a box of"), "{refused}");
    }
    run.service.end_plugin(&end("writer", "one", 0));
    body.ended(&mut run);
    let _one = body.start(&mut run, of("one", &inner));
    body.started(&mut run);
}

fn a_box_reaches_only_what_is_its_own() {
    const KEY: &str = "the-key-of-the-brain";
    let body = Body::new();
    let (mine, others) = (body.path("mine"), body.path("others"));
    for made in [&mine, &others] {
        fs::create_dir(made).expect("made");
        fs::write(made.join("f"), "content").expect("written");
    }
    fs::write(body.path("bodies/b/store"), "of the body").expect("written");
    let mut run = body.launcher_changed(|config| {
        config.secrets = [("model".to_owned(), zeroize::Zeroizing::new(KEY.into()))].into();
    });
    let _connection = connection(&body, &mut run);

    // The brain keeps its key open, and another process of the machine runs beside it.
    let brain = body.program("brain", "exec sleep 300");
    let mut start = plugin("brain", "one", brain);
    start.key = "model".to_owned();
    start.r#box = Some(folder(&others, "/data", true));
    let _brain = body.start(&mut run, start);
    body.started(&mut run);

    let hidden = [
        others.join("f"),
        others.clone(),
        body.path("bodies/b/store"),
        body.path("bodies/b/launcher"),
        PathBuf::from("/run/adam/boxes"),
    ]
    .map(|p| p.display().to_string())
    .join(" ");
    let script = format!(
        "cat /data/f; echo
         for p in {hidden}; do test -e $p && echo SEEN $p; done
         test -e /proc/{here} && echo SEEN the test
         grep -l '{KEY}' /proc/[0-9]*/environ /proc/[0-9]*/cmdline 2>/dev/null
         env | grep '{KEY}'
         echo done",
        here = std::process::id()
    );
    // A pattern that does not find itself in the command line of its grep.
    let script = script.replace(KEY, "the-key-of-the-b[r]ain");
    let probe = body.program("probe", &format!("{script}\nexec sleep 300"));
    let mut start = plugin("probe", "one", probe);
    start.r#box = Some(folder(&mine, "/data", false));
    let _probe = body.start(&mut run, start);
    body.started(&mut run);
    let log = Layout::of(body.path("bodies/b")).logs().join("probe.log");
    let until = Instant::now() + PATIENCE;
    let said = loop {
        let said = fs::read_to_string(&log).unwrap_or_default();
        if said.contains("done") {
            break said;
        }
        assert!(Instant::now() < until, "nothing is said: {said}");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(said, "content\ndone\n");

    // A command has its folder, a home and an empty /tmp, and no way out.
    let script = "ls -A /tmp | wc -l; test -e /run/adam/gateway && echo SEEN a door
                  for p in /data /home/*/f; do test -e $p && echo SEEN $p; done; pwd";
    run.service
        .open_box(&command("looks", script))
        .expect("opened");
    state_of(&body, &mut run, "looks");
    assert_eq!(output(&body, "looks.1.log"), "0\n/work\n");
}

fn gives_each_box_the_limits_of_its_rules() {
    let body = Body::new();
    let mut run = body.launcher();
    let program = body.program("connection", "exec sleep 300");
    let limited = |memory: u64, weight: u32| core::Box {
        max_memory_bytes: memory,
        cpu_weight: weight,
        ..core::Box::default()
    };
    let mut start = plugin("connection", "one", program);
    start.r#box = Some(limited(256 << 20, 300));
    start.command_box = Some(core::Box {
        folders: vec![core::Folder {
            source: String::new(),
            target: "/work".to_owned(),
            writable: true,
        }],
        ..limited(128 << 20, 70)
    });
    let _sockets = body.start(&mut run, start);
    body.started(&mut run);
    run.service
        .open_box(&command("long", "exec sleep 300"))
        .expect("opened");
    runs(&body, &mut run, "long");

    let at = Layout::of(body.path("bodies/b"));
    for (record, weight, memory) in [
        (at.plugins().join("connection/one"), "300\n", "268435456\n"),
        (at.boxes().join("long/1"), "70\n", "134217728\n"),
    ] {
        let supervisor = adam_box::Record::at(record)
            .supervisor()
            .expect("looked")
            .expect("a supervisor");
        let group = fs::read_to_string(format!("/proc/{}/cgroup", supervisor.as_raw_nonzero()))
            .expect("the group");
        let group = Path::new("/sys/fs/cgroup").join(group.trim().trim_start_matches("0::/"));
        assert_eq!(
            fs::read_to_string(group.join("cpu.weight")).expect("read"),
            weight
        );
        assert_eq!(
            fs::read_to_string(group.join("memory.max")).expect("read"),
            memory
        );
    }
    run.service
        .signal_box(&wire::SignalBox {
            name: name("long"),
            signal: 9,
            ..wire::SignalBox::default()
        })
        .expect("asked");
}

/// The built launcher, serving a body.
struct Program(std::process::Child);

impl Program {
    fn start(program: &Path, body: &Body) -> Self {
        let folder = body.path("bodies/b");
        let mut command = std::process::Command::new(program);
        command
            .arg("--dir")
            .arg(&folder)
            .stdin(std::process::Stdio::null());
        let child = command.spawn().expect("started");
        let socket = folder.join("launcher.sock");
        let until = Instant::now() + PATIENCE;
        while UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < until, "it does not listen");
            std::thread::sleep(Duration::from_millis(20));
        }
        Self(child)
    }

    fn built(body: &Body) -> Self {
        Self::start(Path::new(env!("CARGO_BIN_EXE_adam-launcher")), body)
    }

    fn signal(&mut self, signal: rustix::process::Signal) -> std::process::ExitStatus {
        let pid = rustix::process::Pid::from_child(&self.0);
        rustix::process::kill_process(pid, signal).expect("signalled");
        self.0.wait().expect("ended")
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn the_program_keeps_itself_to_itself() {
    use rustix::process::{Resource, getrlimit, setrlimit};
    let body = Body::new();
    // A limit that is 0 here already would prove nothing, so it is raised as far as it goes.
    let mut limit = getrlimit(Resource::Core);
    limit.current = limit.maximum;
    if limit.current == Some(0) {
        println!("this machine allows no core file, so that of the launcher proves nothing");
    }
    setrlimit(Resource::Core, limit).expect("raised");
    let launcher = Program::built(&body);
    let root = PathBuf::from(format!("/proc/{}", launcher.0.id()));
    if !rustix::process::geteuid().is_root() {
        for file in ["environ", "mem"] {
            let refused = fs::File::open(root.join(file)).expect_err("kept to itself");
            assert_eq!(
                refused.kind(),
                std::io::ErrorKind::PermissionDenied,
                "{file}"
            );
        }
    }
    let limits = fs::read_to_string(root.join("limits")).expect("read");
    let core = limits
        .lines()
        .find_map(|line| line.strip_prefix("Max core file size"))
        .expect("the limit");
    assert_eq!(
        core.split_whitespace().take(2).collect::<Vec<_>>(),
        ["0", "0"]
    );
    // What it makes, and what it starts makes, opens to its user alone unless it says otherwise.
    let status = fs::read_to_string(root.join("status")).expect("read");
    assert!(
        status.lines().any(|line| line == "Umask:\t0077"),
        "{status}"
    );
    let folder = body.path("bodies/b");
    for socket in [
        folder.join("launcher.sock"),
        Layout::of(&folder).door().join("boxes.sock"),
    ] {
        let mode = fs::metadata(&socket).expect("there").permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{}", socket.display());
    }
}

fn what_runs_outlives_the_program_s_end() {
    use rustix::process::Signal;
    let body = Body::new();
    let program = body.program("connection", "exec sleep 300");
    let folder = body.path("bodies/b");

    let mut launcher = Program::built(&body);
    let (core, _sockets) = start_connection(&folder, &program, "one");
    let boxes = connect(&Layout::of(&folder).door().join("boxes.sock"));
    let long = command("long", "exec sleep 300");
    sandbox(&boxes, 1, wire::sandbox_to_launcher::Request::OpenBox(long));
    assert!(matches!(
        told(&boxes),
        (1, wire::launcher_to_sandbox::Message::BoxOpened(_))
    ));
    let status = launcher.signal(Signal::TERM);
    assert!(status.success(), "{status}");
    drop(core);

    // One that is asked to end and one that dies leave the same behind.
    let mut launcher = Program::built(&body);
    assert_eq!(listed(&connect(&folder.join("launcher.sock"))), 1);
    launcher.signal(Signal::KILL);
    let _launcher = Program::built(&body);
    let core = connect(&folder.join("launcher.sock"));
    assert_eq!(listed(&core), 1);

    let boxes = connect(&Layout::of(&folder).door().join("boxes.sock"));
    let kill = wire::SignalBox {
        name: name("long"),
        signal: 9,
        ..wire::SignalBox::default()
    };
    sandbox(
        &boxes,
        2,
        wire::sandbox_to_launcher::Request::SignalBox(kill),
    );
    ask(
        &core,
        3,
        wire::core_to_launcher::Request::EndPlugin(end("connection", "one", 0)),
    );
    loop {
        if let (3, wire::launcher_to_core::Message::PluginEnded(_), _) = answer(&core) {
            break;
        }
    }
}

fn the_program_gives_the_core_its_weight() {
    let body = Body::new();
    let _launcher = Program::built(&body);
    let socket = body.path("bodies/b/launcher.sock");
    // In a scope of its own, since a core within a service keeps the weight of that.
    let mut core = std::process::Command::new("systemd-run")
        .args(["--user", "--scope", "--quiet", "--collect"])
        .arg(std::env::current_exe().expect("this program"))
        .arg("core")
        .arg(&socket)
        .spawn()
        .expect("a core");
    let until = Instant::now() + PATIENCE;
    let weight = loop {
        let group = fs::read_to_string(format!("/proc/{}/cgroup", core.id())).expect("its group");
        let group = Path::new("/sys/fs/cgroup").join(group.trim().trim_start_matches("0::/"));
        let weight = fs::read_to_string(group.join("cpu.weight")).unwrap_or_default();
        if weight == "1000\n" || Instant::now() >= until {
            break weight;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let _ = core.kill();
    let _ = core.wait();
    assert_eq!(weight, "1000\n");
}

fn no_command_replaces_the_program_of_the_launcher() {
    let built = env!("CARGO_BIN_EXE_adam-launcher");
    // The launcher's file in the folder, and a link to it there.
    for link in [false, true] {
        let body = Body::new();
        let work = body.path("work");
        fs::create_dir_all(work.join("bin")).expect("made");
        let own = work.join("bin/adam-launcher");
        if link {
            std::os::unix::fs::symlink(built, &own).expect("linked");
        } else {
            fs::copy(built, &own).expect("copied");
        }
        // A file that was just copied may still be held by a process another test is starting.
        let _launcher = Program::start(&own, &body);
        let core = connect(&body.path("bodies/b/launcher.sock"));
        let program = body.program("connection", "exec sleep 300");
        let mut start = plugin("connection", "one", program);
        start.command_box = Some(folder(&work, "/work", true));
        let _sockets = start_over(&core, 1, start);
        let (_, said, _) = answer(&core);
        let wire::launcher_to_core::Message::PluginNotStarted(not) = said else {
            panic!("link {link}: {said:?}");
        };
        assert!(
            not.reason.contains("program of the launcher"),
            "{}",
            not.reason
        );
    }
}

fn answers_a_start_before_it_tells_what_followed() {
    use wire::launcher_to_core::Message;
    let body = Body::new();
    let program = body.program("short", "exit 0");
    served(&body, move |folder| {
        let core = connect(&folder.join("launcher.sock"));
        for number in 1..=10_u64 {
            let start = plugin("short", &format!("n{number}"), program.clone());
            let _sockets = start_over(&core, number, start);
            let (of, first, _) = answer(&core);
            assert_eq!(of, number);
            assert!(matches!(first, Message::PluginStarted(_)), "{first:?}");
            let (of, then, _) = answer(&core);
            assert_eq!(of, 0);
            assert!(matches!(then, Message::PluginEnded(_)), "{then:?}");
        }
    });
}

fn keeps_no_lock_of_a_unit() {
    let body = Body::new();
    let mut run = body.launcher_changed(|config| {
        config.secrets = [("model".to_owned(), zeroize::Zeroizing::new(b"key".to_vec()))].into();
    });
    let program = body.program("p", "exec sleep 300");
    let held = run
        .service
        .check_unit(wire::Reach::ThisMachine)
        .expect("no brain runs");
    // A plugin that starts while a unit holds its lock gets no part of it.
    let _other = body.start(&mut run, plugin("other", "one", program.clone()));
    body.started(&mut run);
    let mut brain = plugin("brain", "one", program);
    brain.key = "model".to_owned();
    let sockets = vec![null(), null()];
    let refused = body
        .runtime
        .block_on(run.service.start_plugin(brain.clone(), sockets));
    assert!(refused.is_err(), "a unit acts outside");
    drop(held);
    let _brain = body.start(&mut run, brain);
    body.started(&mut run);
    for name in ["brain", "other"] {
        run.service.end_plugin(&end(name, "one", 0));
        body.ended(&mut run);
    }
}

fn lists_no_plugin_that_never_ran() {
    let body = Body::new();
    let mut run = body.launcher();
    let program = body.program("p", "exec sleep 300");
    let _sockets = body.start(&mut run, plugin("p", "one", program));
    body.started(&mut run);
    drop(run);
    // As a death leaves it after the name was taken and before a process was made.
    let folder = Layout::of(body.path("bodies/b")).plugins().join("never");
    fs::create_dir(&folder).expect("made");
    let order = wire::StartPlugin {
        plugin: "never".to_owned(),
        instance: "one".to_owned(),
        ..wire::StartPlugin::default()
    };
    fs::write(
        folder.join("one.start"),
        prost::Message::encode_to_vec(&order),
    )
    .expect("written");
    adam_box::Record::make(folder.join("one")).expect("a record");

    let mut run = body.launcher();
    let names: Vec<String> = run
        .service
        .plugins()
        .into_iter()
        .map(|p| p.plugin)
        .collect();
    assert_eq!(names, ["p"]);
    assert!(run.service.tells().is_empty());
    run.service.end_plugin(&end("p", "one", 0));
    body.ended(&mut run);
}

/// Whether a file below `folder` has `value` in it.
fn on_disk(folder: &Path, value: &str) -> bool {
    fs::read_dir(folder).expect("listed").any(|entry| {
        let entry = entry.expect("listed");
        let kind = entry.file_type().expect("a type");
        if kind.is_dir() {
            return on_disk(&entry.path(), value);
        }
        kind.is_file()
            && fs::read(entry.path())
                .is_ok_and(|content| content.windows(value.len()).any(|w| w == value.as_bytes()))
    })
}

/// Two bodies with a real sluice, which `ADAM_SLUICE` names. Both name the same host, secret and
/// placeholder, and each has its own value.
fn a_box_s_way_out_is_its_body_s_sluice_and_has_no_secret() {
    const SECRET_HOST: &str = "code.invalid:443";
    const PLACEHOLDER: &str = "placeholder-0123456789";
    let real = std::env::var_os("ADAM_SLUICE").expect("ADAM_SLUICE is the path of a sluice");
    let body = Body::new();
    let rules = || core::Box {
        hosts: vec![SECRET_HOST.to_owned()],
        secrets: vec![secret("token", SECRET_HOST, PLACEHOLDER)],
        ..core::Box::default()
    };
    let program = body.program("connection", "exec sleep 300");
    let start = |name: &str, value: &str| {
        let folder = body.path("bodies").join(name);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .expect("made");
        let gateway = Gateway::new(adam_sluice::Config {
            program: PathBuf::from(&real),
            folder: folder.join("sluice"),
            every: None,
        })
        .expect("a gateway");
        let value = zeroize::Zeroizing::new(value.into());
        let mut run = body.launcher_changed(|config| {
            config.folder = folder.clone();
            config.gateway = Some(Rc::new(gateway));
            config.secrets = [("token".to_owned(), value)].into();
        });
        let mut connection = plugin("connection", "one", program.clone());
        connection.command_box = Some(core::Box {
            folders: vec![core::Folder {
                source: String::new(),
                target: "/work".to_owned(),
                writable: true,
            }],
            ..rules()
        });
        let sockets = body.start(&mut run, connection);
        body.started(&mut run);
        (run, sockets, folder)
    };
    let values = ["the-value-of-one-body", "the-value-of-the-other"];
    let mut one = start("b", values[0]);
    let mut two = start("c", values[1]);
    let controls = [&one.2, &two.2].map(|folder| folder.join("sluice/control.sock"));
    for control in &controls {
        assert!(control.exists(), "{}", control.display());
    }

    // Where what is at the door of a box comes from.
    const DOOR: &str = "grep ' /run/adam/gateway ' /proc/self/mountinfo | cut -d' ' -f4";
    let (mut authorities, mut doors) = (Vec::new(), Vec::new());
    for run in [&mut one, &mut two] {
        // Patterns that do not find themselves in the command line of their grep. The host that
        // is asked for is not one of the box's, so sluice itself answers and no network is needed.
        let script = format!(
            "env | grep ^ADAM_SECRET_
             grep -rslI -e 'the-value-of-one-b[o]dy' -e 'the-value-of-the-o[t]her' \
                 /proc/[0-9]*/environ /proc/[0-9]*/cmdline /run/adam /etc /home /work /tmp
             grep -sqa 'placeholder-012345678[9]' /proc/[0-9]*/environ && echo found
             grep -c 'PRIVATE K[E]Y' /run/adam/ca.pem
             for f in {} {}; do test -e $f && echo SEEN $f; done
             curl -s -o /dev/null -w '%{{http_connect}}\\n' https://other.invalid/
             sha256sum < /run/adam/ca.pem
             {DOOR}",
            controls[0].display(),
            controls[1].display(),
        );
        let path = run
            .0
            .service
            .open_box(&command("looks", &script))
            .expect("opened");
        state_of(&body, &mut run.0, "looks");
        let file = Path::new(&path).file_name().expect("a file");
        let said = fs::read_to_string(run.2.join("launcher/outputs").join(file)).expect("read");
        let lines: Vec<&str> = said.lines().collect();
        let [secret, found, keys, answer, authority, door] = lines[..] else {
            panic!("{said}");
        };
        assert_eq!(secret, format!("ADAM_SECRET_TOKEN={PLACEHOLDER}"));
        // The same look finds what is there, so what it does not find is not there.
        assert_eq!((found, keys, answer), ("found", "0", "403"), "{said}");
        authorities.push(authority.to_owned());
        doors.push(door.to_owned());
    }
    assert_ne!(authorities[0], authorities[1]);
    assert!(
        on_disk(&body.path("bodies"), SECRET_HOST),
        "nothing is read"
    );
    for value in values {
        assert!(
            !on_disk(&body.path("bodies"), value),
            "{value} is on the disk"
        );
    }

    // A plugin has the door that was made for it and sees no other.
    let open = body.program(
        "open",
        &format!("ls /run/adam/gateway; {DOOR}\nexec sleep 300"),
    );
    let mut with_door = plugin("open", "one", open);
    with_door.r#box = Some(rules());
    let _open = body.start(&mut one.0, with_door);
    body.started(&mut one.0);
    let log = Layout::of(&one.2).logs().join("open.log");
    let until = Instant::now() + PATIENCE;
    let said = loop {
        let said = fs::read_to_string(&log).unwrap_or_default();
        if said.lines().count() >= 2 {
            break said;
        }
        assert!(Instant::now() < until, "nothing is said: {said}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let lines: Vec<&str> = said.lines().collect();
    assert_eq!(lines[0], "gateway.sock", "{said}");
    doors.push(lines[1].to_owned());
    doors.sort();
    doors.dedup();
    assert_eq!(doors.len(), 3, "each box has a door of its own: {doors:?}");

    one.0.service.end_plugin(&end("open", "one", 0));
    body.ended(&mut one.0);
    for (mut run, control) in [(one.0, &controls[0]), (two.0, &controls[1])] {
        run.service.end_plugin(&end("connection", "one", 0));
        body.ended(&mut run);
        // With nothing that runs, the sluice ends with its launcher.
        body.runtime.block_on(run.service.close()).expect("closed");
        UnixStream::connect(control).expect_err("the sluice is there");
    }
}

/// With `--parent-fd` the launcher holds that who started it is the command line, whose program no
/// box may change. Here a copy of the shell starts it.
fn no_command_replaces_the_program_of_the_command_line() {
    use wire::launcher_to_core::Message;
    for parent_is_the_command_line in [true, false] {
        let body = Body::new();
        let folder = body.path("bodies/b");
        let held = body.path("line");
        fs::create_dir(&held).expect("made");
        let shell = held.join("sh");
        fs::copy("/bin/sh", &shell).expect("copied");
        let flag = if parent_is_the_command_line {
            "--parent-fd 3"
        } else {
            ""
        };
        // The shell stays, as the launcher's parent. A job of it in the background has no input of
        // its own, so the pipe is put aside first.
        let mut line = std::process::Command::new(&shell)
            .arg("-c")
            .arg(format!(
                r#"exec 3<&0; "$1" --dir "$2" {flag} & echo $!; wait"#
            ))
            .arg("sh")
            .args([Path::new(env!("CARGO_BIN_EXE_adam-launcher")), &folder])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("started");
        let mut said = String::new();
        std::io::BufRead::read_line(
            &mut std::io::BufReader::new(line.stdout.take().expect("piped")),
            &mut said,
        )
        .expect("the launcher's process");
        let socket = folder.join("launcher.sock");
        let until = Instant::now() + PATIENCE;
        while UnixStream::connect(&socket).is_err() {
            assert!(Instant::now() < until, "it does not listen");
            std::thread::sleep(Duration::from_millis(20));
        }
        let core = connect(&socket);
        let program = body.program("connection", "exec sleep 300");
        let mut start = plugin("connection", "one", program);
        start.command_box = Some(self::folder(&held, "/work", true));
        let _sockets = start_over(&core, 2, start);
        let (_, answered, _) = answer(&core);
        match answered {
            Message::PluginNotStarted(not) => {
                assert!(parent_is_the_command_line, "{}", not.reason);
                assert!(
                    not.reason.contains("may not write in the folder"),
                    "{}",
                    not.reason
                );
            }
            Message::PluginStarted(_) => {
                assert!(!parent_is_the_command_line);
                ask(
                    &core,
                    3,
                    wire::core_to_launcher::Request::EndPlugin(end("connection", "one", 0)),
                );
                answer(&core);
            }
            other => panic!("{other:?}"),
        }
        let launcher = said.trim().parse().expect("a number");
        let launcher = rustix::process::Pid::from_raw(launcher).expect("a process");
        rustix::process::kill_process(launcher, rustix::process::Signal::TERM).expect("ended");
        line.wait().expect("ended");
    }
}
