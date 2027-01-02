//! One body under test: its folders, `adam run`, a caller of the Body contract and its processes.

use std::ffi::OsStr;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};

use adam_contract::body::v1alpha1 as contract;
use adam_contract::body::v1alpha1::body_service_client::BodyServiceClient;
use adam_contract::body::v1alpha1::event::Data;
use adam_contract::body::v1alpha1::read_events_response::Message;
use adam_contract::text::v1alpha1::Heard;
use rustix::process::Pid;
use tokio::time::{Instant, sleep, timeout};
use tonic::transport::Channel;

use crate::disk::{self, SmallDisk};
use crate::fake::{ApiFailure, FakeModel};
use crate::fault::{self, Fault};
use crate::link::Link;
use crate::model::{Call, Outcome};
use crate::needs::{Programs, name_of};
use crate::rows;
use crate::script::{EDITED_FILE, NUMBERS_FILE, Task};
use crate::subject::{Armed, Events, Process, Setup, Subject, Target, Usage};
use crate::tool_server::ToolServer;
use crate::{Error, measure, stop};

/// The name of the body every test runs.
const NAME: &str = "stability";

/// The window of the fake model, so small that a run of the whole script needs a summary, and how
/// long its answer may be.
const WINDOW: u32 = 7000;
const ANSWER: u32 = 1000;

/// How long the core may take to answer, and the command line to end after `adam stop` said so.
const ANSWERED: Duration = Duration::from_secs(30);

/// How many lines of each log, events and calls of the model a failed row shows.
const LOG_LINES: usize = 20;
const EVENTS: usize = 200;
const CALLS: usize = 12;

/// How many characters of a line of these it shows.
const LINE: usize = 300;

/// More bytes than the launcher lets a plugin's log have (`internal/launcher/logs.go`).
const LONG_LOG: u64 = (16 << 20) + 1;

/// A path as a scalar of YAML.
fn quoted(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "''"))
}

