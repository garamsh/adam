//! `adam run` with a core and a launcher that the test plays. Both are this program, called by their
//! names.

// Marks the helpers here as test code for clippy.
#![cfg(test)]

use std::cell::RefCell;
use std::fs;
use std::io::{self, Read as _, Write};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, ExitCode};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use adam_cli::{App, Failure, Timing};
use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::*;
use rustix::process::{Pid, Resource, Signal, getrlimit, kill_process, setrlimit};
use tokio::signal::unix::{SignalKind, signal};
use tokio_stream::Stream;
use tokio_stream::wrappers::UnixListenerStream;
use tonic::{Request, Response, Status, Streaming};

fn main() -> ExitCode {
    let mut arguments = std::env::args();
    let name = arguments.next().unwrap_or_default();
    let arguments: Vec<String> = arguments.collect();
    match Path::new(&name).file_name().and_then(|name| name.to_str()) {
        Some("adam-core") => core(&arguments),
        Some("adam-launcher") => launcher(&arguments),
        _ => tests(&arguments),
    }
}

fn tests(arguments: &[String]) -> ExitCode {
    let all: [(&str, fn()); 21] = [
        // First: a run of this program forbids dumps to all that come after it.
        (
            "neither_program_can_leave_a_core_dump",
            neither_program_can_leave_a_core_dump,
        ),
        (
            "a_body_runs_until_it_is_stopped",
            a_body_runs_until_it_is_stopped,
        ),
        (
            "a_program_that_ends_is_started_again",
            a_program_that_ends_is_started_again,
        ),
        (
            "a_launcher_that_is_killed_is_started_again",
            a_launcher_that_is_killed_is_started_again,
        ),
        (
            "a_core_that_hangs_is_started_again",
            a_core_that_hangs_is_started_again,
        ),
        ("a_refused_spec_ends_the_run", a_refused_spec_ends_the_run),
        (
            "a_log_past_its_limit_is_moved_aside",
            a_log_past_its_limit_is_moved_aside,
        ),
        (
            "a_box_gets_no_folder_that_holds_the_bodies",
            a_box_gets_no_folder_that_holds_the_bodies,
        ),
        (
            "the_programs_end_with_a_killed_command_line",
            the_programs_end_with_a_killed_command_line,
        ),
        (
            "linux_ends_the_programs_of_a_killed_command_line",
            linux_ends_the_programs_of_a_killed_command_line,
        ),
        (
            "a_stop_ends_the_core_before_the_launcher",
            a_stop_ends_the_core_before_the_launcher,
        ),
        (
            "a_reason_for_not_taking_the_spec_is_said_once",
            a_reason_for_not_taking_the_spec_is_said_once,
        ),
        (
            "a_line_of_an_earlier_start_is_not_shown_as_the_last",
            a_line_of_an_earlier_start_is_not_shown_as_the_last,
        ),
        (
            "a_core_that_outlives_the_command_line_is_reached",
            a_core_that_outlives_the_command_line_is_reached,
        ),
        (
            "a_launcher_that_outlives_the_command_line_keeps_a_second_one_off",
            a_launcher_that_outlives_the_command_line_keeps_a_second_one_off,
        ),
        (
            "the_version_is_that_of_the_release",
            the_version_is_that_of_the_release,
        ),
        (
            "the_launcher_is_told_of_the_bubblewrap_that_came_or_is_named",
            the_launcher_is_told_of_the_bubblewrap_that_came_or_is_named,
        ),
        (
            "a_bubblewrap_that_is_named_and_not_there_is_said_at_once",
            a_bubblewrap_that_is_named_and_not_there_is_said_at_once,
        ),
        (
            "a_program_named_without_a_folder_is_the_one_here",
            a_program_named_without_a_folder_is_the_one_here,
        ),
        (
            "how_long_to_keep_is_said_to_the_launcher_alone",
            how_long_to_keep_is_said_to_the_launcher_alone,
        ),
        (
            "a_bubblewrap_that_is_not_that_of_the_system_is_warned_of",
            a_bubblewrap_that_is_not_that_of_the_system_is_warned_of,
        ),
    ];
    let wanted = arguments.iter().find(|argument| !argument.starts_with('-'));
    for (name, test) in all {
        if wanted.is_none_or(|wanted| name.contains(wanted.as_str())) {
            // A panic names the test and ends the run.
            println!("test {name}");
            test();
        }
    }
    ExitCode::SUCCESS
}

