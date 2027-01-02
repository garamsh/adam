//! A launcher that is none: it takes what the core tells it, and plays the part that it was to start.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{IoSlice, IoSliceMut, PipeWriter, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::os::fd::AsFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{ConfigureRequest, GetStatusRequest, Plugin, Spec};
use adam_contract::core::v1beta1::{Box as Contents, Folder, Program};
use adam_contract::launcher::v1beta2::{
    CoreToLauncher, LauncherToCore, Listing, PluginEnded, PluginStarted, Reach, RunningPlugin,
    StartPlugin, UnitChecked, core_to_launcher::Request, launcher_to_core::Message as Told,
};
use adam_core_linux::body::{self, serve};
use adam_core_linux::launcher::Launcher;
use adam_core_linux::parts;
use adam_core_linux::store::Keep;
use adam_core_linux::way::{Run, read_word, write_word};
use adam_link::word::Word as W;
use adam_link::{Addition, Alive, Hello, Register, Registered, Unit, Word};
use command_fds::{CommandFdExt as _, FdMapping};
use prost::Message as _;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use rustix::process::{Pid, Signal, kill_process};

/// The next request, and the descriptors that came with it. What the core asks again and again, to see that the
/// launcher answers, is answered here.
fn next(core: &mut UnixStream) -> (u64, Request, Vec<UnixStream>) {
    loop {
        match request(core) {
            (id, Request::List(_), _) if id > 1 => {
                answer(core, id, Told::Listing(Listing::default()));
            }
            other => return other,
        }
    }
}

/// The next request as it comes.
fn request(core: &mut UnixStream) -> (u64, Request, Vec<UnixStream>) {
    let mut length = [0; 4];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = RecvAncillaryBuffer::new(&mut space);
    let mut into = [IoSliceMut::new(&mut length)];
    let got = recvmsg(&*core, &mut into, &mut beside, RecvFlags::CMSG_CLOEXEC).unwrap();
    assert!(got.bytes > 0, "the core is gone");
    core.read_exact(&mut length[got.bytes..]).unwrap();
    let files = beside.drain().flat_map(|one| match one {
        RecvAncillaryMessage::ScmRights(files) => files.map(UnixStream::from).collect(),
        _ => Vec::new(),
    });
    let files = files.collect();
    let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
    core.read_exact(&mut bytes).unwrap();
    let asked = CoreToLauncher::decode(bytes.as_slice()).unwrap();
    (asked.id, asked.request.unwrap(), files)
}

fn answer(core: &mut UnixStream, id: u64, told: Told) {
    let message = LauncherToCore {
        id,
        message: Some(told),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).unwrap();
    core.write_all(&length.to_be_bytes()).unwrap();
    core.write_all(&bytes).unwrap();
}

/// Ends what it is told to end, and says so.
fn end(core: &mut UnixStream) -> String {
    let (id, Request::EndPlugin(asked), _) = next(core) else {
        panic!("not told to end");
    };
    let ended = PluginEnded {
        plugin: asked.plugin,
        instance: asked.instance.clone(),
        end: None,
    };
    answer(core, id, Told::PluginEnded(ended));
    asked.instance
}

fn started(core: &mut UnixStream) -> (StartPlugin, Vec<UnixStream>) {
    let (_, Request::StartPlugin(asked), files) = next(core) else {
        panic!("not told to start");
    };
    (asked, files)
}

/// Says hello on the ends it was given, and hears the core say it back.
fn speaks(files: &[UnixStream]) {
    let [sure, _urgent] = files else {
        panic!("{} descriptors", files.len());
    };
    let mut sure = sure.try_clone().unwrap();
    sure.set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let hello = Hello {
        versions: vec![1],
        max_word: 65_536,
        lost_after_ms: 10_000,
        // A brain is remembered, and has to say that it can be.
        can: vec![Addition::Memory.into()],
        ..Hello::default()
    };
    let word = Word {
        word: Some(W::Hello(hello)),
    };
    write_word(&mut sure, &word).unwrap();
    let back = read_word(&mut sure, 1 << 20).unwrap();
    assert!(matches!(back.word, Some(W::Hello(_))), "{back:?}");
}

