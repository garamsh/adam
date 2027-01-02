//! A body with no box, for tests only: the core as it is released, and before it a launcher that
//! starts each part as a process of this machine. A command box is a process group. There is no
//! wall between anything, no privilege, and no gateway or key is given.
//!
//! All ends with this process: a guard ends the groups. What is kept of commands stays in the
//! folder, so a new start on it goes on where this one was.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Seek as _, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use adam_contract::start::v1alpha1::{Endpoint, Start};
use command_fds::{CommandFdExt as _, FdMapping};
use prost::Message as _;
use rustix::fs::{FlockOperation, flock};
use rustix::process::{Pid, Signal, kill_process_group};
use wire::core_to_launcher::Request;
use wire::launcher_to_core::Message as Told;

use crate::core_side;
use crate::guard::Guard;
use crate::launcher::Launcher;

/// The longest that a body before this one is given to end what it ran.
const LEFT_WITHIN: Duration = Duration::from_secs(10);

/// A part that runs, by its instance.
struct Running {
    plugin: String,
    group: Pid,
}

struct Body {
    folder: PathBuf,
    guard: Guard,
    running: Arc<Mutex<BTreeMap<String, Running>>>,
    /// The launcher of the commands of each part that has them opened.
    boxes: Mutex<BTreeMap<String, Launcher>>,
}

fn locked<T>(held: &Mutex<T>) -> MutexGuard<'_, T> {
    held.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs `core` on `folder` until the core ends. The body's contract is served on `body.sock` there.