// The two programs that are played.

/// Appends what a start was given, and gives the words that say how to behave.
fn started(folder: &Path, program: &str, what: &str) -> String {
    let mut starts = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(folder.join(format!("{program}.starts")))
        .unwrap();
    writeln!(starts, "{}\t{what}", std::process::id()).unwrap();
    fs::read_to_string(folder.join(format!("../{program}.fake"))).unwrap_or_default()
}

fn after(arguments: &[String], flag: &str) -> Option<String> {
    let at = arguments.iter().position(|argument| argument == flag)?;
    arguments.get(at + 1).cloned()
}

/// Keeps how large a core dump of this program may be.
fn note_core_dumps(folder: &Path, program: &str) {
    let limits = fs::read_to_string("/proc/self/limits").unwrap();
    let core = limits
        .lines()
        .find(|line| line.starts_with("Max core file size"));
    fs::write(folder.join(format!("{program}.dumps")), core.unwrap()).unwrap();
}

/// With the word "deaf" `SIGTERM` does nothing. With "note" the program writes its name to the file
/// `ended` before it ends at one. Without either it ends at once.
fn take_sigterm(words: &str, folder: &Path, program: &'static str) {
    let deaf = words.contains("deaf");
    if !deaf && !words.contains("note") {
        return;
    }
    let ended = folder.join("ended");
    let (ready, waited) = mpsc::channel();
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut asked = signal(SignalKind::terminate()).unwrap();
            ready.send(()).unwrap();
            loop {
                asked.recv().await;
                if deaf {
                    continue;
                }
                // A core takes a while, so that a launcher that was not waited with ends first.
                if program == "core" {
                    std::thread::sleep(Duration::from_millis(200));
                }
                let mut ended = fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(&ended)
                    .unwrap();
                writeln!(ended, "{program}").unwrap();
                std::process::exit(0);
            }
        });
    });
    waited.recv().unwrap();
}

/// Ends this program when the other end of the pipe closes.
fn end_with_the_parent(arguments: &[String]) {
    let descriptor = after(arguments, "--parent-fd").expect("--parent-fd");
    let mut parent = fs::File::open(format!("/proc/self/fd/{descriptor}")).unwrap();
    std::thread::spawn(move || {
        let _ = parent.read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
}

fn launcher(arguments: &[String]) -> ExitCode {
    let folder = PathBuf::from(after(arguments, "--dir").expect("--dir"));
    let mut given = arguments.join(" ");
    for (at, argument) in arguments.iter().enumerate() {
        if argument != "--key" {
            continue;
        }
        let (name, descriptor) = arguments[at + 1].split_once('=').unwrap();
        let value = fs::read_to_string(format!("/proc/self/fd/{descriptor}")).unwrap();
        given = format!("{given}\t{name}:{value}");
    }
    let words = started(&folder, "launcher", &given);
    note_core_dumps(&folder, "launcher");
    take_sigterm(&words, &folder, "launcher");
    // With the word "blind" the pipe is not watched.
    if !words.contains("blind") {
        end_with_the_parent(arguments);
    }
    if words.contains("late") {
        std::thread::sleep(Duration::from_millis(300));
    }
    if words.contains("loud") {
        println!("{}", "a line of the launcher ".repeat(100));
    }
    let socket = folder.join("launcher.sock");
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(socket).unwrap();
    for connection in listener.incoming() {
        drop(connection);
    }
    ExitCode::SUCCESS
}

fn core(arguments: &[String]) -> ExitCode {
    // As the core, which ends at an argument that it does not know.
    for pair in arguments.chunks(2) {
        assert!(
            ["--dir", "--parent-fd"].contains(&pair[0].as_str()),
            "{pair:?}"
        );
    }
    let folder = PathBuf::from(after(arguments, "--dir").expect("--dir"));
    let mut given = arguments.join(" ");
    if !folder.join("launcher.sock").exists() {
        given.push_str("\tno launcher");
    }
    let words = started(&folder, "core", &given);
    note_core_dumps(&folder, "core");
    if words.contains("broken") {
        eprintln!("the machine is looked at\nthe machine lacks something");
        return ExitCode::FAILURE;
    }
    take_sigterm(&words, &folder, "core");
    if !words.contains("blind") {
        end_with_the_parent(arguments);
    }
    let socket = folder.join("body.sock");
    let _ = fs::remove_file(&socket);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tonic::transport::Server::builder()
            .add_service(BodyServiceServer::new(Core {
                folder,
                words,
                refused: AtomicU32::new(0),
            }))
            .serve_with_incoming(UnixListenerStream::new(listener))
            .await
            .unwrap();
    });
    ExitCode::SUCCESS
}

