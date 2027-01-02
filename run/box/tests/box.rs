//! Boxes made for real. This program is their supervisor, as the launcher's is, and a program in
//! them, so it runs its tests itself.

#![expect(
    unsafe_code,
    reason = "a program in a box asks the kernel for what no program should get"
)]
#![expect(
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails when it cannot set itself up"
)]

use std::fs::{File, OpenOptions};
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsFd;
use std::os::linux::net::SocketAddrExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use compare::{
    a_program_finds_what_it_finds_in_a_box_of_the_go_one,
    bubblewrap_is_told_and_handed_what_the_go_one_is,
};

use adam_box::{
    BoxError, Cause, Content, End, Maker, Mount, Output, Record, RecordError, Spec, State, Status,
    Tools, VERB,
};
use nix::sys::signal::Signal;
use rustix::fs::{FlockOperation, OFlags, flock};
use rustix::process::{Resource, getrlimit, setrlimit};
use tempfile::TempDir;

#[path = "box/compare.rs"]
mod compare;
#[path = "box/probe.rs"]
mod probe;

const PATIENCE: Duration = Duration::from_secs(20);

/// Where a box has the program that makes it, which is this test.
const SUPERVISOR_PATH: &str = "/run/adam/supervisor";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some(VERB) => std::process::exit(adam_box::supervise()),
        Some("probe") => std::process::exit(probe::probe(&args[1..])),
        Some("launch-and-stay") => launch_and_stay(&args[1..]),
        _ => run_tests(&args),
    }
}

macro_rules! tests {
    ($($name:ident,)*) => {
        const TESTS: &[(&str, fn())] = &[$((stringify!($name), $name),)*];
    };
}

tests! {
    tells_how_its_program_ended,
    keeps_the_first_output_and_counts_the_rest,
    ends_with_all_its_processes,
    starts_nothing_where_it_cannot,
    its_program_has_no_descriptor_but_its_own,
    its_program_takes_nothing_from_the_supervisor,
    no_signal_from_inside_brings_the_supervisor_down,
    its_supervisor_has_one_thread_and_takes_no_signal_but_of_a_child,
    is_never_taken_for_lost_while_it_runs,
    its_programs_have_the_default_for_every_signal,
    an_end_that_nobody_saw_is_lost,
    a_signal_reaches_every_process_and_its_reason_is_kept,
    a_signal_kills_what_is_left_also_what_was_stopped,
    a_signal_of_a_box_that_has_ended_changes_nothing,
    a_supervisor_that_comes_late_starts_nothing,
    has_no_network_and_no_socket_of_the_machine,
    gateway,
    the_gateway_takes_more_connections_than_the_soft_limit_holds,
    its_program_writes_only_where_it_may,
    its_program_has_the_rights_of_nobody_else,
    every_process_has_core_dumps_off,
    its_program_has_no_key_of_the_person,
    makes_only_sockets_that_its_walls_hold,
    takes_no_system_call_of_another_architecture,
    its_program_sets_no_limit_of_the_supervisor,
    its_supervisor_is_no_file_of_the_box,
    holds_what_it_is_given_to_hold,
    ends_whoever_else_has_its_output,
    tells_its_end_also_when_the_output_is_not_on_the_disk,
    holds_its_memory,
    its_programs_end_before_the_supervisor,
    its_end_for_want_of_memory_is_known_without_the_supervisor,
    refuses_a_limit_that_it_cannot_hold,
    starts_nothing_that_path_leads_to,
    has_its_weight_and_a_limit_on_processes,
    a_box_outlives_a_launcher_that_is_killed_and_the_next_one_learns_its_end,
    bubblewrap_is_told_and_handed_what_the_go_one_is,
    a_program_finds_what_it_finds_in_a_box_of_the_go_one,
}

/// Runs the tests whose name has one of the words, several at a time.
fn run_tests(args: &[String]) {
    let words: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let chosen: Vec<_> = TESTS
        .iter()
        .filter(|(name, _)| words.is_empty() || words.iter().any(|word| name.contains(*word)))
        .collect();
    if args.iter().any(|arg| arg == "--list") {
        for (name, _) in chosen {
            println!("{name}: test");
        }
        return;
    }
    let mut failed = Vec::new();
    for some in chosen.chunks(6) {
        let running: Vec<_> = some
            .iter()
            .map(|&&(name, test)| (name, std::thread::spawn(test)))
            .collect();
        for (name, test) in running {
            let result = test.join();
            println!(
                "test {name} ... {}",
                if result.is_ok() { "ok" } else { "FAILED" }
            );
            if result.is_err() {
                failed.push(name);
            }
        }
    }
    println!(
        "\ntest result: {} passed; {} failed",
        chosen.len() - failed.len(),
        failed.len()
    );
    if !failed.is_empty() {
        println!("failed: {}", failed.join(", "));
        std::process::exit(1);
    }
}