fn for_commands() -> Contents {
    Contents {
        folders: vec![Folder {
            source: "/srv/demo".to_owned(),
            target: "/work".to_owned(),
            writable: true,
        }],
        ..Contents::default()
    }
}

#[test]
fn parts_are_started_over_the_launcher_and_ended_with_it() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let launcher = thread::spawn(move || {
        let (mut core, _) = listener.accept().unwrap();
        core.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let (id, Request::List(_), _) = next(&mut core) else {
            panic!("not asked what runs");
        };
        let left = RunningPlugin {
            plugin: "llm".to_owned(),
            instance: "before".to_owned(),
        };
        let listing = Listing {
            plugins: vec![left],
        };
        answer(&mut core, id, Told::Listing(listing));
        assert_eq!(end(&mut core), "before");

        let (first, files) = started(&mut core);
        assert_eq!(
            (first.plugin.as_str(), first.key.as_str()),
            ("llm", "model")
        );
        let start = first.start.unwrap();
        assert_eq!(start.name, "llm");
        assert!(!start.internet_limited);
        assert_eq!(first.command_box, Some(for_commands()));
        speaks(&files);
        (core, first.instance)
    });

    let run = Run::open(folder.path(), body::kinds).unwrap();
    let remote = run.remote();
    let connected = Launcher::connect(&socket, remote.clone()).unwrap();
    let asker = connected.asker().unwrap();
    let run = thread::spawn(move || run.run(|seen| asker.seen(&seen)).unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let configured = remote.configured();
    let keeping = thread::spawn(move || runtime.block_on(parts::keep(configured, connected)));

    let mut spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![Plugin {
            name: "llm".to_owned(),
            key: "model".to_owned(),
            remembers: true,
            program: Some(Program::default()),
            command_box: Some(for_commands()),
            ..Plugin::default()
        }],
        ..Spec::default()
    };
    let keep = Keep {
        max_bytes: 0,
        max_age_ms: 0,
    };
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    let (mut core, first) = launcher.join().unwrap();

    // Another thing to tell it: the part that runs is ended before it is started again.
    spec.internet_limited = true;
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    assert_eq!(end(&mut core), first);
    let (second, files) = started(&mut core);
    assert_ne!(second.instance, first);
    assert!(second.start.unwrap().internet_limited);
    speaks(&files);

    // The launcher goes, and with it the core.
    drop(core);
    run.join().unwrap();
    keeping.join().unwrap();
}