struct Core {
    folder: PathBuf,
    words: String,
    /// How often the spec was not taken for lack of room.
    refused: AtomicU32,
}

type Answers<T> = Pin<Box<dyn Stream<Item = Result<T, Status>> + Send>>;

fn not_asked<T>() -> Result<Response<T>, Status> {
    Err(Status::unimplemented("not asked"))
}

#[tonic::async_trait]
impl BodyService for Core {
    async fn get_status(
        &self,
        _: Request<GetStatusRequest>,
    ) -> Result<Response<GetStatusResponse>, Status> {
        if self.words.contains("hang") {
            std::future::pending::<()>().await;
        }
        let answers = UnixStream::connect(self.folder.join("launcher.sock")).is_ok();
        Ok(Response::new(GetStatusResponse {
            status: Some(adam_contract::body::v1beta1::Status {
                launcher_answers: answers,
                ..Default::default()
            }),
        }))
    }

    async fn configure(
        &self,
        request: Request<ConfigureRequest>,
    ) -> Result<Response<ConfigureResponse>, Status> {
        if self.words.contains("refuse") {
            return Err(Status::invalid_argument("no brain is named"));
        }
        // With the word "full" there is no room for the spec the first five times.
        if self.words.contains("full") && self.refused.load(Ordering::SeqCst) < 5 {
            let times = self.refused.fetch_add(1, Ordering::SeqCst) + 1;
            fs::write(self.folder.join("refused"), times.to_string()).unwrap();
            return Err(Status::resource_exhausted("no room for the spec\u{1b}[2J"));
        }
        assert!(!request.into_inner().spec.is_empty());
        Ok(Response::new(ConfigureResponse { revision: 1 }))
    }

    async fn get_info(
        &self,
        _: Request<GetInfoRequest>,
    ) -> Result<Response<GetInfoResponse>, Status> {
        not_asked()
    }
    async fn say(&self, _: Request<SayRequest>) -> Result<Response<SayResponse>, Status> {
        Ok(Response::new(SayResponse { input: 1 }))
    }
    async fn cancel(&self, _: Request<CancelRequest>) -> Result<Response<CancelResponse>, Status> {
        not_asked()
    }
    async fn forget(&self, _: Request<ForgetRequest>) -> Result<Response<ForgetResponse>, Status> {
        not_asked()
    }
    async fn halt(&self, _: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        Ok(Response::new(HaltResponse { number: 1 }))
    }
    async fn resume(&self, _: Request<ResumeRequest>) -> Result<Response<ResumeResponse>, Status> {
        Ok(Response::new(ResumeResponse { halt: None }))
    }

    type ReadEventsStream = Answers<ReadEventsResponse>;
    async fn read_events(
        &self,
        _: Request<ReadEventsRequest>,
    ) -> Result<Response<Self::ReadEventsStream>, Status> {
        not_asked()
    }

    type AttachStream = Answers<AttachResponse>;
    async fn attach(
        &self,
        _: Request<Streaming<AttachRequest>>,
    ) -> Result<Response<Self::AttachStream>, Status> {
        not_asked()
    }

