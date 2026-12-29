//! One body under test: its folders, `adam run`, a caller of the Body contract and its processes.

use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::read_events_response::Message;
use adam_contract::text::v1alpha1::Heard;
use rustix::process::Pid;
use tokio::time::{Instant, sleep};
use tonic::transport::Channel;

use crate::disk::{self, SmallDisk};
use crate::fake::{ApiFailure, FakeModel};
use crate::fault::{self, Fault};
use crate::link::Link;
use crate::model::{Call, Outcome};
use crate::needs::{Programs, name_of};
use crate::script::{EDITED_FILE, NUMBERS_FILE, Task};
use crate::subject::{Events, Process, Subject, Target};
use crate::tool_server::ToolServer;
use crate::{Error, measure, stop};

/// The name of the body every test runs.
const NAME: &str = "stability";

/// The window of the fake model, so small that a run of the whole script needs a summary, and how
/// long its answer may be.
const WINDOW: u32 = 7000;
const ANSWER: u32 = 1000;

/// How many lines of each log a failed test shows.
const LOG_LINES: usize = 40;

/// A path as a scalar of YAML.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// What a body has beside its brain and its connection to a computer in a box of this machine.
enum Setup {
    Plain,
    SmallDisk,
    /// A computer behind a link instead, with the time it may be away.
    Linked(Duration),
    ToolServer,
}

/// Where the commands of a body run.
enum Computer {
    /// In a box of this machine.
    Sandbox,
    /// Behind a link, with the time it may be away.
    Linked { link: Link, away: Duration },
}

/// The plugin of the connection to the computer, as an entry of the spec.
fn desk(programs: &Programs, computer: &Computer, work: &Path) -> String {
    let (link, away) = match computer {
        Computer::Linked { link, away } => (link, away),
        Computer::Sandbox => {
            return format!(
                "- name: desk\n  \
                   program: {{path: {}}}\n  \
                   connection:\n    \
                     command_box:\n      \
                       folders: [{{source: work, target: /work, writable: true}}]\n",
                quoted(&programs.sandbox)
            );
        }
    };
    let address = link.address();
    format!(
        "- name: desk\n  \
           program: {{path: {program}}}\n  \
           box:\n    \
             hosts: ['{address}']\n    \
             private_hosts: ['{address}']\n    \
             secrets: [{{name: node, hosts: ['{address}'], placeholder: ADAM-PLACEHOLDER-NODE}}]\n  \
           settings: {{url: 'https://{address}', namespace: test, sandbox: computer, secret: node, folder: {folder}}}\n  \
           connection: {{away_limit_ms: {away}}}\n",
        program = quoted(&programs.mica),
        folder = quoted(work),
        away = away.as_millis(),
    )
}

/// The plugin of the connection to the tool server, as an entry of the spec, and its route.
fn lines(programs: &Programs, server: Option<&ToolServer>) -> (String, &'static str) {
    let Some(address) = server.map(ToolServer::address) else {
        return Default::default();
    };
    let plugin = format!(
        "- name: lines\n  \
           program: {{path: {}}}\n  \
           box: {{hosts: ['{address}'], private_hosts: ['{address}']}}\n  \
           settings: {{url: 'https://{address}/mcp'}}\n  \
           connection: {{}}\n",
        quoted(&programs.tools)
    );
    (plugin, "- {connection: lines, brain: llm}\n")
}

fn spec(
    programs: &Programs,
    model: &FakeModel,
    desk: &str,
    (lines, route): &(String, &str),
) -> String {
    let address = model.address();
    let brain = quoted(&programs.brain);
    format!(
        "name: {NAME}\n\
         plugins:\n\
         - name: llm\n  \
           program: {{path: {brain}}}\n  \
           box: {{hosts: ['{address}'], private_hosts: ['{address}']}}\n  \
           settings: {{base_url: 'https://{address}'}}\n  \
           brain:\n    \
             key: model\n    \
             settings:\n      \
               instructions: Do the task.\n      \
               models: [{{provider: anthropic, name: fake, window_tokens: {WINDOW}, max_answer_tokens: {ANSWER}}}]\n\
         {desk}{lines}\
         routes:\n\
         - {{connection: host, brain: llm, trusted_sources: [person]}}\n\
         - {{connection: desk, brain: llm}}\n{route}"
    )
}

