//! A launcher that is none: it takes what the core tells it, and plays the part that it was to start.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::io::{IoSlice, PipeWriter, Read as _};
use std::mem::MaybeUninit;
use std::os::fd::AsFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use adam_conformance_link::core_side;
use adam_contract::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract::body::v1beta1::{
    ConfigureRequest, ForgetRequest, GetStatusRequest, Plugin, Spec,
};
use adam_contract::core::v1beta1::{Box as Contents, Folder, Program};
use adam_contract::launcher::v1beta2::{
    EndPlugin, LauncherToCore, Listing, PluginEnded, PluginNotStarted, PluginStarted, Reach,
    RunningPlugin, StartPlugin, UnitChecked, core_to_launcher::Request,
    launcher_to_core::Message as Told,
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
use rustix::net::{RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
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
    let (id, asked, files) = core_side::next(core).expect("the core is gone");
    (id, asked, files.into_iter().map(UnixStream::from).collect())
}

fn answer(core: &mut UnixStream, id: u64, told: Told) {
    try_answer(core, id, told).unwrap();
}

fn try_answer(core: &mut UnixStream, id: u64, told: Told) -> std::io::Result<()> {
    core_side::tell(core, id, told, None)
}

/// Ends what it is told to end, and says so.
fn end(core: &mut UnixStream) -> EndPlugin {
    let (id, Request::EndPlugin(asked), _) = next(core) else {
        panic!("not told to end");
    };
    let ended = PluginEnded {
        plugin: asked.plugin.clone(),
        instance: asked.instance.clone(),
        end: None,
    };
    // A core that stops does not wait for the answer, and may be gone.
    let _ = try_answer(core, id, Told::PluginEnded(ended));
    asked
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
        assert_eq!(end(&mut core).instance, "before");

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
        // A part whose ways close is lost, so they stay open.
        (core, first.instance, files)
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
    let (mut core, first, _files) = launcher.join().unwrap();

    // Another thing to tell it: the part that runs is ended before it is started again.
    spec.internet_limited = true;
    remote.configure(spec.encode_to_vec(), 0, Vec::new(), keep);
    assert_eq!(end(&mut core).instance, first);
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
    assert_eq!(end(&mut core).instance, first.instance);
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
    let [lock] = answer_with_locks(core, id);
    lock
}
/// Answers yes with this many locks.
fn answer_with_locks<const N: usize>(core: &mut UnixStream, id: u64) -> [UnixStream; N] {
    let pairs: [(UnixStream, UnixStream); N] = std::array::from_fn(|_| UnixStream::pair().unwrap());
    let message = LauncherToCore {
        id,
        message: Some(checked(true, "")),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).unwrap();
    let mut frame = length.to_be_bytes().to_vec();
    frame.extend_from_slice(&bytes);
    let files = pairs.each_ref().map(|(_, held)| held.as_fd());
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = SendAncillaryBuffer::new(&mut space);
    assert!(beside.push(SendAncillaryMessage::ScmRights(&files)));
    let all = [IoSlice::new(&frame)];
    let sent = sendmsg(&*core, &all, &mut beside, SendFlags::NOSIGNAL).unwrap();
    assert_eq!(sent, frame.len());
    pairs.map(|(lock, _)| lock)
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
        assert_eq!(end(&mut core).grace_ms, 10_000);
        starts(&mut core);
    });
}

#[test]
fn a_part_that_falls_silent_is_ended_at_once_with_a_second_to_end() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (mut arm, _urgent) = starts(&mut core);
        begins(&mut arm);
        let silent = Instant::now();
        assert_eq!(end(&mut core).grace_ms, 1_000);
        // With the second of grace this is within the 10 s that a part that hangs has.
        assert!(
            silent.elapsed() < Duration::from_secs(8),
            "{:?}",
            silent.elapsed()
        );
        starts(&mut core);
    });
}

/// Says that it is alive, until what this returns is dropped.
fn goes_on(part: &UnixStream) -> std::sync::mpsc::Sender<()> {
    let mut part = part.try_clone().unwrap();
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    thread::spawn(move || {
        while stopped.recv_timeout(Duration::from_millis(500))
            == Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            say(&mut part, W::Alive(Alive::default()));
        }
    });
    stop
}