fn session() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    std::env::vars_os().collect()
}

fn maker_with(mut tools: Tools) -> Maker {
    // make package-apparmor names that of the package.
    if tools.bubblewrap.is_none() {
        tools.bubblewrap = std::env::var_os("ADAM_BWRAP").map(PathBuf::from);
    }
    if tools.session.is_empty() {
        tools.session = session();
    }
    Maker::new(tools).expect("a maker")
}

fn maker() -> Maker {
    maker_with(Tools::default())
}

fn probing(args: &[&str]) -> Vec<String> {
    words(&[&[SUPERVISOR_PATH, "probe"], args].concat())
}

fn words(words: &[&str]) -> Vec<String> {
    words.iter().map(|&word| word.to_owned()).collect()
}

fn shell(script: &str) -> Vec<String> {
    words(&["sh", "-c", script])
}

fn command(command: Vec<String>) -> Spec<'static> {
    Spec {
        command,
        ..Spec::default()
    }
}

/// A folder as a box is given it.
fn folder(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::PATH.bits().cast_signed())
        .open(path)
        .expect("open a folder")
}

fn open<'a>(target: &str, file: &'a File, writable: bool) -> Mount<'a> {
    Mount {
        target: target.to_owned(),
        content: Content::Open {
            file: file.as_fd(),
            writable,
        },
    }
}

fn temporary() -> TempDir {
    tempfile::tempdir().expect("a folder")
}

/// A box that was started, with the file of its output.
struct Started {
    record: Record,
    output: PathBuf,
    changed: mpsc::Receiver<()>,
    ended: mpsc::Receiver<()>,
    _folder: TempDir,
}

impl Drop for Started {
    fn drop(&mut self) {
        let _ = self.record.kill();
    }
}

/// Starts a box whose record and output are in a folder of their own.
fn start(spec: Spec<'_>) -> Started {
    let at = temporary();
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let path = at.path().join("output");
    let output = File::create(&path).expect("the output");
    let null = File::open("/dev/null").expect("null");
    let mut spec: Spec<'_> = spec;
    spec.inherit = vec![null.as_fd()];
    spec.output = Some(Output {
        file: output.as_fd(),
        most: spec.output.map_or(1 << 20, |output| output.most),
    });
    if spec.directory.is_empty() {
        spec.directory = "/tmp".to_owned();
    }
    if spec.environment.is_empty() {
        spec.environment = words(&["PATH=/usr/bin:/bin"]);
    }
    let (changed, ended) = launch(&maker(), &record, &spec);
    Started {
        record,
        output: path,
        changed,
        ended,
        _folder: at,
    }
}

fn launch(
    maker: &Maker,
    record: &Record,
    spec: &Spec<'_>,
) -> (mpsc::Receiver<()>, mpsc::Receiver<()>) {
    let (change, changed) = mpsc::channel();
    let (end, ended) = mpsc::channel();
    maker
        .start(
            record,
            spec,
            move || {
                let _ = change.send(());
            },
            move |watched| {
                watched.expect("watch the box");
                let _ = end.send(());
            },
        )
        .expect("start a box");
    (changed, ended)
}

impl Started {
    fn wait(&self) -> State {
        self.ended
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("the box did not end: {}", self.record.notes()));
        self.state()
    }

    fn state(&self) -> State {
        self.record.state().expect("the state")
    }

    fn running(&self) {
        self.changed
            .recv_timeout(PATIENCE)
            .unwrap_or_else(|_| panic!("the program did not start: {}", self.record.notes()));
        assert_eq!(self.state().status, Status::Running);
    }

    fn printed(&self) -> String {
        std::fs::read_to_string(&self.output).expect("read the output")
    }

    /// Waits for a program that ends with status 0 and returns what it printed.
    fn succeeded(&self) -> String {
        let state = self.wait();
        assert_eq!(state, ended(End::Exited(0)), "{}", self.printed());
        self.printed()
    }
}

fn ended(end: End) -> State {
    State {
        status: Status::Ended { end, dropped: 0 },
        why: String::new(),
    }
}