/// A body that runs, and the folder all of it is in. Dropping it ends it.
pub struct Body {
    programs: Programs,
    model: FakeModel,
    computer: Computer,
    /// Kept for as long as the body.
    _tool_server: Option<ToolServer>,
    home: PathBuf,
    /// What `XDG_STATE_HOME` names.
    state: PathBuf,
    /// What the command line is run under.
    wrap: Vec<String>,
    command_line: Child,
    small_disk: Option<SmallDisk>,
}

impl Body {
    /// Writes the files of a run into a new folder and starts the body in it.
    pub fn start(programs: &Programs, model: FakeModel) -> Result<Body, Error> {
        Body::launch(programs, model, Setup::Plain)
    }

    /// The same with a computer behind a link, whose open actions are uncertain when it has been away
    /// for `away`.
    pub fn start_on_a_linked_computer(
        programs: &Programs,
        model: FakeModel,
        away: Duration,
    ) -> Result<Body, Error> {
        Body::launch(programs, model, Setup::Linked(away))
    }

    /// The same with a tool server, to which the fake model leaves the commands of the script.
    pub fn start_with_a_tool_server(programs: &Programs, model: FakeModel) -> Result<Body, Error> {
        Body::launch(programs, model, Setup::ToolServer)
    }

    /// The same with the state of the body on a disk of `disk::SIZE` bytes, which only the body and
    /// what is below it see. No right of root is needed for it.
    pub fn start_on_a_small_disk(programs: &Programs, model: FakeModel) -> Result<Body, Error> {
        Body::launch(programs, model, Setup::SmallDisk)
    }

    fn launch(programs: &Programs, model: FakeModel, setup: Setup) -> Result<Body, Error> {
        // Short, since the path of a Unix socket has at most 103 bytes.
        let home = std::env::temp_dir().join(format!(
            "adam-{}-{:x}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH.elapsed()?.as_micros() & 0xff_ffff
        ));
        fs::create_dir_all(home.join("work"))?;
        let state = home.join("state");
        fs::create_dir_all(&state)?;
        fs::write(
            home.join("work").join(EDITED_FILE),
            Task::edited_file_before(),
        )?;
        let computer = match setup {
            Setup::Linked(away) => Computer::Linked {
                link: Link::start(&programs.fake_node, &home.join("work"))?,
                away,
            },
            _ => Computer::Sandbox,
        };
        let tool_server = match setup {
            Setup::ToolServer => Some(ToolServer::start(&home.join("work"))?),
            _ => None,
        };
        let desk = desk(programs, &computer, &home.join("work"));
        let lines = lines(programs, tool_server.as_ref());
        fs::write(
            home.join("spec.yaml"),
            spec(programs, &model, &desk, &lines),
        )?;
        fs::write(home.join("model"), "fake-key")?;
        fs::write(home.join("node"), "placeholder")?;
        let small = matches!(setup, Setup::SmallDisk);
        let wrap = if small {
            let size = disk::SIZE.to_string();
            let mounted = state.display().to_string();
            [
                "bwrap",
                "--die-with-parent",
                "--dev-bind",
                "/",
                "/",
                "--size",
                &size,
                "--tmpfs",
                &mounted,
                "--",
            ]
            .map(str::to_owned)
            .to_vec()
        } else {
            Vec::new()
        };
        let command_line = run(programs, &computer, &home, &state, &wrap)?;
        let mut body = Body {
            programs: programs.clone(),
            model,
            computer,
            _tool_server: tool_server,
            home,
            state,
            wrap,
            command_line,
            small_disk: None,
        };
        if small {
            body.small_disk = Some(body.open_small_disk()?);
        }
        Ok(body)
    }

    /// The disk as the command line inside sees it, once it runs.
    fn open_small_disk(&mut self) -> Result<SmallDisk, Error> {
        for _ in 0..500 {
            let inner = self.inner()?;
            if let Some(inner) = inner {
                let seen = seen_by(inner, &self.state)?;
                return Ok(SmallDisk::open(&seen, &self.state)?);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err("the command line did not start below bwrap".into())
    }

    /// The process of `adam` below what it is run under.
    fn inner(&self) -> Result<Option<i32>, Error> {
        let Some(root) = Pid::from_raw(self.command_line.id().cast_signed()) else {
            return Ok(None);
        };
        let found = fault::below(root, Some(name_of(&self.programs.adam)))?;
        Ok(found.first().map(|pid| pid.as_raw_nonzero().get()))
    }

    /// The body's folder, as this process reaches it.
    fn folder(&self) -> PathBuf {
        let folder = self.state.join("adam").join(NAME);
        if self.wrap.is_empty() {
            return folder;
        }
        match self.inner() {
            Ok(Some(inner)) => seen_by(inner, &folder).unwrap_or(folder),
            _ => folder,
        }
    }

    /// The folder the commands run in.
    fn work(&self) -> PathBuf {
        self.home.join("work")
    }

    /// A caller of the Body contract, once the core answers.
    async fn client(&self) -> Result<BodyServiceClient<Channel>, Error> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            let address = format!("unix://{}", self.folder().join("body.sock").display());
            match BodyServiceClient::connect(address).await {
                Ok(client) => return Ok(client),
                Err(error) if Instant::now() > end => return Err(error.into()),
                Err(_) => sleep(Duration::from_millis(50)).await,
            }
        }
    }