/// Runs the program before a launcher played here, has it start a part, and has `stop` ask it to end.
fn the_program_ends_its_parts(stop: impl FnOnce(&Child, PipeWriter, &str)) -> String {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let (reading, writing) = std::io::pipe().unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"));
    command.arg(folder.path()).args(["--parent-fd", "9"]);
    let mapping = FdMapping {
        parent_fd: reading.into(),
        child_fd: 9,
    };
    command.fd_mappings(vec![mapping]).unwrap();
    command.stderr(Stdio::piped());
    let mut program = command.spawn().unwrap();
    drop(command);

    let (mut core, _) = listener.accept().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let (id, Request::List(_), _) = next(&mut core) else {
        panic!("not asked what runs");
    };
    answer(&mut core, id, Told::Listing(Listing::default()));

    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![Plugin {
            name: "llm".to_owned(),
            key: "model".to_owned(),
            remembers: true,
            program: Some(Program::default()),
            ..Plugin::default()
        }],
        ..Spec::default()
    };
    let address = format!("unix:{}", folder.path().join("body.sock").display());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut client = loop {
            if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
                break client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let configure = ConfigureRequest {
            spec: spec.encode_to_vec().into(),
            replaces: 0,
        };
        client.configure(configure).await.unwrap();

        // A call that the body does not serve, twice.
        let channel = tonic::transport::Endpoint::new(address.clone()).unwrap();
        let mut grpc = tonic::client::Grpc::new(channel.connect().await.unwrap());
        for _ in 0..2 {
            grpc.ready().await.unwrap();
            let path = "/adam.body.v1beta1.BodyService/Nothing".parse().unwrap();
            let codec = tonic_prost::ProstCodec::<(), ()>::default();
            let refused = grpc.unary(tonic::Request::new(()), path, codec).await;
            assert_eq!(refused.unwrap_err().code(), tonic::Code::Unimplemented);
        }
    });
    let (first, files) = started(&mut core);
    speaks(&files);

    stop(&program, writing, &address);
    assert_eq!(end(&mut core), first.instance);
    // Soon: a part that says no more is ended after a while too, and the program goes on then.
    let since = Instant::now();
    let status = loop {
        if let Some(status) = program.try_wait().unwrap() {
            break status;
        }
        if since.elapsed() > AT_LAST {
            program.kill().unwrap();
            panic!("the program goes on");
        }
        thread::sleep(Duration::from_millis(10));
    };
    assert!(status.success(), "{status}");

    let mut log = String::new();
    program
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut log)
        .unwrap();
    for line in [
        "adam-core-linux 0.0.0, speaks adam.body.v1beta1",
        "a call that is not known: /adam.body.v1beta1.BodyService/Nothing (2 so far)",
        "llm is attached",
    ] {
        assert!(log.contains(line), "no `{line}` in: {log}");
    }
    log
}

#[test]
fn the_end_of_the_parents_pipe_ends_the_parts_and_the_program() {
    the_program_ends_its_parts(|_, writing, _| drop(writing));
}

#[test]
fn a_terminate_signal_ends_the_parts_and_the_program() {
    the_program_ends_its_parts(|program, writing, _| {
        let id = Pid::from_child(program);
        kill_process(id, Signal::TERM).unwrap();
        // Held until the signal is sent: the pipe is not what ends it here.
        std::mem::forget(writing);
    });
}

#[test]
fn the_log_says_that_a_part_is_detached_and_why() {
    let log = the_program_ends_its_parts(|_, writing, address| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let nothing = Spec {
            name: "demo".to_owned(),
            ..Spec::default()
        };
        runtime.block_on(async {
            let connected = BodyServiceClient::connect(address.to_owned()).await;
            let configure = ConfigureRequest {
                spec: nothing.encode_to_vec().into(),
                replaces: 1,
            };
            connected.unwrap().configure(configure).await.unwrap();
        });
        drop(writing);
    });
    assert!(log.contains("llm is detached: its way is closed"), "{log}");
}

#[test]
fn a_parent_fd_that_is_no_inherited_pipe_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    for number in ["0", "2", "900", "x"] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"));
        command.arg(folder.path()).args(["--parent-fd", number]);
        let status = command.stderr(Stdio::null()).status().unwrap();
        assert!(!status.success(), "{number}");
    }
}