    type AttachHaltsStream = Answers<AttachHaltsResponse>;
    async fn attach_halts(
        &self,
        _: Request<Streaming<AttachHaltsRequest>>,
    ) -> Result<Response<Self::AttachHaltsStream>, Status> {
        not_asked()
    }
}

// The machine of a test.

#[derive(Clone, Default)]
struct Output(Rc<RefCell<Vec<u8>>>);

impl Output {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.borrow()).into_owned()
    }
}

impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const SPEC: &str = "name: demo
plugins:
  - name: llm
    program: {path: adam-sandbox}
    key: model
host: {to: llm}
";

struct Machine {
    dir: tempfile::TempDir,
    said: Output,
    timing: Timing,
}

impl Machine {
    fn new(spec: &str) -> Self {
        // Short, since the path of a socket has at most 103 bytes.
        let dir = tempfile::Builder::new().prefix("a").tempdir().unwrap();
        let libexec = dir.path().join("libexec/adam");
        fs::create_dir_all(&libexec).unwrap();
        fs::create_dir_all(dir.path().join("bin")).unwrap();
        let this = std::env::current_exe().unwrap();
        for name in ["adam-core", "adam-launcher"] {
            symlink(&this, libexec.join(name)).unwrap();
        }
        fs::write(libexec.join("adam-sandbox"), "sandbox").unwrap();
        fs::write(dir.path().join("spec.yaml"), spec).unwrap();
        fs::write(dir.path().join("key"), "the-value").unwrap();
        let timing = Timing {
            probe: Duration::from_millis(500),
            hang: Duration::from_secs(2),
            start_probe: Duration::from_millis(20),
            min_delay: Duration::from_millis(20),
            max_delay: Duration::from_millis(100),
            stop_wait: Duration::from_secs(5),
            log_check: Duration::from_millis(50),
            ..Timing::default()
        };
        Self {
            dir,
            said: Output::default(),
            timing,
        }
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.path().join(below)
    }

    /// The programs read how to behave from the folder above that of the body.
    fn tell(&self, program: &str, words: &str) {
        fs::create_dir_all(self.path("state/adam")).unwrap();
        fs::write(self.path(&format!("state/adam/{program}.fake")), words).unwrap();
    }