    /// Prints the end of each log of the body.
    fn tell_logs(&self) {
        let logs = fs::read_dir(self.folder().join("logs"));
        for log in logs.into_iter().flatten().flatten() {
            let text = fs::read(log.path()).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let lines: Vec<&str> = text.lines().collect();
            let from = lines.len().saturating_sub(LOG_LINES);
            println!("{}:", log.path().display());
            lines[from..].iter().for_each(|line| println!("  {line}"));
        }
    }

    fn run_again(&mut self) -> Result<(), Error> {
        self.command_line = run(
            &self.programs,
            &self.computer,
            &self.home,
            &self.state,
            &self.wrap,
        )?;
        Ok(())
    }
}

/// The path under which this process sees what `pid` sees at `path`.
fn seen_by(pid: i32, path: &Path) -> Result<PathBuf, Error> {
    Ok(PathBuf::from(format!("/proc/{pid}/root")).join(path.strip_prefix("/")?))
}

/// When a process started, which no other process of its number shares, or nothing for one that is
/// gone or only waits to be reaped.
fn started(pid: i32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut fields = stat.rsplit_once(')')?.1.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    // The start time is the 22nd field, and the state above is the third.
    fields.nth(18)?.parse().ok()
}

fn processes_of(pids: Vec<Pid>) -> Vec<Process> {
    pids.into_iter()
        .filter_map(|pid| {
            let pid = pid.as_raw_nonzero().get();
            started(pid).map(|started| Process { pid, started })
        })
        .collect()
}

/// The request with the input of `task`.
fn input(task: &Task) -> contract::SayRequest {
    heard(
        format!("task-{}", task.number),
        format!("task {}", task.number),
    )
}

fn heard(key: String, text: String) -> contract::SayRequest {
    contract::SayRequest {
        key,
        source: "person".to_owned(),
        heard: Some(Heard {
            text,
            ..Heard::default()
        }),
        ..contract::SayRequest::default()
    }
}

impl Body {
    async fn send(&self, request: contract::SayRequest) -> Result<(), Error> {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match self.client().await?.say(request.clone()).await {
                Ok(_) => return Ok(()),
                Err(status) if Instant::now() > end => return Err(status.into()),
                Err(_) => sleep(Duration::from_millis(100)).await,
            }
        }
    }
}

impl Subject for Body {
    async fn say(&mut self, task: &Task) -> Result<(), Error> {
        self.send(input(task)).await
    }

    async fn try_say(&mut self, task: &Task) -> Result<(), Error> {
        self.client().await?.say(input(task)).await?;
        Ok(())
    }

    async fn queue(&mut self, key: &str) -> Result<(), Error> {
        self.send(heard(key.to_owned(), "wait".to_owned())).await
    }

    async fn cancel(&mut self, key: &str) -> Result<(), Error> {
        let request = contract::CancelRequest {
            key: key.to_owned(),
            ..contract::CancelRequest::default()
        };
        self.client().await?.cancel(request).await?;
        Ok(())
    }

    async fn halt(&mut self) -> Result<u64, Error> {
        let request = contract::HaltRequest::default();
        Ok(self
            .client()
            .await?
            .halt(request)
            .await?
            .into_inner()
            .number)
    }

    async fn resume(&mut self, number: u64) -> Result<(), Error> {
        let request = contract::ResumeRequest { number };
        self.client().await?.resume(request).await?;
        Ok(())
    }

    async fn status(&mut self) -> Result<contract::Status, Error> {
        let request = contract::GetStatusRequest {};
        let response = self.client().await?.get_status(request).await?;
        Ok(response.into_inner().status.ok_or("an empty status")?)
    }