#[tokio::test]
async fn the_status_says_whether_the_launcher_answers() {
    let folder = tempfile::tempdir().unwrap();
    let (silence, silent) = std::sync::mpsc::channel();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let launcher = thread::spawn(move || {
        let (mut core, _) = listener.accept().unwrap();
        let (id, Request::List(_), _) = request(&mut core) else {
            panic!("not asked what runs");
        };
        answer(&mut core, id, Told::Listing(Listing::default()));
        // Asked again, and answered, until told to say no more. The connection stays.
        while silent.try_recv().is_err() {
            let (id, Request::List(_), _) = request(&mut core) else {
                panic!("not asked what runs");
            };
            answer(&mut core, id, Told::Listing(Listing::default()));
        }
        core
    });

    let run = Run::open(folder.path(), body::kinds).unwrap();
    let (remote, id) = (run.remote(), run.id());
    assert!(!remote.launcher_answers());
    let connected = Launcher::connect(&socket, remote.clone()).unwrap();
    let run = thread::spawn(move || run.run(|_| {}).unwrap());
    let body = folder.path().join("body.sock");
    let (at, to) = (body.clone(), remote.clone());
    let server = tokio::spawn(async move { serve(&at, to, id).await.unwrap() });
    let address = format!("unix:{}", body.display());
    let mut client = loop {
        if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
            break client;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    let mut answers = async || {
        let request = GetStatusRequest::default();
        let status = client.get_status(request).await.unwrap().into_inner();
        status.status.unwrap().launcher_answers
    };
    assert!(answers().await);

    silence.send(()).unwrap();
    // Past the time it is given, from the last answer.
    tokio::time::sleep(Duration::from_secs(37)).await;
    assert!(!answers().await);

    // One that does not answer is not asked again: what it does not read would end the connection in time.
    let mut core = launcher.join().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let (unanswered, Request::List(_), _) = request(&mut core) else {
        panic!("not asked what runs");
    };
    assert!(
        core.read(&mut [0]).is_err(),
        "asked again before it answered"
    );
    // And is asked on when it answers.
    answer(&mut core, unanswered, Told::Listing(Listing::default()));
    core.set_read_timeout(Some(AT_LAST)).unwrap();
    let (_, Request::List(_), _) = request(&mut core) else {
        panic!("not asked what runs again");
    };

    server.abort();
    remote.end();
    run.join().unwrap();
    drop(connected);
}

fn say(to: &mut UnixStream, word: W) {
    write_word(to, &Word { word: Some(word) }).unwrap();
}

/// Says hello as a device side, which begins a session anew.
fn begins(part: &mut UnixStream) {
    let hello = Hello {
        versions: vec![1],
        max_word: 65_536,
        lost_after_ms: 10_000,
        ..Hello::default()
    };
    say(part, W::Hello(hello));
    loop {
        if let Some(W::Hello(_)) = read_word(part, 1 << 20).unwrap().word {
            return;
        }
    }
}

fn registers(part: &mut UnixStream, reach: adam_link::Reach) {
    let unit = Unit {
        reach: reach.into(),
        number: 1,
        ..Unit::default()
    };
    let register = Register {
        unit: Some(unit),
        ..Register::default()
    };
    say(part, W::Register(register));
}

/// What the part hears of its unit. It goes on saying that it is alive meanwhile.
fn hears_of_its_unit(part: &mut UnixStream) -> Registered {
    let mut alive = part.try_clone().unwrap();
    loop {
        if let Some(W::Registered(registered)) = read_word(part, 1 << 20).unwrap().word {
            return registered;
        }
        say(&mut alive, W::Alive(Alive::default()));
    }
}

fn asked(core: &mut UnixStream) -> (u64, Reach) {
    let (id, Request::CheckUnit(check), _) = next(core) else {
        panic!("not asked about the unit");
    };
    assert_eq!(check.unit, "arm");
    (id, check.reach())
}

fn checked(allowed: bool, reason: &str) -> Told {
    Told::UnitChecked(UnitChecked {
        allowed,
        reason: reason.to_owned(),
    })
}

/// Answers with a lock, and gives the other end of it, which ends when the core lets the lock go.
fn answer_with_lock(core: &mut UnixStream, id: u64) -> UnixStream {
    let (lock, held) = UnixStream::pair().unwrap();
    let message = LauncherToCore {
        id,
        message: Some(checked(true, "")),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).unwrap();
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend_from_slice(&bytes);
    let files = [held.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
    let mut beside = SendAncillaryBuffer::new(&mut space);
    assert!(beside.push(SendAncillaryMessage::ScmRights(&files)));
    let all = [IoSlice::new(&frame)];
    let sent = sendmsg(&*core, &all, &mut beside, SendFlags::NOSIGNAL).unwrap();
    assert_eq!(sent, frame.len());
    lock
}

/// Whether the core still holds the lock, after `wait`.
fn is_held(lock: &mut UnixStream, wait: Duration) -> bool {
    lock.set_read_timeout(Some(wait)).unwrap();
    lock.read(&mut [0]).is_err()
}

const SOON: Duration = Duration::from_millis(300);
const AT_LAST: Duration = Duration::from_secs(10);

/// Runs a core with these parts before a launcher that `play` is.
fn with_launcher(
    folder: &Path,
    plugins: Vec<Plugin>,
    play: impl FnOnce(UnixStream) + Send + 'static,
) {
    let socket = folder.join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let launcher = thread::spawn(move || {
        let (mut core, _) = listener.accept().unwrap();
        core.set_read_timeout(Some(Duration::from_secs(20)))
            .unwrap();
        let (id, Request::List(_), _) = next(&mut core) else {
            panic!("not asked what runs");
        };
        answer(&mut core, id, Told::Listing(Listing::default()));
        play(core);
    });
    let run = Run::open(folder, body::kinds).unwrap();
    let remote = run.remote();
    let connected = Launcher::connect(&socket, remote.clone()).unwrap();
    let asker = connected.asker().unwrap();
    let run = thread::spawn(move || run.run(|seen| asker.seen(&seen)).unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let configured = remote.configured();
    let keeping = thread::spawn(move || runtime.block_on(parts::keep(configured, connected)));
    let spec = Spec {
        name: "demo".to_owned(),
        plugins,
        ..Spec::default()
    };
    let keep = Keep {
        max_bytes: 0,
        max_age_ms: 0,
    };
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    // The launcher is done with when `play` returns, and with it the core.
    let played = launcher.join();
    run.join().unwrap();
    keeping.join().unwrap();
    played.unwrap();
}

fn plugin(name: &str, key: &str) -> Plugin {
    Plugin {
        name: name.to_owned(),
        key: key.to_owned(),
        remembers: !key.is_empty(),
        program: Some(Program::default()),
        ..Plugin::default()
    }
}

/// The sockets of the next part that is started: the ordered one, and the urgent one to keep open.
fn starts(core: &mut UnixStream) -> (UnixStream, UnixStream) {
    let (asked, files) = started(core);
    let running = PluginStarted {
        plugin: asked.plugin,
        instance: asked.instance,
    };
    answer(core, 0, Told::PluginStarted(running));
    let [sure, urgent] = <[UnixStream; 2]>::try_from(files).unwrap();
    sure.set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    (sure, urgent)
}

#[test]
fn a_unit_is_registered_only_when_the_launcher_clearly_allows_it() {
    use adam_link::Reach as Said;

    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (mut arm, urgent) = starts(&mut core);

        // Allowed, and the lock is held for as long as the session is.
        begins(&mut arm);
        registers(&mut arm, Said::Unspecified);
        let (id, reach) = asked(&mut core);
        assert_eq!(reach, Reach::ThisMachine);
        let mut lock = answer_with_lock(&mut core, id);
        assert!(hears_of_its_unit(&mut arm).taken);
        assert!(is_held(&mut lock, SOON));

        // It begins anew: the lock goes, and the launcher is asked again.
        begins(&mut arm);
        assert!(
            !is_held(&mut lock, AT_LAST),
            "the lock of a session that is over"
        );
        registers(&mut arm, Said::ThisMachine);
        let (id, _) = asked(&mut core);
        answer(&mut core, id, checked(false, "not beside this one"));
        let refused = hears_of_its_unit(&mut arm);
        assert_eq!(
            (refused.taken, refused.text.as_str()),
            (false, "not beside this one")
        );

        // A yes without the lock that goes with it, and an answer that is none.
        for answered in [
            checked(true, ""),
            Told::PluginStarted(PluginStarted::default()),
        ] {
            begins(&mut arm);
            registers(&mut arm, Said::ThisMachine);
            let (id, _) = asked(&mut core);
            answer(&mut core, id, answered);
            assert!(!hears_of_its_unit(&mut arm).taken);
        }

        // Elsewhere there is no lock to hold.
        begins(&mut arm);
        registers(&mut arm, Said::Elsewhere);
        let (id, reach) = asked(&mut core);
        assert_eq!(reach, Reach::Elsewhere);
        answer(&mut core, id, checked(true, ""));
        assert!(hears_of_its_unit(&mut arm).taken);

        // No answer.
        begins(&mut arm);
        registers(&mut arm, Said::InBox);
        asked(&mut core);
        assert!(!hears_of_its_unit(&mut arm).taken);

        // The part is gone before the answer: a lock that still comes is let go.
        begins(&mut arm);
        registers(&mut arm, Said::ThisMachine);
        let (id, _) = asked(&mut core);
        drop((arm, urgent));
        let mut lock = answer_with_lock(&mut core, id);
        assert!(
            !is_held(&mut lock, AT_LAST),
            "the lock of a part that is gone"
        );
    });
}

#[test]
fn a_unit_outside_a_box_beside_a_brain_with_a_key_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    let parts = vec![plugin("llm", "model"), plugin("arm", "")];
    with_launcher(folder.path(), parts, |mut core| {
        let brain = starts(&mut core);
        let (mut arm, _urgent) = starts(&mut core);
        begins(&mut arm);
        registers(&mut arm, adam_link::Reach::Unspecified);
        // The launcher knows of the key, and is told that the unit is in no box.
        let (id, reach) = asked(&mut core);
        assert_eq!(reach, Reach::ThisMachine);
        answer(&mut core, id, checked(false, "a brain here holds a key"));
        assert!(!hears_of_its_unit(&mut arm).taken);
        drop(brain);
    });
}