    fn starts(&self, program: &str) -> Vec<String> {
        let starts = fs::read_to_string(self.path(&format!("state/adam/demo/{program}.starts")));
        starts
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn app(&self) -> App {
        App {
            out: Box::new(self.said.clone()),
            err: Box::new(self.said.clone()),
            home: self.path("home"),
            state_home: self.path("state"),
            executable: self.path("bin/adam"),
            bubblewrap: self.path("no-bwrap"),
            version: "test",
            timing: self.timing,
        }
    }

    fn arguments(&self) -> Vec<String> {
        let spec = self.path("spec.yaml").display().to_string();
        let key = format!("model={}", self.path("key").display());
        ["run", &spec, "--key", &key].map(str::to_owned).to_vec()
    }

    /// Whether the core and the launcher accept a connection.
    fn answering(&self) -> [bool; 2] {
        ["body.sock", "launcher.sock"]
            .map(|socket| UnixStream::connect(self.path("state/adam/demo").join(socket)).is_ok())
    }

    /// Runs the body until `seen`, then stops it.
    fn run_until(&self, seen: impl Fn() -> bool) {
        self.run_with(&self.arguments(), seen);
    }

    fn run_with(&self, arguments: &[String], seen: impl Fn() -> bool) {
        block_on(async {
            let mut app = self.app();
            let running = app.run(arguments);
            tokio::pin!(running);
            tokio::select! {
                ended = &mut running => panic!("the run ended: {ended:?}\n{}", self.said.text()),
                () = until(&seen, &self.said) => {}
            }
            let mut stopper = self.app();
            let stop = ["stop", "demo"].map(str::to_owned);
            let (ran, stopped) = tokio::join!(running, stopper.run(&stop));
            ran.unwrap();
            stopped.unwrap();
        });
    }

    fn run_to_its_end(&self) -> Failure {
        block_on(async {
            let (mut app, arguments) = (self.app(), self.arguments());
            let ran = app.run(&arguments);
            let ran = tokio::time::timeout(Duration::from_secs(20), ran).await;
            ran.expect("the run ends").expect_err("it is refused")
        })
    }
}

fn block_on<T>(future: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(future)
}

async fn until(seen: &impl Fn() -> bool, said: &Output) {
    let end = Instant::now() + Duration::from_secs(20);
    while !seen() {
        assert!(Instant::now() < end, "not seen:\n{}", said.text());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The process that wrote this line of its starts.
fn pid(start: &str) -> Pid {
    Pid::from_raw(start.split('\t').next().unwrap().parse().unwrap()).unwrap()
}

/// The command that ends that process, as a failure names it. Only Linux tells which it is.
fn how_a_kill_is_named(start: &str) -> String {
    if cfg!(target_os = "linux") {
        format!("with `kill {}`", pid(start).as_raw_nonzero())
    } else {
        "end that program".to_owned()
    }
}

/// `adam run` in a process of its own, which can be killed. What is left of it and of its programs is
/// ended when this is dropped.
struct CommandLine<'a> {
    machine: &'a Machine,
    child: Child,
}

impl<'a> CommandLine<'a> {
    /// Returns once the core has the spec and both programs answer.
    fn start(machine: &'a Machine) -> Self {
        // The command line itself, beside the folders that the test made for it.
        let program = machine.path("bin/adam");
        fs::copy(env!("CARGO_BIN_EXE_adam"), &program).unwrap();
        let said = machine.path("command-line.err");
        let child = Command::new(program)
            .args(machine.arguments())
            .env("HOME", machine.path("home"))
            .env("XDG_STATE_HOME", machine.path("state"))
            .stderr(fs::File::create(&said).unwrap())
            .spawn()
            .unwrap();
        let command_line = Self { machine, child };
        let runs = || {
            let said = fs::read_to_string(&said).unwrap_or_default();
            said.contains("runs with revision") && machine.answering() == [true, true]
        };
        block_on(until(&runs, &machine.said));
        command_line
    }

    fn kill(&mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for CommandLine<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for program in ["core", "launcher"] {
            for start in self.machine.starts(program) {
                let pid = pid(&start);
                // Only a process that still runs in this test's folder is one that it started.
                let named = fs::read(format!("/proc/{}/cmdline", pid.as_raw_nonzero()));
                let ours = self.machine.dir.path().as_os_str().as_encoded_bytes();
                if named.is_ok_and(|line| line.windows(ours.len()).any(|part| part == ours)) {
                    let _ = kill_process(pid, Signal::KILL);
                }
            }
        }
    }
}

// The tests.

fn a_body_runs_until_it_is_stopped() {
    let machine = Machine::new(SPEC);
    machine.tell("launcher", "late");
    let said = machine.said.clone();
    machine.run_until(|| {
        said.text()
            .contains("demo runs with revision 1 of its spec")
    });

    let said = machine.said.text();
    assert!(said.contains("No approval stands"), "{said}");
    assert!(said.contains("demo is stopped"), "{said}");
    // The core ends when no launcher listens, so it is started once the launcher does.
    let core = &machine.starts("core")[0];
    assert!(!core.ends_with("no launcher"), "{core}");
    let launcher = &machine.starts("launcher")[0];
    assert!(launcher.ends_with("\tmodel:the-value"), "{launcher}");
    assert_eq!(launcher.matches("the-value").count(), 1, "{launcher}");
    for folder in ["state/adam", "state/adam/demo", "state/adam/demo/logs"] {
        let rights = fs::metadata(machine.path(folder)).unwrap().permissions();
        assert_eq!(rights.mode() & 0o777, 0o700, "{folder}");
    }
    for socket in ["body.sock", "launcher.sock"] {
        let socket = machine.path("state/adam/demo").join(socket);
        assert!(UnixStream::connect(socket).is_err(), "a program stays");
    }
}

fn a_program_that_ends_is_started_again() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "broken");
    machine.run_until(|| machine.starts("core").len() >= 3);