    async fn events(&mut self) -> Result<Events, Error> {
        let last = self.status().await?.last_event;
        let mut events = Events::default();
        if last == 0 {
            return Ok(events);
        }
        let request = contract::ReadEventsRequest::default();
        let mut stream = self
            .client()
            .await?
            .read_events(request)
            .await?
            .into_inner();
        while let Some(response) = stream.message().await? {
            match response.message {
                Some(Message::Event(event)) => {
                    let id = event.id;
                    events.all.push(event);
                    if id >= last {
                        break;
                    }
                }
                _ => return Err("events are kept no more".into()),
            }
        }
        Ok(events)
    }

    fn numbers(&mut self) -> String {
        fs::read_to_string(self.work().join(NUMBERS_FILE)).unwrap_or_default()
    }

    fn edited(&mut self) -> String {
        fs::read_to_string(self.work().join(EDITED_FILE)).unwrap_or_default()
    }

    fn prepare(&mut self, task: &Task) -> Result<(), Error> {
        let (old, new) = task.edit();
        let text = self.edited();
        if !text.contains(&old) && !text.contains(&new) {
            let file = self.work().join(EDITED_FILE);
            let mut file = fs::OpenOptions::new().append(true).open(file)?;
            file.write_all(old.as_bytes())?;
        }
        Ok(())
    }

    fn running(&mut self, task: &Task) -> Result<bool, Error> {
        let status = Command::new("flock")
            .args(["-n", &task.lock_file(), "true"])
            .current_dir(self.work())
            .status()?;
        Ok(!status.success())
    }

    fn processes(&mut self, target: Target) -> Result<Vec<Process>, Error> {
        // What the programs are told is the path they see, not the one this process reaches it by.
        let folder = self.state.join("adam").join(NAME);
        let folder: &OsStr = folder.as_os_str();
        let core = name_of(&self.programs.core);
        let brain = name_of(&self.programs.brain);
        let connection = name_of(match self.computer {
            Computer::Sandbox => &self.programs.sandbox,
            Computer::Linked { .. } => &self.programs.mica,
        });
        let tools = name_of(&self.programs.tools);
        let launcher = fault::processes(name_of(&self.programs.launcher), folder)?;
        let below = |program| -> Result<Vec<Pid>, Error> {
            let mut found = Vec::new();
            for one in &launcher {
                found.extend(fault::below(*one, program)?);
            }
            Ok(found)
        };
        let pids = match target {
            Target::Core => fault::processes(core, folder)?,
            Target::Brain => below(Some(brain))?,
            Target::Computer => below(Some(connection))?,
            Target::ToolServer => below(Some(tools))?,
            Target::Launcher => launcher.clone(),
            Target::LauncherAndBoxes => {
                let mut all = below(None)?;
                all.extend(&launcher);
                all
            }
            Target::WholeBody => {
                let command_line = Pid::from_raw(self.command_line.id().cast_signed());
                let mut all = command_line.into_iter().collect::<Vec<_>>();
                all.extend(fault::processes(core, folder)?);
                all.extend(below(Some(brain))?);
                all.extend(below(Some(connection))?);
                all.extend(below(Some(tools))?);
                all.extend(&launcher);
                all
            }
        };
        Ok(processes_of(pids))
    }

    fn fault(&mut self, what: Fault, processes: &[Process]) -> Result<(), Error> {
        for one in processes {
            if self.is_alive(*one)
                && let Some(pid) = Pid::from_raw(one.pid)
            {
                fault::put(what, pid)?;
            }
        }
        Ok(())
    }

    fn is_stopped(&mut self, process: Process) -> bool {
        stop::is_stopped(process.pid)
    }

    fn is_alive(&mut self, process: Process) -> bool {
        // Reaps the command line, so that it does not count as there after its end.
        let _ = self.command_line.try_wait();
        started(process.pid) == Some(process.started)
    }

    async fn revive(&mut self) -> Result<(), Error> {
        self.command_line.wait()?;
        // `run` is refused while the old core or launcher still answers.
        let end = Instant::now() + Duration::from_secs(60);
        while !self.processes(Target::Launcher)?.is_empty()
            || !self.processes(Target::Core)?.is_empty()
        {
            if Instant::now() > end {
                return Err("the programs outlive the command line".into());
            }
            sleep(Duration::from_millis(20)).await;
        }
        self.run_again()
    }