fn eventually(mut done: impl FnMut() -> bool) {
    let started = Instant::now();
    while !done() {
        assert!(started.elapsed() < PATIENCE, "it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn tells_how_its_program_ended() {
    for (script, end) in [
        ("exit 7", End::Exited(7)),
        ("exit 137", End::Exited(137)),
        ("kill -TERM $$", End::Signalled(15)),
    ] {
        assert_eq!(start(command(shell(script))).wait(), ended(end), "{script}");
    }
}

fn keeps_the_first_output_and_counts_the_rest() {
    let mut spec = command(shell("printf 0123456789; printf abc >&2"));
    let any = File::open("/dev/null").expect("null");
    spec.output = Some(Output {
        file: any.as_fd(),
        most: 11,
    });
    let started = start(spec);
    let status = Status::Ended {
        end: End::Exited(0),
        dropped: 2,
    };
    assert_eq!(started.wait().status, status);
    assert_eq!(started.printed(), "0123456789a");
}

fn ends_with_all_its_processes() {
    // A process that left the session and the group holds the output open, so the box ends only with
    // it.
    let started = start(command(shell("setsid sleep 600 & echo left")));
    assert_eq!(started.succeeded(), "left\n");
}

fn starts_nothing_where_it_cannot() {
    let refused = |spec: Spec<'_>| match start(spec).wait().status {
        Status::NotStarted { cause, reason } => (cause, reason),
        status => panic!("{status:?}"),
    };
    let mut spec = command(words(&["true"]));
    spec.directory = "/nowhere".to_owned();
    assert_eq!(refused(spec).0, Cause::Folder);
    let mut spec = command(words(&["true"]));
    spec.start_within = Some(Duration::from_nanos(1));
    assert_eq!(refused(spec).0, Cause::Expired);
    let (_, reason) = refused(command(words(&["no-such-program"])));
    assert!(reason.contains("no-such-program"), "{reason}");
}

fn its_program_has_no_descriptor_but_its_own() {
    let at = temporary();
    let work = folder(at.path());
    let held = File::create(at.path().join("held")).expect("a file");
    let mut spec = command(probing(&["descriptors"]));
    spec.held = vec![held.as_fd()];
    spec.mounts = vec![
        open("/work", &work, true),
        Mount {
            target: "/run/data".to_owned(),
            content: Content::Data(b"x".to_vec()),
        },
    ];
    let printed = start(spec).succeeded();
    let lines: Vec<&str> = printed.lines().collect();
    assert_eq!(lines.len(), 3, "{printed}");
    assert_eq!(lines[0], "0 /dev/null");
    assert!(lines[1].starts_with("1 pipe:"), "{printed}");
    assert!(lines[2].starts_with("2 pipe:"), "{printed}");
}

fn its_program_takes_nothing_from_the_supervisor() {
    let started = start(command(probing(&["steal", "1"])));
    assert_eq!(
        started.succeeded(),
        "",
        "ways to the supervisor that worked"
    );
    // The control: each way works on a process that does not keep to itself.
    let printed = start(command(probing(&["steal-from-a-child"]))).succeeded();
    for way in [
        "list /proc/pid/fd",
        "open /proc/pid/fd",
        "open /proc/pid/mem",
        "read /proc/pid/environ",
        "follow /proc/pid/cwd",
        "pidfd_getfd",
        "process_vm_readv",
        "ptrace",
    ] {
        assert!(printed.contains(way), "{way}: {printed}");
    }
}

fn no_signal_from_inside_brings_the_supervisor_down() {
    let mut spec = command(words(&["sh", "-c", r#""$@"; exit 3"#, "sh"]));
    spec.command.extend(probing(&["signal-the-first"]));
    let started = start(spec);
    assert_eq!(started.wait(), ended(End::Exited(3)));
    assert_eq!(started.printed(), "still here\n");
    // What could end the first process would do so only at some moments, so many boxes try many times.
    let boxes: Vec<_> = (0..8)
        .map(|_| start(command(probing(&["flood-the-first"]))))
        .collect();
    for started in boxes {
        assert_eq!(started.succeeded(), "still here\n");
    }
}

fn its_supervisor_has_one_thread_and_takes_no_signal_but_of_a_child() {
    let at = temporary();
    let _listener = UnixListener::bind(at.path().join("s")).expect("listen");
    let mounted = folder(at.path());
    // After a connection through the gateway, which the supervisor passes on.
    let script =
        "exec 3<>/dev/tcp/127.0.0.1/3128; sleep 0.2; grep -E '^(Threads|SigCgt):' /proc/1/status";
    let mut spec = command(words(&["bash", "-c", script]));
    spec.gateway = Some("/run/gateway/s".to_owned());
    spec.mounts = vec![open("/run/gateway", &mounted, false)];
    assert_eq!(
        start(spec).succeeded(),
        "Threads:\t1\nSigCgt:\t0000000000010000\n"
    );
}

fn is_never_taken_for_lost_while_it_runs() {
    // A supervisor that let go of its lock too early would show for some milliseconds only, so nothing
    // here waits between two looks.
    let threads: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(|| {
                for _ in 0..15 {
                    let started = start(command(words(&["echo", "hi"])));
                    let since = Instant::now();
                    let state = loop {
                        let state = started.state();
                        if matches!(state.status, Status::Ended { .. }) {
                            break state;
                        }
                        assert!(since.elapsed() < PATIENCE, "{}", started.record.notes());
                    };
                    assert_eq!(state, ended(End::Exited(0)));
                    started.wait();
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().expect("a box was taken for lost");
    }
}

fn its_programs_have_the_default_for_every_signal() {
    let printed = start(command(words(&["cat", "/proc/self/status"]))).succeeded();
    for set in ["SigBlk", "SigIgn", "SigCgt"] {
        let line = format!("{set}:\t{}\n", "0".repeat(16));
        assert!(printed.contains(&line), "{printed}");
    }
}

fn an_end_that_nobody_saw_is_lost() {
    let started = start(command(words(&["sleep", "600"])));
    started.running();
    started.record.kill().expect("kill");
    assert_eq!(started.wait(), ended(End::Lost));
}

fn a_signal_reaches_every_process_and_its_reason_is_kept() {
    let started = start(command(shell(
        "trap 'echo asked; exit 4' TERM; sleep 600 & wait",
    )));
    started.running();
    // The trap is there when the shell sleeps, which nothing tells, so the signal goes until it is
    // seen.
    eventually(|| {
        started
            .record
            .signal(Signal::SIGTERM as i32, Duration::ZERO, "cancel")
            .expect("signal");
        std::thread::sleep(Duration::from_millis(50));
        matches!(started.state().status, Status::Ended { .. })
    });
    assert_eq!(started.wait().why, "cancel");
}

fn a_signal_kills_what_is_left_also_what_was_stopped() {
    let started = start(command(shell("trap '' TERM; echo ready; kill -STOP $$")));
    eventually(|| started.printed() == "ready\n");
    started
        .record
        .signal(Signal::SIGTERM as i32, Duration::from_millis(300), "halt")
        .expect("signal");
    let want = State {
        why: "halt".to_owned(),
        ..ended(End::Signalled(9))
    };
    assert_eq!(started.wait(), want);
}

fn a_signal_of_a_box_that_has_ended_changes_nothing() {
    let started = start(command(words(&["true"])));
    started.wait();
    started
        .record
        .signal(Signal::SIGTERM as i32, Duration::ZERO, "cancel")
        .expect("signal");
    assert_eq!(started.state(), ended(End::Exited(0)));
}

fn a_supervisor_that_comes_late_starts_nothing() {
    let at = temporary();
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let want = record
        .settle(Cause::Cancelled, "a stop came first")
        .expect("settle");
    let work = temporary();
    let mounted = folder(work.path());
    let mut spec = command(words(&["touch", "/work/ran"]));
    spec.environment = words(&["PATH=/usr/bin"]);
    spec.directory = "/".to_owned();
    spec.mounts = vec![open("/work", &mounted, true)];
    let (_changed, ended) = launch(&maker(), &record, &spec);
    ended.recv_timeout(PATIENCE).expect("the box ends");
    assert!(!work.path().join("ran").exists());
    assert_eq!(record.state().expect("the state"), want);
    assert!(matches!(
        Record::make(record.path()),
        Err(RecordError::Exists)
    ));
}

fn has_no_network_and_no_socket_of_the_machine() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let address = listener.local_addr().expect("the address").to_string();
    let name = format!("adam-box-test-{}", std::process::id());
    let abstract_name = std::os::unix::net::SocketAddr::from_abstract_name(&name).expect("a name");
    let _abstract = UnixListener::bind_addr(&abstract_name).expect("listen");
    TcpStream::connect(address.parse::<SocketAddr>().expect("the address"))
        .expect("the control: outside a box it is reached");
    UnixStream::connect_addr(&abstract_name).expect("the control: outside a box it is reached");
    for (kind, to) in [("tcp", address.as_str()), ("abstract", name.as_str())] {
        let started = start(command(probing(&["dial", kind, to])));
        assert_eq!(
            started.wait(),
            ended(End::Exited(1)),
            "{kind}: {}",
            started.printed()
        );
    }
}

fn gateway() {
    let at = temporary();
    let listener = UnixListener::bind(at.path().join("s")).expect("listen");
    let reached = std::thread::spawn(move || {
        let (mut connection, _) = listener.accept().expect("accept");
        let mut bytes = [0; 5];
        connection.read_exact(&mut bytes).expect("read");
        connection.write_all(b"back").expect("write");
        bytes
    });
    let mounted = folder(at.path());
    let script = "exec 3<>/dev/tcp/127.0.0.1/3128; printf hello >&3; cat <&3";
    let mut spec = command(words(&["bash", "-c", script]));
    spec.gateway = Some("/run/gateway/s".to_owned());
    spec.mounts = vec![open("/run/gateway", &mounted, false)];
    assert_eq!(start(spec).succeeded(), "back");
    assert_eq!(&reached.join().expect("the gateway"), b"hello");
}

/// More connections than the soft limit that a supervisor starts with lets it pass on, each of which
/// takes two of its files.
fn the_gateway_takes_more_connections_than_the_soft_limit_holds() {
    let at = temporary();
    let listener = UnixListener::bind(at.path().join("s")).expect("listen");
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.expect("accept");
            std::thread::spawn(move || {
                let mut byte = [0];
                while connection.read_exact(&mut byte).is_ok() {
                    connection.write_all(&byte).expect("write");
                }
            });
        }
    });
    let before = getrlimit(Resource::Nofile);
    let mut usual = before;
    usual.current = Some(1024);
    setrlimit(Resource::Nofile, usual).expect("the usual limit");
    let mounted = folder(at.path());
    let mut spec = command(probing(&["connections", "700"]));
    spec.gateway = Some("/run/gateway/s".to_owned());
    spec.mounts = vec![open("/run/gateway", &mounted, false)];
    let printed = start(spec).succeeded();
    setrlimit(Resource::Nofile, before).expect("the limit as it was");
    assert_eq!(
        printed,
        "Max open files 1024\nall 700, and one after them\n"
    );
}

fn its_program_writes_only_where_it_may() {
    let (yes, no) = (temporary(), temporary());
    let (writable, read_only) = (folder(yes.path()), folder(no.path()));
    let script = r#"for f in /work/f /tmp/f /dev/shm/f; do echo x > $f || echo "refused $f"; done
for f in /look/f /f /etc/f /usr/f /dev/f /run/f; do echo x > $f && echo "written $f"; done; true"#;
    let mut spec = command(shell(script));
    spec.mounts = vec![
        open("/work", &writable, true),
        open("/look", &read_only, false),
        Mount {
            target: "/run/x".to_owned(),
            content: Content::Data(b"x".to_vec()),
        },
    ];
    let printed = start(spec).succeeded();
    assert!(
        !printed.contains("written") && !printed.contains("refused"),
        "{printed}"
    );
    assert!(yes.path().join("f").exists());
}

fn its_program_has_the_rights_of_nobody_else() {
    let script = "unshare -U true && echo a new namespace; \
        grep -E '^(CapEff|CapPrm|CapBnd|NoNewPrivs)' /proc/self/status; umask";
    let printed = start(command(shell(script))).succeeded();
    assert!(!printed.contains("a new namespace"), "{printed}");
    assert_eq!(
        printed.matches(":\t0000000000000000").count(),
        3,
        "{printed}"
    );
    assert!(printed.contains("NoNewPrivs:\t1"), "{printed}");
    assert!(printed.contains("0022"), "{printed}");
}

fn every_process_has_core_dumps_off() {
    // Of this test too, since a limit that is 0 already proves nothing.
    let mut limit = getrlimit(Resource::Core);
    limit.current = limit.maximum;
    assert_ne!(limit.current, Some(0));
    setrlimit(Resource::Core, limit).expect("allow core dumps");
    let printed = start(command(probing(&["limits"]))).succeeded();
    assert_eq!(printed, "Max core file size 0 0 bytes\n");
}

fn its_program_has_no_key_of_the_person() {
    let name = format!("adam-box-test-{}", std::process::id());
    let keys = probe::Keys::add(&name).expect("keys of the test");
    let args = probing(&["key", &name, &keys.of_the_user.to_string()]);
    let outside = Command::new(std::env::current_exe().expect("this program"))
        .args(&args[1..])
        .output()
        .expect("run");
    assert_eq!(
        String::from_utf8_lossy(&outside.stdout),
        "session: of the session\nuser: of the user\nnamed in /proc/keys\n",
        "the control: outside a box each way works"
    );
    assert_eq!(start(command(args)).succeeded(), "");
}

fn makes_only_sockets_that_its_walls_hold() {
    let printed = start(command(probing(&["sockets"]))).succeeded();
    let mut want = String::new();
    for family in adam_box::FAMILIES {
        want += &format!("{family} false false\n");
    }
    for family in [libc::AF_PACKET, libc::AF_VSOCK] {
        want += &format!("{family} true true\n");
    }
    assert_eq!(printed, want + "io_uring true\n");
}

fn takes_no_system_call_of_another_architecture() {
    // Only amd64 has other numbers that this can try.
    if !cfg!(target_arch = "x86_64") {
        return;
    }
    for kind in ["32-bit", "x32"] {
        let outside = Command::new(std::env::current_exe().expect("this program"))
            .args(["probe", "other-numbers", kind])
            .output()
            .expect("run");
        if outside.status.code() != Some(3) {
            println!("this kernel does not take {kind} calls outside a box either");
            continue;
        }
        let printed = start(command(probing(&["other-numbers", kind]))).succeeded();
        assert_eq!(
            printed, "true\n",
            "it is not said that there is no such call"
        );
    }
}

fn its_program_sets_no_limit_of_the_supervisor() {
    let printed = start(command(probing(&["limit-the-first"]))).succeeded();
    assert_eq!(printed, "true\n".repeat(6));
}

fn its_supervisor_is_no_file_of_the_box() {
    // A folder that takes the place at which the launcher's program is on the machine.
    let own = std::env::current_exe().expect("this program");
    let (name, parent) = (
        own.file_name().expect("a name"),
        own.parent().expect("a folder"),
    );
    let (at, work) = (temporary(), temporary());
    let script = "#!/bin/sh\necho x > /work/taken\n";
    std::fs::write(at.path().join(name), script).expect("write");
    let (mounted, worked) = (folder(at.path()), folder(work.path()));
    let mut spec = command(words(&["echo", "hi"]));
    spec.mounts = vec![
        open("/work", &worked, true),
        open(parent.to_str().expect("a path"), &mounted, true),
    ];
    assert_eq!(start(spec).succeeded(), "hi\n");
    assert!(!work.path().join("taken").exists());

    let maker = maker();
    for target in [
        "/",
        "/run",
        "/run/adam",
        SUPERVISOR_PATH,
        "/run/adam/supervisor/x",
        "/work/../run",
        "work",
    ] {
        let record = Record::make(at.path().join(target.replace('/', "-") + ".1")).expect("record");
        let mut spec = command(words(&["true"]));
        spec.mounts = vec![open(target, &mounted, true)];
        let started = maker.start(&record, &spec, || {}, |_| {});
        assert!(matches!(started, Err(BoxError::Spec(_))), "{target}");
    }
}

fn holds_what_it_is_given_to_hold() {
    let at = temporary();
    let path = at.path().join("lock");
    let free = || {
        let file = File::create(&path).expect("open");
        flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok()
    };
    let held = File::create(&path).expect("open");
    flock(&held, FlockOperation::LockShared).expect("lock");
    let mut spec = command(words(&["sleep", "600"]));
    spec.held = vec![held.as_fd()];
    let started = start(spec);
    drop(held);
    started.running();
    for _ in 0..50 {
        assert!(!free(), "the box let go of it");
        std::thread::sleep(Duration::from_millis(10));
    }
    started.record.kill().expect("kill");
    started.wait();
    assert!(free(), "the control");
}

fn ends_whoever_else_has_its_output() {
    let at = temporary();
    let listener = UnixListener::bind(at.path().join("s")).expect("listen");
    let mounted = folder(at.path());
    let mut spec = command(probing(&["hand-over", "/work/s"]));
    spec.mounts = vec![open("/work", &mounted, false)];
    let started = start(spec);
    let (connection, _) = listener.accept().expect("accept");
    let _taken = probe::receive_descriptor(&connection).expect("the output of the program");
    assert_eq!(started.succeeded(), "before\n");
}

fn tells_its_end_also_when_the_output_is_not_on_the_disk() {
    // The kernel brings nothing of it to a disk, and says so.
    let output = OpenOptions::new()
        .write(true)
        .open("/dev/null")
        .expect("null");
    assert!(output.sync_all().is_err(), "the control");
    let at = temporary();
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let mut spec = command(shell("echo x; exit 5"));
    spec.environment = words(&["PATH=/usr/bin"]);
    spec.directory = "/tmp".to_owned();
    spec.inherit = vec![output.as_fd()];
    spec.output = Some(Output {
        file: output.as_fd(),
        most: 10,
    });
    let (_changed, done) = launch(&maker(), &record, &spec);
    done.recv_timeout(PATIENCE).expect("the box ends");
    assert_eq!(record.state().expect("the state"), ended(End::Exited(5)));
}

const LIMIT: Option<std::num::NonZeroU64> = std::num::NonZeroU64::new(64 << 20);

fn limited(script: &str) -> Spec<'static> {
    Spec {
        max_memory: LIMIT,
        ..command(shell(script))
    }
}

fn holds_its_memory() {
    let killed = End::Signalled(9);
    let cases: [(&str, &[End]); 6] = [
        // The kernel may end the shell too.
        ("head -c 300M /dev/zero | tail", &[End::Exited(137), killed]),
        ("head -c 300M /dev/zero > /dev/shm/f", &[End::Exited(1)]),
        ("head -c 300M /dev/zero > /tmp/f", &[End::Exited(1)]),
        (
            "head -c 300M /dev/zero > /tmp/f; head -c 300M /dev/zero > /dev/shm/f",
            &[End::Exited(1)],
        ),
        (
            "for n in 1 2 3 4 5 6 7 8; do head -c 300M /dev/zero | tail & done; wait",
            &[End::Exited(0), killed],
        ),
        ("head -c 30M /dev/zero > /tmp/f", &[End::Exited(0)]),
    ];
    let boxes: Vec<_> = cases
        .iter()
        .map(|(script, want)| (script, want, start(limited(script))))
        .collect();
    for (script, want, started) in boxes {
        let state = started.wait();
        let Status::Ended { end, .. } = state.status else {
            panic!("{script}: {state:?} {}", started.record.notes());
        };
        assert!(
            want.contains(&end),
            "{script}: {end:?} {}",
            started.printed()
        );
    }
}

fn its_programs_end_before_the_supervisor() {
    // The supervisor takes its own score back just after the start.
    let script = r#"n=0; while [ $n -lt 500 ] && [ "$(cat /proc/1/oom_score_adj)" = 1000 ]; do n=$((n+1)); sleep 0.01; done
cat /proc/self/oom_score_adj /proc/1/oom_score_adj"#;
    let printed = start(limited(script)).succeeded();
    let scores: Vec<i32> = printed
        .split_whitespace()
        .map(|score| score.parse().expect("a score"))
        .collect();
    assert_eq!(scores.len(), 2, "{printed}");
    assert_eq!(scores[0], 1000);
    assert!(scores[1] < 1000, "{printed}");
}

fn its_end_for_want_of_memory_is_known_without_the_supervisor() {
    // The kernel tells of what it ended some milliseconds later, as it does so at most a hundred times
    // a second.
    let cases = [
        (
            "head -c 300M /dev/zero | tail; sleep 0.5; echo; sleep 600",
            End::Signalled(9),
        ),
        // The control: when it ended nothing.
        ("echo; sleep 600", End::Lost),
    ];
    for (script, want) in cases {
        // The kernel may end the shell too, and then the supervisor tells that end itself.
        let mut tries = 0;
        let started = loop {
            let started = start(limited(script));
            let since = Instant::now();
            let printed = loop {
                if started.ended.recv_timeout(Duration::from_millis(5)).is_ok() {
                    break false;
                }
                if !started.printed().is_empty() {
                    break true;
                }
                assert!(since.elapsed() < PATIENCE, "{}", started.record.notes());
            };
            if printed {
                break started;
            }
            tries += 1;
            assert!(tries < 50, "{script}: the shell was ended each time");
        };
        // As the kernel does when it ends the supervisor too.
        started.record.kill().expect("kill");
        assert_eq!(started.wait(), ended(want), "{script}");
        // It is on the disk, for the next launcher too.
        assert_eq!(started.state(), ended(want), "{script}");
    }
}

fn refuses_a_limit_that_it_cannot_hold() {
    let at = temporary();
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let without = maker_with(Tools {
        systemd_run: Some("/usr/bin/false".into()),
        ..Tools::default()
    });
    assert!(without.no_groups().is_some());
    let mut spec = command(words(&["true"]));
    spec.max_memory = LIMIT;
    let refused = without.start(&record, &spec, || {}, |_| {});
    assert!(matches!(refused, Err(BoxError::NoLimits)));
    // The control: one without a limit starts.
    let null = File::open("/dev/null").expect("null");
    spec.max_memory = None;
    spec.environment = words(&["PATH=/usr/bin:/bin"]);
    spec.directory = "/tmp".to_owned();
    spec.inherit = vec![null.as_fd(); 3];
    let (_changed, done) = launch(&without, &record, &spec);
    done.recv_timeout(PATIENCE).expect("the box ends");
    assert_eq!(record.state().expect("the state"), ended(End::Exited(0)));
}

fn starts_nothing_that_path_leads_to() {
    let at = temporary();
    let taken = at.path().join("taken");
    for name in ["bwrap", "systemd-run", "busctl", "true"] {
        let script = format!("#!/bin/sh\necho \"$0\" >> {}\n", taken.display());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(at.path().join(name))
            .expect("a program");
        file.write_all(script.as_bytes()).expect("write");
    }
    let mut led = session();
    for (name, value) in &mut led {
        if name == "PATH" {
            let mut first = at.path().as_os_str().to_owned();
            first.push(":");
            first.push(&value);
            *value = first;
        }
    }
    let maker = maker_with(Tools {
        session: led,
        ..Tools::default()
    });
    let mut other = Command::new("/usr/bin/sleep")
        .arg("600")
        .spawn()
        .expect("sleep");
    // Where this test is in a service, that is left where it is.
    let _ = maker.weigh(other.id(), "adam-test", 100);
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let mut spec = command(words(&["/usr/bin/true"]));
    spec.directory = "/tmp".to_owned();
    let (_changed, done) = launch(&maker, &record, &spec);
    done.recv_timeout(PATIENCE).expect("the box ends");
    let _ = other.kill();
    let _ = other.wait();
    assert_eq!(record.state().expect("the state"), ended(End::Exited(0)));
    assert!(!taken.exists());
    let relative = Maker::new(Tools {
        bubblewrap: Some("bwrap".into()),
        ..Tools::default()
    });
    let said = relative.expect_err("a relative path").to_string();
    assert!(said.contains("not an absolute path"), "{said}");
}

fn has_its_weight_and_a_limit_on_processes() {
    let mut spec = command(words(&["sleep", "600"]));
    spec.cpu_weight = Some(321);
    let started = start(spec);
    started.running();
    let supervisor = started
        .record
        .supervisor()
        .expect("look")
        .expect("a supervisor");
    let group = std::fs::read_to_string(format!("/proc/{}/cgroup", supervisor.as_raw_nonzero()))
        .expect("the group");
    let group = Path::new("/sys/fs/cgroup").join(group.trim().trim_start_matches("0::/"));
    let limit = |name: &str| std::fs::read_to_string(group.join(name)).expect("read");
    assert_eq!(limit("cpu.weight"), "321\n");
    assert_eq!(limit("pids.max"), "4096\n");
}

/// A launcher of one box, which starts it and waits to be killed.
fn launch_and_stay(args: &[String]) {
    let record = Record::at(args.first().expect("a record"));
    let mut spec = command(shell("sleep 1; exit 6"));
    spec.environment = words(&["PATH=/usr/bin:/bin"]);
    spec.directory = "/tmp".to_owned();
    let (changed, _ended) = launch(&maker(), &record, &spec);
    changed.recv_timeout(PATIENCE).expect("the program starts");
    println!("started");
    std::thread::sleep(PATIENCE);
}

fn a_box_outlives_a_launcher_that_is_killed_and_the_next_one_learns_its_end() {
    let at = temporary();
    let record = Record::make(at.path().join("a.1")).expect("a record");
    let mut launcher = Command::new(std::env::current_exe().expect("this program"))
        .arg("launch-and-stay")
        .arg(record.path())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a launcher");
    let mut said = [0; 8];
    launcher
        .stdout
        .take()
        .expect("its output")
        .read_exact(&mut said)
        .expect("the box starts");
    launcher.kill().expect("kill the launcher");
    launcher.wait().expect("reap the launcher");
    assert_eq!(record.state().expect("the state").status, Status::Running);
    record.follow(|| {}).expect("follow");
    assert_eq!(record.state().expect("the state"), ended(End::Exited(6)));
    assert_eq!(record.supervisor().expect("look"), None);
}