    let said = machine.said.text();
    let line = "the core ended (exit status 1: the machine lacks something); it is started again";
    assert!(said.contains(line), "{said}");
}

fn a_launcher_that_is_killed_is_started_again() {
    let machine = Machine::new(SPEC);
    let killed = RefCell::new(false);
    let said = machine.said.clone();
    machine.run_until(|| {
        let starts = machine.starts("launcher");
        if !*killed.borrow() && said.text().contains("runs with revision") {
            let pid = starts[0].split('\t').next().unwrap().parse().unwrap();
            kill_process(Pid::from_raw(pid).unwrap(), Signal::KILL).unwrap();
            *killed.borrow_mut() = true;
        }
        starts.len() == 2 && starts[1].ends_with("model:the-value")
    });

    let said = machine.said.text();
    assert!(
        said.contains("the launcher ended (signal: killed"),
        "{said}"
    );
}

fn a_core_that_hangs_is_started_again() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "hang");
    machine.run_until(|| machine.starts("core").len() >= 2);

    let said = machine.said.text();
    assert!(said.contains("the core gave no answer for 2s"), "{said}");
}

fn a_refused_spec_ends_the_run() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "refuse");

    let why = machine.run_to_its_end();

    assert_eq!(
        why.to_string(),
        "the core refuses the spec: no brain is named"
    );
}

fn a_log_past_its_limit_is_moved_aside() {
    let mut machine = Machine::new(SPEC);
    machine.timing.log_limit = 100;
    machine.tell("launcher", "loud");
    let aside = machine.path("state/adam/demo/logs/launcher.log.1");

    machine.run_until(|| fs::metadata(&aside).is_ok_and(|log| log.len() > 100));
}

fn a_box_gets_no_folder_that_holds_the_bodies() {
    for field in ["box", "command_box"] {
        let machine = Machine::new(&format!(
            "name: demo
plugins:
  - name: desk
    program: {{path: adam-sandbox}}
    {field}: {{folders: [{{source: state, target: /work}}]}}
"
        ));
        let mut arguments = machine.arguments();
        arguments.truncate(2);

        let mut app = machine.app();
        let ran =
            async { tokio::time::timeout(Duration::from_secs(20), app.run(&arguments)).await };
        let why = block_on(ran).expect("refused at once").expect_err(field);

        assert!(why.to_string().contains("cannot be given"), "{why}");
    }
}

fn the_version_is_that_of_the_release() {
    let machine = Machine::new(SPEC);
    for command in ["version", "--version"] {
        block_on(machine.app().run(&[command.to_owned()])).unwrap();
    }

    assert_eq!(machine.said.text(), "adam test\nadam test\n");
    let more = ["version", "demo"].map(str::to_owned);
    assert!(block_on(machine.app().run(&more)).is_err());
}

fn the_launcher_is_told_of_the_bubblewrap_that_came_or_is_named() {
    // Whether one came with adam, whether one is named, and what the launcher is told.
    for (came, named, told) in [
        (false, false, None),
        (true, false, Some("libexec/adam/bwrap")),
        (true, true, Some("other")),
    ] {
        let machine = Machine::new(SPEC);
        fs::write(machine.path("other"), "program").unwrap();
        if came {
            fs::write(machine.path("libexec/adam/bwrap"), "program").unwrap();
        }
        let mut arguments = machine.arguments();
        if named {
            arguments.extend([
                "--bwrap".to_owned(),
                machine.path("other").display().to_string(),
            ]);
        }

        machine.run_with(&arguments, || !machine.starts("launcher").is_empty());

        let launcher = &machine.starts("launcher")[0];
        match told {
            Some(told) => {
                let told = format!("--bwrap {}", machine.path(told).display());
                assert!(launcher.contains(&told), "{launcher}");
            }
            None => assert!(!launcher.contains("--bwrap"), "{launcher}"),
        }
    }
}