/// `guard` is the program that `body-guard` is run of.
///
/// # Errors
///
/// When the folder is in use, or the core or the guard cannot be started.
pub fn run(core: &Path, folder: &Path, guard: &Path) -> io::Result<ExitStatus> {
    fs::create_dir_all(folder)?;
    let folder = folder.canonicalize()?;
    // Held by the guard too, so that the next body waits until what ran here is gone.
    let lock = File::create(folder.join("lock"))?;
    let since = Instant::now();
    while flock(&lock, FlockOperation::NonBlockingLockExclusive).is_err() {
        if since.elapsed() > LEFT_WITHIN {
            return Err(io::Error::other("another body runs on this folder"));
        }
        thread::sleep(Duration::from_millis(10));
    }
    let guard = Guard::start(guard, lock)?;
    let socket = folder.join("launcher.sock");
    match fs::remove_file(&socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(&socket)?;
    let body = Arc::new(Body {
        folder,
        guard,
        running: Arc::default(),
        boxes: Mutex::default(),
    });
    let mut core = Command::new(core)
        .arg("--dir")
        .arg(&body.folder)
        .process_group(0)
        .spawn()?;
    let group = group_of(core.id())?;
    body.guard.started(group);
    let served = body.clone();
    thread::spawn(move || {
        for connection in listener.incoming() {
            let Ok(connection) = connection else { return };
            if let Err(why) = served.serve(connection) {
                eprintln!("the core is served no more: {why}");
            }
        }
    });
    let ended = core.wait();
    body.guard.ended(group);
    ended
}

fn group_of(id: u32) -> io::Result<Pid> {
    let id = i32::try_from(id).ok().and_then(Pid::from_raw);
    id.ok_or_else(|| io::Error::other("no number of a process"))
}

impl Body {
    fn serve(&self, mut core: UnixStream) -> io::Result<()> {
        // Written from here and from who waits for a part, one at a time.
        let to = Arc::new(Mutex::new(core.try_clone()?));
        loop {
            let (id, request, files) = core_side::next(&mut core)?;
            match request {
                Request::List(_) => {
                    let running = locked(&self.running);
                    let plugins = running.iter().map(|(instance, one)| wire::RunningPlugin {
                        plugin: one.plugin.clone(),
                        instance: instance.clone(),
                    });
                    let listing = wire::Listing {
                        plugins: plugins.collect(),
                    };
                    core_side::tell(&locked(&to), id, Told::Listing(listing), None)?;
                }
                Request::StartPlugin(start) => self.start(id, &start, files, &to)?,
                Request::EndPlugin(end) => self.end(id, end, &to)?,
                // Whatever is asked: there is no wall here that a unit could be kept out by.
                Request::CheckUnit(check) => {
                    let lock = match check.reach() {
                        wire::Reach::ThisMachine => Some(File::open("/dev/null")?),
                        _ => None,
                    };
                    let checked = Told::UnitChecked(wire::UnitChecked {
                        allowed: true,
                        reason: String::new(),
                    });
                    let lock = lock.as_ref().map(|file| file.as_fd());
                    core_side::tell(&locked(&to), id, checked, lock)?;
                }
            }
        }
    }

    fn start(
        &self,
        id: u64,
        start: &wire::StartPlugin,
        ends: Vec<OwnedFd>,
        to: &Arc<Mutex<UnixStream>>,
    ) -> io::Result<()> {
        let (plugin, instance) = (start.plugin.clone(), start.instance.clone());
        // Held until the core has heard that it started, so that it never hears of its end first.
        let connection = locked(to);
        let mut child = match self.spawn(start, ends) {
            Ok(child) => child,
            Err(why) => {
                let not = wire::PluginNotStarted {
                    plugin,
                    instance,
                    reason: why.to_string(),
                };
                return core_side::tell(&connection, id, Told::PluginNotStarted(not), None);
            }
        };
        let group = group_of(child.id())?;
        self.guard.started(group);
        let one = Running {
            plugin: plugin.clone(),
            group,
        };
        locked(&self.running).insert(instance.clone(), one);
        let started = wire::PluginStarted {
            plugin: plugin.clone(),
            instance: instance.clone(),
        };
        core_side::tell(&connection, id, Told::PluginStarted(started), None)?;
        drop(connection);
        let (to, guard, running) = (to.clone(), self.guard.clone(), self.running.clone());
        thread::spawn(move || {
            let status = child.wait();
            let _gone = kill_process_group(group, Signal::KILL);
            guard.ended(group);
            locked(&running).remove(&instance);
            let how = status.ok().and_then(|status| match status.code() {
                Some(code) => Some(core_wire::process_end::How::ExitStatus(code)),
                None => status.signal().map(core_wire::process_end::How::Signal),
            });
            let ended = wire::PluginEnded {
                plugin,
                instance,
                end: Some(core_wire::ProcessEnd { how }),
            };
            // A core that is gone hears nothing.
            let _gone = core_side::tell(&locked(&to), 0, Told::PluginEnded(ended), None);
        });
        Ok(())
    }

    /// Ends a part. Who waits for it says that it has ended.
    fn end(&self, id: u64, end: wire::EndPlugin, to: &Mutex<UnixStream>) -> io::Result<()> {
        let group = locked(&self.running)
            .remove(&end.instance)
            .map(|one| one.group);
        let Some(group) = group else {
            let ended = wire::PluginEnded {
                plugin: end.plugin,
                instance: end.instance,
                end: None,
            };
            return core_side::tell(&locked(to), id, Told::PluginEnded(ended), None);
        };
        // It may have ended already.
        let _gone = kill_process_group(group, Signal::TERM);
        let grace = Duration::from_millis(end.grace_ms.into());
        thread::spawn(move || {
            thread::sleep(grace);
            let _gone = kill_process_group(group, Signal::KILL);
        });
        Ok(())
    }

    fn spawn(
        &self,
        start: &wire::StartPlugin,
        ends: Vec<OwnedFd>,
    ) -> io::Result<std::process::Child> {
        let program = start.program.clone().unwrap_or_default();
        let [main, urgent] = <[OwnedFd; 2]>::try_from(ends)
            .map_err(|_| io::Error::other("not two ways to the core"))?;
        let told = told(start, self.commands(start)?)?;
        // No key is given: the pipe is empty.
        let (key, _) = io::pipe()?;
        let files = [main, urgent, told.into(), key.into()];
        let mappings = files
            .into_iter()
            .zip(3..)
            .map(|(parent_fd, child_fd)| FdMapping {
                parent_fd,
                child_fd,
            });
        let mut command = Command::new(&program.path);
        command.args(&program.arguments).process_group(0);
        command
            .fd_mappings(mappings.collect())
            .map_err(io::Error::other)?;
        command.spawn()
    }

    /// Where the part has its command boxes opened, when it has them.
    fn commands(&self, start: &wire::StartPlugin) -> io::Result<Option<PathBuf>> {
        let Some(contents) = &start.command_box else {
            return Ok(None);
        };
        let mut folders = Vec::new();
        let mut own = String::new();
        for folder in &contents.folders {
            // A folder with no source is the agent's own. No folder is put anywhere else than
            // where it is on this machine.
            let path = match folder.source.as_str() {
                "" => {
                    let path = self.folder.join("files");
                    fs::create_dir_all(&path)?;
                    "agent".clone_into(&mut own);
                    path
                }
                source => PathBuf::from(source),
            };
            if !path.is_absolute() || !path.is_dir() {
                let why = format!("no folder of this machine: {}", path.display());
                return Err(io::Error::other(why));
            }
            folders.push(wire::UnitFolder {
                target: path.display().to_string(),
                writable: folder.writable,
            });
        }
        let Some(first) = folders.first() else {
            return Err(io::Error::other("the boxes of commands have no folder"));
        };
        let name = &start.plugin;
        let unit = wire::Unit {
            identity: Some(core_wire::Identity {
                own,
                mark: vec![7; 16].into(),
            }),
            memory_mark: 0,
            folder: first.target.clone(),
            outputs: self
                .folder
                .join(format!("{name}.outputs"))
                .display()
                .to_string(),
            folders,
        };
        let mut boxes = locked(&self.boxes);
        if let Some(launcher) = boxes.get(name) {
            launcher.serves(unit);
            return Ok(Some(launcher.socket().to_owned()));
        }
        let socket = self.folder.join(format!("{name}.boxes"));
        let file = self.folder.join(format!("{name}.kept"));
        let launcher = Launcher::keeping(socket.clone(), unit, file, self.guard.clone())?;
        boxes.insert(name.clone(), launcher);
        Ok(Some(socket))
    }
}

/// What the part reads on descriptor 5: what the core sent, and where it connects to.
fn told(start: &wire::StartPlugin, boxes: Option<PathBuf>) -> io::Result<File> {
    let mut told: Start = start.start.clone().unwrap_or_default();
    let sockets = start.r#box.iter().flat_map(|contents| &contents.sockets);
    told.endpoints = sockets
        .map(|socket| Endpoint {
            name: socket.name.clone(),
            path: socket.source.clone(),
        })
        .collect();
    told.endpoints.extend(boxes.map(|path| Endpoint {
        name: "boxes".to_owned(),
        path: path.display().to_string(),
    }));
    let mut file = tempfile::tempfile()?;
    file.write_all(&told.encode_to_vec())?;
    file.rewind()?;
    Ok(file)
}
