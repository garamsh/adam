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
use std::process::{Command, ExitCode};
use std::rc::Rc;
use std::time::{Duration, Instant};

use adam_cli::{App, Failure, Timing};
use adam_contract::body::v1beta1::body_service_server::{BodyService, BodyServiceServer};
use adam_contract::body::v1beta1::*;
use rustix::process::{Pid, Resource, Signal, getrlimit, kill_process, setrlimit};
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
    let all: [(&str, fn()); 15] = [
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
    end_with_the_parent(arguments);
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
    end_with_the_parent(arguments);
    let socket = folder.join("body.sock");
    let _ = fs::remove_file(&socket);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        tonic::transport::Server::builder()
            .add_service(BodyServiceServer::new(Core { folder, words }))
            .serve_with_incoming(UnixListenerStream::new(listener))
            .await
            .unwrap();
    });
    ExitCode::SUCCESS
}

struct Core {
    folder: PathBuf,
    words: String,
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
        not_asked()
    }
    async fn cancel(&self, _: Request<CancelRequest>) -> Result<Response<CancelResponse>, Status> {
        not_asked()
    }
    async fn forget(&self, _: Request<ForgetRequest>) -> Result<Response<ForgetResponse>, Status> {
        not_asked()
    }
    async fn halt(&self, _: Request<HaltRequest>) -> Result<Response<HaltResponse>, Status> {
        not_asked()
    }
    async fn resume(&self, _: Request<ResumeRequest>) -> Result<Response<ResumeResponse>, Status> {
        not_asked()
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
    // The command line itself, beside the folders that the test made for it.
    let program = machine.path("bin/adam");
    fs::copy(env!("CARGO_BIN_EXE_adam"), &program).unwrap();
    let mut command_line = Command::new(program)
        .args(machine.arguments())
        .env("HOME", machine.path("home"))
        .env("XDG_STATE_HOME", machine.path("state"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let sockets =
        ["body.sock", "launcher.sock"].map(|socket| machine.path("state/adam/demo").join(socket));
    let answering = || {
        sockets
            .iter()
            .filter(|socket| UnixStream::connect(socket).is_ok())
            .count()
    };
    block_on(until(&|| answering() == 2, &machine.said));

    command_line.kill().unwrap();
    command_line.wait().unwrap();

    block_on(until(&|| answering() == 0, &machine.said));
}