fn a_bubblewrap_that_is_not_that_of_the_system_is_warned_of() {
    for (system, warned) in [("program", false), ("newer", true)] {
        let machine = Machine::new(SPEC);
        fs::write(machine.path("libexec/adam/bwrap"), "program").unwrap();
        fs::write(machine.path("no-bwrap"), system).unwrap();

        machine.run_until(|| !machine.starts("launcher").is_empty());

        let said = machine.said.text();
        assert_eq!(
            said.contains("may lack a security update"),
            warned,
            "{said}"
        );
    }
}

fn how_long_to_keep_is_said_to_the_launcher_alone() {
    let machine = Machine::new(SPEC);
    let mut arguments = machine.arguments();
    arguments.extend(["--keep-for", "60"].map(str::to_owned));

    // The core that is played ends at an argument that the core does not know.
    machine.run_with(&arguments, || {
        machine.said.text().contains("runs with revision")
    });

    let launcher = &machine.starts("launcher")[0];
    assert!(launcher.contains("--keep-for 60"), "{launcher}");
    assert!(!machine.starts("core")[0].contains("--keep-for"));
}

fn a_bubblewrap_that_is_named_and_not_there_is_said_at_once() {
    let machine = Machine::new(SPEC);
    let mut arguments = machine.arguments();
    arguments.extend([
        "--bwrap".to_owned(),
        machine.path("missing").display().to_string(),
    ]);

    let why = block_on(machine.app().run(&arguments)).expect_err("refused");

    assert!(
        why.to_string().contains("a program of adam is missing"),
        "{why}"
    );
}

fn a_program_named_without_a_folder_is_the_one_here() {
    let machine = Machine::new(SPEC);
    let mut arguments = machine.arguments();
    let named = ["--core", "adam-core", "--launcher", "adam-launcher"];
    arguments.extend(named.map(str::to_owned));
    let before = std::env::current_dir().unwrap();
    // The tests of this program run one after another.
    std::env::set_current_dir(machine.path("libexec/adam")).unwrap();

    machine.run_with(&arguments, || !machine.starts("core").is_empty());

    std::env::set_current_dir(before).unwrap();
}

fn neither_program_can_leave_a_core_dump() {
    let machine = Machine::new(SPEC);
    let dumps = |program: &str| {
        let kept = machine.path(&format!("state/adam/demo/{program}.dumps"));
        fs::read_to_string(kept).unwrap_or_default()
    };

    // A machine that allows no dump as it is would show nothing.
    let mut allowed = getrlimit(Resource::Core);
    allowed.current = allowed.maximum;
    if allowed.current == Some(0) {
        println!("  not shown here: this machine allows no dump to anyone");
        return;
    }
    setrlimit(Resource::Core, allowed).unwrap();

    machine.run_until(|| !dumps("core").is_empty() && !dumps("launcher").is_empty());

    for program in ["core", "launcher"] {
        let words: Vec<String> = dumps(program)
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        assert_eq!(words[4..6], ["0", "0"], "{program}: {words:?}");
    }
}

fn the_programs_end_with_a_killed_command_line() {
    let machine = Machine::new(SPEC);
    // Neither ends on SIGTERM, so only the pipe can end them.
    machine.tell("core", "deaf");
    machine.tell("launcher", "deaf");
    let mut command_line = CommandLine::start(&machine);

    command_line.kill();

    block_on(until(
        &|| machine.answering() == [false, false],
        &machine.said,
    ));
}

// A program that watches no pipe is ended by the kernel on Linux.
fn linux_ends_the_programs_of_a_killed_command_line() {
    if !cfg!(target_os = "linux") {
        return;
    }
    let machine = Machine::new(SPEC);
    machine.tell("core", "blind");
    machine.tell("launcher", "blind");
    let mut command_line = CommandLine::start(&machine);

    command_line.kill();

    block_on(until(
        &|| machine.answering() == [false, false],
        &machine.said,
    ));
}

fn a_stop_ends_the_core_before_the_launcher() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "note");
    machine.tell("launcher", "note");

    machine.run_until(|| machine.said.text().contains("runs with revision"));

    let order = fs::read_to_string(machine.path("state/adam/demo/ended")).unwrap();
    assert_eq!(order, "core\nlauncher\n");
}