#[test]
fn a_core_that_was_stopped_for_a_while_ends_no_part_that_went_on() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"));
    command.arg(folder.path()).stderr(Stdio::null());
    let mut program = command.spawn().unwrap();

    let (mut core, _) = listener.accept().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let (id, Request::List(_), _) = next(&mut core) else {
        panic!("not asked what runs");
    };
    answer(&mut core, id, Told::Listing(Listing::default()));
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![plugin("arm", ""), plugin("eye", "")],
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
    });
    let mut parts = [starts(&mut core), starts(&mut core)];
    let [arm, eye] = &mut parts;
    let alive = [arm, eye].map(|(sure, _)| {
        begins(sure);
        goes_on(sure)
    });

    let id = Pid::from_child(&program);
    kill_process(id, Signal::STOP).unwrap();
    // Longer than a part may be silent.
    thread::sleep(Duration::from_secs(8));
    kill_process(id, Signal::CONT).unwrap();
    thread::sleep(Duration::from_secs(2));

    // The first end that the core asks for is that of the part that falls silent now.
    let [arm_goes_on, eye_goes_on] = alive;
    drop(arm_goes_on);
    let silent = Instant::now();
    let ended = end(&mut core);
    program.kill().unwrap();
    program.wait().unwrap();
    assert_eq!(ended.plugin, "arm");
    assert!(
        silent.elapsed() > Duration::from_secs(2),
        "it was asked for before"
    );
    drop(eye_goes_on);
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

/// Says of a start that it runs.
fn says_started(core: &mut UnixStream, asked: &StartPlugin) {
    let running = PluginStarted {
        plugin: asked.plugin.clone(),
        instance: asked.instance.clone(),
    };
    answer(core, 0, Told::PluginStarted(running));
}

fn says_ended(core: &mut UnixStream, asked: &StartPlugin) {
    let ended = PluginEnded {
        plugin: asked.plugin.clone(),
        instance: asked.instance.clone(),
        end: None,
    };
    answer(core, 0, Told::PluginEnded(ended));
}

/// The core asks for nothing for this long, but what runs.
fn asks_for_nothing(core: &mut UnixStream, wait: Duration) {
    let since = Instant::now();
    while let Some(left) = wait
        .checked_sub(since.elapsed())
        .filter(|left| !left.is_zero())
    {
        core.set_read_timeout(Some(left)).unwrap();
        let there = rustix::net::recv(&*core, &mut [0_u8], RecvFlags::PEEK);
        if there.is_err() {
            break;
        }
        let (id, Request::List(_), _) = request(core) else {
            panic!("asked for something");
        };
        answer(core, id, Told::Listing(Listing::default()));
    }
    core.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
}

#[test]
fn what_the_launcher_ended_by_itself_is_started_again_at_once() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (first, _files) = started(&mut core);
        says_started(&mut core, &first);

        let since = Instant::now();
        says_ended(&mut core, &first);
        // The core drops the one that is gone, which tells the launcher to end it.
        assert_eq!(end(&mut core).instance, first.instance);
        let (second, _files) = started(&mut core);
        assert!(since.elapsed() < Duration::from_secs(3));
        assert_ne!(second.instance, first.instance);

        // Late news of the one before changes nothing.
        says_ended(&mut core, &first);
        asks_for_nothing(&mut core, Duration::from_secs(2));

        // One that did not start is started again too, after a wait.
        let since = Instant::now();
        let not = PluginNotStarted {
            plugin: second.plugin.clone(),
            instance: second.instance.clone(),
            reason: "no".to_owned(),
        };
        answer(&mut core, 0, Told::PluginNotStarted(not));
        assert_eq!(end(&mut core).instance, second.instance);
        started(&mut core);
        assert!(since.elapsed() >= Duration::from_secs(1));
    });
}