    async fn restart(&mut self) -> Result<(), Error> {
        let status = Command::new(&self.programs.adam)
            .args(["stop", NAME])
            .env("XDG_STATE_HOME", &self.state)
            .status()?;
        if !status.success() {
            return Err(format!("adam stop: {status}").into());
        }
        self.command_line.wait()?;
        self.run_again()
    }

    fn end(&mut self) -> Result<(), Error> {
        self.command_line.kill()?;
        self.command_line.wait()?;
        Ok(())
    }

    fn usage(&mut self, processes: &[Process]) -> Result<(u64, u64, u64), Error> {
        let (mut kib, mut open) = (0, 0);
        for one in processes {
            // A command may end between the list and this look.
            match measure::process(one.pid) {
                Ok(of) => {
                    kib += of.0;
                    open += of.1;
                }
                Err(_) if !self.is_alive(*one) => {}
                // The supervisor of a box keeps its open files to itself.
                Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok((kib, open, measure::disk(&self.folder())))
    }

    fn arm(&mut self, name: &str, point: &str) -> Result<(), Error> {
        Ok(stop::arm(&self.folder(), name, point, 1)?)
    }

    fn disarm(&mut self, name: &str) -> Result<(), Error> {
        Ok(stop::disarm(&self.folder(), name)?)
    }

    fn held_supervisors(&mut self) -> Vec<PathBuf> {
        stop::held_supervisors(&self.folder())
    }

    fn release(&mut self, supervisor: &Path) -> Result<(), Error> {
        Ok(stop::release(supervisor)?)
    }

    fn supervisor_lives(&mut self, supervisor: &Path) -> bool {
        let Ok(alive) = fs::metadata(supervisor.join("alive")) else {
            return false;
        };
        // The supervisor holds a lock on this file for as long as it lives.
        let inode = format!(":{}", alive.ino());
        fs::read_to_string("/proc/locks").is_ok_and(|locks| {
            locks
                .lines()
                .any(|line| line.split_whitespace().any(|field| field.ends_with(&inode)))
        })
    }

    fn fill_disk(&mut self) -> Result<(), Error> {
        Ok(self.small_disk.as_ref().ok_or("no small disk")?.fill()?)
    }

    fn free_disk(&mut self) -> Result<(), Error> {
        Ok(self.small_disk.as_ref().ok_or("no small disk")?.free()?)
    }

    fn requests(&mut self) -> Vec<String> {
        self.model.requests()
    }

    fn exchanges(&mut self) -> Vec<(Call, Option<Outcome>)> {
        self.model.exchanges()
    }

    fn learned(&mut self) -> Vec<String> {
        self.model.learned()
    }

    fn failed_requests(&mut self) -> usize {
        self.model.failed_requests()
    }

    fn fail(&mut self, failure: Option<ApiFailure>) {
        self.model.fail(failure);
    }

    fn cut(&mut self, cut: bool) -> Result<(), Error> {
        let Computer::Linked { link, .. } = &self.computer else {
            return Err("the computer of this body is behind no link".into());
        };
        link.cut(cut);
        Ok(())
    }
}

fn run(
    programs: &Programs,
    computer: &Computer,
    home: &Path,
    state: &Path,
    wrap: &[String],
) -> Result<Child, Error> {
    let mut command = match wrap.split_first() {
        Some((first, rest)) => {
            let mut command = Command::new(first);
            command.args(rest).arg(&programs.adam);
            command
        }
        None => Command::new(&programs.adam),
    };
    command.arg("run").arg(home.join("spec.yaml"));
    let names: &[&str] = match computer {
        Computer::Sandbox => &["model"],
        Computer::Linked { .. } => &["model", "node"],
    };
    for name in names {
        let mut key = std::ffi::OsString::from(format!("{name}="));
        key.push(home.join(name));
        command.arg("--key").arg(key);
    }
    Ok(command
        .arg("--core")
        .arg(&programs.core)
        .arg("--launcher")
        .arg(&programs.launcher)
        .env("XDG_STATE_HOME", state)
        .stdin(Stdio::null())
        .spawn()?)
}

impl Drop for Body {
    fn drop(&mut self) {
        // Said when the test fails, since the folder goes.
        self.tell_logs();
        // Everything below the command line first; the folder goes after it.
        if let Ok(all) = self.processes(Target::LauncherAndBoxes) {
            let _ = self.fault(Fault::Kill, &all);
        }
        let _ = self.command_line.kill();
        let _ = self.command_line.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}