fn a_reason_for_not_taking_the_spec_is_said_once() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "full");

    machine.run_until(|| machine.said.text().contains("runs with revision"));

    let refused = fs::read_to_string(machine.path("state/adam/demo/refused")).unwrap();
    assert_eq!(refused, "5");
    let said = machine.said.text();
    assert_eq!(said.matches("no room for the spec").count(), 1, "{said}");
    assert!(!said.contains('\u{1b}'), "{said:?}");
}

fn a_line_of_an_earlier_start_is_not_shown_as_the_last() {
    let machine = Machine::new(SPEC);
    let log = machine.path("state/adam/demo/logs/core.log");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "why the core ended yesterday\n").unwrap();
    let killed = RefCell::new(false);

    machine.run_until(|| {
        let said = machine.said.text();
        let starts = machine.starts("core");
        if !*killed.borrow() && said.contains("runs with revision") {
            kill_process(pid(&starts[0]), Signal::KILL).unwrap();
            *killed.borrow_mut() = true;
        }
        said.contains("the core ended (")
    });

    let said = machine.said.text();
    assert!(
        said.contains("the core ended (signal: killed); it is started again."),
        "{said}"
    );
    let kept = fs::read_to_string(&log).unwrap();
    assert!(kept.contains("yesterday"), "{kept}");
}

fn a_core_that_outlives_the_command_line_is_reached() {
    let machine = Machine::new(SPEC);
    machine.tell("core", "deaf blind");
    let mut command_line = CommandLine::start(&machine);
    command_line.kill();
    block_on(until(
        &|| machine.answering() == [true, false],
        &machine.said,
    ));
    let call = |arguments: &[&str]| {
        let mut app = machine.app();
        let out = Output::default();
        app.out = Box::new(out.clone());
        let arguments: Vec<String> = arguments.iter().map(ToString::to_string).collect();
        block_on(app.run(&arguments)).map(|()| out.text())
    };

    let status = call(&["status", "demo"]).unwrap();
    assert!(status.contains("demo: not halted"), "{status}");
    assert_eq!(call(&["say", "demo", "one"]).unwrap(), "taken as input 1\n");
    let halted = call(&["halt", "demo"]).unwrap();
    assert!(halted.contains("halt 1"), "{halted}");
    assert_eq!(call(&["resume", "demo", "1"]).unwrap(), "demo goes on\n");

    let events = call(&["events", "demo"]).unwrap_err().to_string();
    assert!(events.contains("its core still answers"), "{events}");
    let socket = machine.path("state/adam/demo/body.sock");
    let answers = format!("a program still answers on {}", socket.display());
    let kill = how_a_kill_is_named(&machine.starts("core")[0]);
    let stop = call(&["stop", "demo"]).unwrap_err().to_string();
    let run = machine.run_to_its_end().to_string();
    for why in [stop, run] {
        assert!(why.contains(&answers) && why.contains(&kill), "{why}");
    }
    assert_eq!(machine.starts("core").len(), 1);
    assert_eq!(machine.starts("launcher").len(), 1);
}

fn a_launcher_that_outlives_the_command_line_keeps_a_second_one_off() {
    let machine = Machine::new(SPEC);
    machine.tell("launcher", "deaf blind");
    let mut command_line = CommandLine::start(&machine);
    command_line.kill();
    block_on(until(
        &|| machine.answering() == [false, true],
        &machine.said,
    ));

    let why = machine.run_to_its_end().to_string();

    let socket = machine.path("state/adam/demo/launcher.sock");
    let answers = format!("a program still answers on {}", socket.display());
    let kill = how_a_kill_is_named(&machine.starts("launcher")[0]);
    assert!(why.contains(&answers) && why.contains(&kill), "{why}");
    assert_eq!(machine.starts("launcher").len(), 1);
    let status = ["status", "demo"].map(str::to_owned);
    let status = block_on(machine.app().run(&status)).expect_err("no run holds it");
    assert!(status.to_string().contains("demo does not run"), "{status}");
}