#[test]
fn the_time_for_the_hello_begins_when_the_part_is_first_said_to_run() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (first, _files) = started(&mut core);
        // Longer than the time for the hello, which has not begun.
        asks_for_nothing(&mut core, Duration::from_secs(11));

        says_started(&mut core, &first);
        let since = Instant::now();
        asks_for_nothing(&mut core, Duration::from_secs(6));
        says_started(&mut core, &first);
        end(&mut core);
        // Counted from the second time, it would be 16 s at least.
        assert!(since.elapsed() < Duration::from_millis(15_500));
    });
}

#[test]
fn a_unit_that_is_allowed_with_two_locks_is_refused() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (mut arm, _urgent) = starts(&mut core);
        begins(&mut arm);
        registers(&mut arm, adam_link::Reach::ThisMachine);
        let (id, _) = asked(&mut core);
        let mut locks: [UnixStream; 2] = answer_with_locks(&mut core, id);
        assert!(!hears_of_its_unit(&mut arm).taken);
        for lock in &mut locks {
            assert!(!is_held(lock, AT_LAST), "a lock of a unit that is refused");
        }

        // With one it is registered.
        begins(&mut arm);
        registers(&mut arm, adam_link::Reach::ThisMachine);
        let (id, _) = asked(&mut core);
        let mut lock = answer_with_lock(&mut core, id);
        assert!(hears_of_its_unit(&mut arm).taken);
        assert!(is_held(&mut lock, SOON));
    });
}

#[test]
fn a_yes_that_comes_after_the_core_has_refused_leaves_no_lock() {
    let folder = tempfile::tempdir().unwrap();
    with_launcher(folder.path(), vec![plugin("arm", "")], |mut core| {
        let (mut arm, _urgent) = starts(&mut core);
        begins(&mut arm);
        registers(&mut arm, adam_link::Reach::ThisMachine);
        let (id, _) = asked(&mut core);
        // The core waits no longer than this.
        assert!(!hears_of_its_unit(&mut arm).taken);

        let mut lock = answer_with_lock(&mut core, id);

        assert!(!is_held(&mut lock, AT_LAST), "the lock of a refused unit");
    });
}

#[test]
fn a_mistyped_folder_becomes_no_body() {
    let above = tempfile::tempdir().unwrap();
    let mistyped = above.path().join("mistyped");

    let out = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"))
        .arg(&mistyped)
        .output()
        .unwrap();

    assert!(!out.status.success());
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(said.contains("mistyped"), "{said}");
    assert!(!mistyped.exists());
}

/// The core ends the session of a brain whose conversation is forgotten, and the brain ends then, as one made with the
/// SDK does. However often that comes, it is started again at once.
#[test]
fn a_brain_that_is_forgotten_often_is_started_again_at_once_each_time() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("launcher.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_adam-core-linux"));
    let mut program = command.arg(folder.path()).spawn().unwrap();
    let (mut core, _) = listener.accept().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(20)))
        .unwrap();
    let (id, Request::List(_), _) = next(&mut core) else {
        panic!("not asked what runs");
    };
    answer(&mut core, id, Told::Listing(Listing::default()));

    let address = format!("unix:{}", folder.path().join("body.sock").display());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let mut client = runtime.block_on(async {
        loop {
            if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
                return client;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![plugin("llm", "model")],
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 0,
    };
    runtime.block_on(client.configure(configure)).unwrap();

    let (mut brain, mut files) = started(&mut core);
    for round in 0..4 {
        speaks(&files);
        let mut client = client.clone();
        let forgets = runtime.spawn(async move {
            let request = ForgetRequest {
                key: format!("k{round}"),
                brain: "llm".to_owned(),
            };
            client.forget(request).await.unwrap();
        });
        let mut sure = files[0].try_clone().unwrap();
        sure.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        while !matches!(read_word(&mut sure, 1 << 20).unwrap().word, Some(W::Bye(_))) {}

        says_ended(&mut core, &brain);
        let since = Instant::now();
        assert_eq!(end(&mut core).instance, brain.instance);
        (brain, files) = started(&mut core);
        // Counted as a fault, the third would wait 2 s.
        let waited = since.elapsed();
        assert!(waited < Duration::from_millis(900), "{round}: {waited:?}");
        runtime.block_on(forgets).unwrap();
    }
    program.kill().unwrap();
    program.wait().unwrap();
}