#[test]
fn a_part_cannot_narrow_the_reach_that_the_spec_says() {
    let folder = tempfile::tempdir().unwrap();
    let arm = Plugin {
        reach: Reach::ThisMachine.into(),
        ..plugin("arm", "")
    };
    with_launcher(folder.path(), vec![arm], |mut core| {
        let (mut arm, _urgent) = starts(&mut core);
        begins(&mut arm);
        registers(&mut arm, adam_link::Reach::InBox);
        let (id, reach) = asked(&mut core);
        assert_eq!(reach, Reach::ThisMachine);
        // A yes without the lock is none for what acts on this machine.
        answer(&mut core, id, checked(true, ""));
        assert!(!hears_of_its_unit(&mut arm).taken);
    });
}

#[test]
fn a_part_that_is_lost_is_ended_and_started_again() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (mut arm, urgent) = starts(&mut core);
        begins(&mut arm);
        // Its ways close while its process goes on.
        drop((arm, urgent));
        end(&mut core);
        starts(&mut core);
    });
}

#[test]
fn the_core_ends_soon_after_its_launcher() {
    let folder = tempfile::tempdir().unwrap();
    let (went, gone) = std::sync::mpsc::channel();
    let plugins = vec![plugin("arm", ""), plugin("eye", "")];
    with_launcher(folder.path(), plugins, move |mut core| {
        let parts = [starts(&mut core), starts(&mut core)];
        let parts = parts.map(|(mut sure, urgent)| {
            begins(&mut sure);
            (sure, urgent)
        });
        drop(parts);
        // Both are told to end, and neither has.
        for _ in 0..2 {
            let (_, Request::EndPlugin(_), _) = next(&mut core) else {
                panic!("not told to end");
            };
        }
        went.send(std::time::Instant::now()).unwrap();
    });
    let since = gone.recv().unwrap().elapsed();
    assert!(since < Duration::from_secs(10), "{since:?}");
}

#[test]
fn a_part_that_never_says_hello_is_ended() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let sockets = starts(&mut core);
        end(&mut core);
        starts(&mut core);
        drop(sockets);
    });
}

#[test]
fn a_part_whose_ways_close_before_its_hello_is_ended() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        drop(starts(&mut core));
        end(&mut core);
        starts(&mut core);
    });
}