/// Where the commands of a body run.
enum Computer {
    /// In a box of this machine, in a folder of this source, or in the one the launcher makes.
    Sandbox { source: Option<&'static str> },
    /// Behind a link, with the time it may be away.
    Linked { link: Link, away: Duration },
}

/// The plugin of the connection to the computer, as an entry of the spec.
fn desk(programs: &Programs, computer: &Computer, work: &Path) -> String {
    let (link, away) = match computer {
        Computer::Linked { link, away } => (link, away),
        Computer::Sandbox { source } => {
            let source = source.map_or_else(String::new, |source| format!("source: {source}, "));
            return format!(
                "- name: desk\n  \
                   program: {{path: {}}}\n  \
                   connection:\n    \
                     command_box:\n      \
                       folders: [{{{source}target: /work, writable: true}}]\n",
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
    wrap: Vec<OsString>,
    keep_for: Option<Duration>,
    command_line: Child,
    small_disk: Option<SmallDisk>,
}

impl Body {
    /// Writes the files of a run into a new folder and starts the body in it. A program that is `armed`
    /// is so from its first start on.
    pub fn start(
        programs: &Programs,
        model: FakeModel,
        setup: Setup,
        armed: Option<Armed<'_>>,
    ) -> Result<Body, Error> {
        /// The bodies of one process that began in the same second have different names by it.
        static BEGUN: AtomicU32 = AtomicU32::new(0);
        // Short, since the path of a Unix socket has at most 103 bytes.
        let home = std::env::temp_dir().join(format!(
            "adam-{}-{:x}-{}",
            std::process::id(),
            SystemTime::UNIX_EPOCH.elapsed()?.as_secs() & 0xf_ffff,
            BEGUN.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(home.join("work"))?;
        let state = home.join("state");
        fs::create_dir_all(&state)?;
        if let Some(Armed { name, point }) = armed {
            if setup == Setup::SmallDisk {
                return Err("the small disk is not there before the body runs".into());
            }
            stop::arm(&state.join("adam").join(NAME), name, point, 1)?;
        }
        let computer = match setup {
            Setup::Linked(away) => Computer::Linked {
                link: Link::start(&programs.fake_node, &home.join("work"))?,
                away,
            },
            Setup::MadeFolder => Computer::Sandbox { source: None },
            _ => Computer::Sandbox {
                source: Some("work"),
            },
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
        let mounts = match &computer {
            Computer::Linked { link, .. } => {
                let hosts = home.join("hosts");
                fs::write(&hosts, link.hosts())?;
                vec!["--ro-bind".into(), hosts.into(), "/etc/hosts".into()]
            }
            Computer::Sandbox { .. } if setup == Setup::SmallDisk => vec![
                "--size".into(),
                disk::SIZE.to_string().into(),
                "--tmpfs".into(),
                state.clone().into(),
            ],
            Computer::Sandbox { .. } => Vec::new(),
        };
        let mut wrap: Vec<OsString> = Vec::new();
        if !mounts.is_empty() {
            wrap.extend(["bwrap", "--die-with-parent", "--dev-bind", "/", "/"].map(Into::into));
            wrap.extend(mounts);
            wrap.push("--".into());
        }
        let keep_for = (setup == Setup::ShortKeep).then(rows::kept_for);
        let command_line = run(programs, &computer, &home, &state, &wrap, keep_for)?;
        let mut body = Body {
            programs: programs.clone(),
            model,
            computer,
            _tool_server: tool_server,
            home,
            state,
            wrap,
            keep_for,
            command_line,
            small_disk: None,
        };
        if setup == Setup::SmallDisk {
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
        if self.small_disk.is_none() {
            return folder;
        }
        match self.inner() {
            Ok(Some(inner)) => seen_by(inner, &folder).unwrap_or(folder),
            _ => folder,
        }
    }

    /// The folder the commands run in.
    fn work(&self) -> PathBuf {
        match self.computer {
            Computer::Sandbox { source: None } => self.folder().join("launcher/agent/folder"),
            _ => self.home.join("work"),
        }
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

    fn command_line_ends(&mut self) -> Result<(), Error> {
        let end = std::time::Instant::now() + ANSWERED;
        while self.command_line.try_wait()?.is_none() {
            if std::time::Instant::now() > end {
                let pid = self.command_line.id().cast_signed();
                let what = measure::describe(pid);
                return Err(format!("the command line does not end: {what}").into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }

    fn run_again(&mut self) -> Result<(), Error> {
        self.command_line = run(
            &self.programs,
            &self.computer,
            &self.home,
            &self.state,
            &self.wrap,
            self.keep_for,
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

/// Every file in the folder of a body and below it, but for the launcher's copies of the programs, which
/// are large and the same for every body.
fn files_of(body: &Path) -> Result<Vec<PathBuf>, Error> {
    let programs = body.join("launcher/programs");
    let mut files = Vec::new();
    let mut folders = vec![body.to_owned()];
    while let Some(folder) = folders.pop() {
        if folder == programs {
            continue;
        }
        let entries = match fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(format!("{}: {error}", folder.display()).into()),
        };
        for entry in entries {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                folders.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            }
        }
    }
    Ok(files)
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
            let mut client = self.client().await?;
            // A core that dies breaks the connection, so no answer at all is a core that hangs.
            match timeout(ANSWERED, client.say(request.clone())).await {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(status)) if Instant::now() > end => return Err(status.into()),
                Ok(Err(_)) => sleep(Duration::from_millis(100)).await,
                Err(_) => {
                    return Err(format!("an input had no answer within {ANSWERED:?}").into());
                }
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

    async fn forget(&mut self) -> Result<Vec<String>, Error> {
        let request = contract::ForgetRequest {
            key: "forget".to_owned(),
            ..contract::ForgetRequest::default()
        };
        let response = self.client().await?.forget(request).await?;
        Ok(response.into_inner().units_left)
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
                // The core tells of the gap that it leaves when it cannot know that none was lost, as
                // after a stop at the first event. The stream goes on after it.
                Some(Message::Expired(gap)) => {
                    println!("events are missing, and go on after {}", gap.after);
                    events.gaps.push(gap.after);
                }
                None => return Err("an empty event".into()),
            }
        }
        Ok(events)
    }

    fn numbers(&mut self) -> String {
        fs::read_to_string(self.work().join(NUMBERS_FILE)).unwrap_or_default()
    }

    fn edited(&mut self) -> String {
        let mut files: Vec<(u32, PathBuf)> = fs::read_dir(self.work())
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let number = name.strip_prefix(EDITED_FILE)?.parse().ok()?;
                Some((number, entry.path()))
            })
            .collect();
        files.sort();
        let text = files.iter().map(|(_, file)| fs::read_to_string(file));
        text.map(Result::unwrap_or_default).collect()
    }

    fn told_of(&mut self, tasks: &[Task]) -> Result<Vec<(Task, PathBuf)>, Error> {
        let mut told = Vec::new();
        for file in files_of(&self.folder())? {
            // The body goes on, so a file may be gone by now.
            let bytes = match fs::read(&file) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(format!("{}: {error}", file.display()).into()),
            };
            let named = Task::named_in(&bytes);
            let of_file = tasks.iter().filter(|task| named.contains(*task));
            told.extend(of_file.map(|task| (task.clone(), file.clone())));
        }
        Ok(told)
    }

    fn running(&mut self, task: &Task) -> Result<bool, Error> {
        if !self.work().join(task.lock_file()).exists() {
            return Ok(false);
        }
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
            Computer::Sandbox { .. } => &self.programs.sandbox,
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

    fn describe(&self, process: Process) -> String {
        format!("{}: {}", process.pid, measure::describe(process.pid))
    }

    async fn revive(&mut self) -> Result<(), Error> {
        self.command_line_ends()?;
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
        self.end()?;
        self.run_again()
    }

    fn end(&mut self) -> Result<(), Error> {
        let status = Command::new(&self.programs.adam)
            .args(["stop", NAME])
            .env("XDG_STATE_HOME", &self.state)
            .status()?;
        if !status.success() {
            return Err(format!("adam stop: {status}").into());
        }
        self.command_line_ends()
    }

    fn usage(&mut self, processes: &[Process]) -> Result<Usage, Error> {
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
        let folder = self.folder();
        let launcher = folder.join("launcher");
        Ok(Usage {
            memory: kib,
            files: open,
            disk: measure::disk(&folder),
            commands: ["boxes", "outputs", "forgotten"]
                .iter()
                .map(|one| measure::disk(&launcher.join(one)))
                .sum(),
            journal: measure::disk(&folder.join("core/journal.db")),
        })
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

    fn age_forgotten(&mut self) -> Result<(), Error> {
        let long_ago = SystemTime::now() - Duration::from_secs(30 * 24 * 3600);
        let long_ago = long_ago.duration_since(SystemTime::UNIX_EPOCH)?.as_secs();
        let launcher = self.folder().join("launcher");
        let mut found = 0;
        for key in fs::read_dir(launcher.join("forgotten"))? {
            // The target of the link of an entry begins with the time of the forgetting.
            let entry = key?.path();
            let kept = fs::read_link(&entry)?;
            let kept = kept.to_str().ok_or("an entry is not a text")?;
            let (_, rest) = kept.split_once(',').ok_or("an entry has no time")?;
            let aged = launcher.join("aged");
            std::os::unix::fs::symlink(format!("{{\"a\":{long_ago},{rest}"), &aged)?;
            fs::rename(aged, entry)?;
            found += 1;
        }
        if found == 0 {
            return Err("no command was forgotten".into());
        }
        Ok(())
    }

    fn lengthen_a_log(&mut self) -> Result<(), Error> {
        let path = self.folder().join("logs/llm.log");
        fs::File::options()
            .write(true)
            .open(path)?
            .set_len(LONG_LOG)?;
        Ok(())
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

    async fn tell(&mut self) {
        let mut all = format!("the body in {}:\n", self.home.display());
        let mut part = |name: &str, lines: Vec<String>, most: usize| {
            all.push_str(&format!("  {name}, {} in all:\n", lines.len()));
            for line in &lines[lines.len().saturating_sub(most)..] {
                let line: String = line.chars().take(LINE).collect();
                all.push_str(&format!("    {line}\n"));
            }
        };
        match timeout(Duration::from_secs(5), self.status()).await {
            Ok(Ok(status)) => part("status", vec![format!("{status:?}")], 1),
            other => part("no status", vec![format!("{other:?}")], 1),
        }
        if let Ok(Ok(events)) = timeout(Duration::from_secs(5), self.events()).await {
            part("events", events.data().map(told).collect(), EVENTS);
        }
        let calls = self.model.exchanges();
        let calls = calls.iter().map(|call| format!("{call:?}")).collect();
        part("calls of the model", calls, CALLS);
        let logs = fs::read_dir(self.folder().join("logs"));
        for log in logs.into_iter().flatten().flatten() {
            let text = fs::read(log.path()).unwrap_or_default();
            let text = String::from_utf8_lossy(&text);
            let lines = text.lines().map(str::to_owned).collect();
            part(&log.file_name().to_string_lossy(), lines, LOG_LINES);
        }
        println!("{all}");
    }
}

/// One event in one line.
fn told(data: &Data) -> String {
    match data {
        Data::ActionSent(one) => {
            let content = one.content.clone().unwrap_or_default();
            format!(
                "sent {} as {}: {} {:?}",
                one.repeat_key,
                one.sending,
                content.r#type,
                String::from_utf8_lossy(&content.arguments)
            )
        }
        Data::ActionEnded(one) => {
            let end = one.end.clone().unwrap_or_default();
            format!(
                "ended {}: {:?}, {:?}, {}",
                one.repeat_key,
                end.outcome(),
                end.reason(),
                end.message
            )
        }
        Data::ActionOutput(one) => format!("output of {}", one.repeat_key),
        Data::Input(one) => {
            let input = one.input.clone().unwrap_or_default();
            format!("input {}", input.number)
        }
        Data::Unit(one) => format!("unit {}, there: {}", one.unit, one.registered),
        other => format!("{other:?}"),
    }
}

fn run(
    programs: &Programs,
    computer: &Computer,
    home: &Path,
    state: &Path,
    wrap: &[OsString],
    keep_for: Option<Duration>,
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
    if let Some(kept) = keep_for {
        command.arg("--keep-for").arg(kept.as_secs().to_string());
    }
    let names: &[&str] = match computer {
        Computer::Sandbox { .. } => &["model"],
        Computer::Linked { .. } => &["model", "node"],
    };
    for name in names {
        let mut key = OsString::from(format!("{name}="));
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
        // Everything below the command line first; the folder goes after it.
        if let Ok(all) = self.processes(Target::LauncherAndBoxes) {
            let _ = self.fault(Fault::Kill, &all);
        }
        let _ = self.command_line.kill();
        let _ = self.command_line.wait();
        let _ = fs::remove_dir_all(&self.home);
    }
}
