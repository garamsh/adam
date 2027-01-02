//! The launcher that a part of the kinds `command` and `files` has its boxes from
//! (`adam.launcher.v1beta2`), played without a box: a command is a process group of this machine. A part that
//! runs its commands itself does not connect to it. There is no wall here: it is for tests only.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use prost::Message as _;
use rustix::process::{Pid, Signal, kill_process_group};
use wire::box_state::State;
use wire::launcher_to_sandbox::Message as Answer;
use wire::sandbox_to_launcher::Request;

use crate::guard::Guard;

type Name = (String, u32);

#[derive(Default)]
struct Kept {
    boxes: BTreeMap<Name, wire::BoxState>,
    /// The process groups that still run.
    groups: BTreeMap<Name, Pid>,
    forgotten: BTreeSet<String>,
    erased: Vec<String>,
    connection: Option<UnixStream>,
    connected: bool,
    made: u64,
    /// The mark of the last `KeepMark`, 0 with none.
    mark: u64,
    /// Nobody is served before this.
    away_until: Option<Instant>,
    unit: wire::Unit,
    /// Where what is kept is written, so that it is there after a new start.
    file: Option<PathBuf>,
    /// Who ends the commands when this process is gone.
    guard: Option<Guard>,
}

/// What is kept on the disk.
#[derive(Clone, PartialEq, prost::Message)]
struct Saved {
    #[prost(message, repeated, tag = "1")]
    boxes: Vec<wire::BoxState>,
    #[prost(string, repeated, tag = "2")]
    forgotten: Vec<String>,
    #[prost(string, repeated, tag = "3")]
    erased: Vec<String>,
    #[prost(uint64, tag = "4")]
    made: u64,
    #[prost(fixed64, tag = "5")]
    mark: u64,
}

impl Kept {
    /// What a process before this one kept. Its commands are gone with it.
    fn load(file: &Path) -> io::Result<Self> {
        let saved = match fs::read(file) {
            Ok(bytes) => Saved::decode(bytes.as_slice()).map_err(io::Error::other)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Saved::default(),
            Err(error) => return Err(error),
        };
        let boxes = saved.boxes.into_iter().map(|mut state| {
            if matches!(state.state, Some(State::Running(_))) {
                let how = core_wire::process_end::How::Lost(core_wire::Lost {});
                state.state = Some(State::Ended(core_wire::ProcessEnd { how: Some(how) }));
            }
            (name(state.name.clone()), state)
        });
        Ok(Self {
            boxes: boxes.collect(),
            forgotten: saved.forgotten.into_iter().collect(),
            erased: saved.erased,
            made: saved.made,
            mark: saved.mark,
            ..Self::default()
        })
    }

    fn save(&self) -> io::Result<()> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let saved = Saved {
            boxes: self.boxes.values().cloned().collect(),
            forgotten: self.forgotten.iter().cloned().collect(),
            erased: self.erased.clone(),
            made: self.made,
            mark: self.mark,
        };
        let new = file.with_extension("new");
        fs::write(&new, saved.encode_to_vec())?;
        fs::rename(new, file)
    }
}

/// A launcher that serves one unit. Its commands are killed when it is dropped.
pub struct Launcher {
    socket: PathBuf,
    folder: PathBuf,
    outputs: PathBuf,
    read_only: PathBuf,
    kept: Arc<Mutex<Kept>>,
}

fn locked(kept: &Mutex<Kept>) -> MutexGuard<'_, Kept> {
    kept.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Launcher {
    /// Serves in `within`: the unit's folder is `within/folder`, and `within/read-only` is given to read.
    pub fn serve(within: &Path) -> io::Result<Self> {
        let [folder, outputs, read_only] =
            ["folder", "outputs", "read-only"].map(|name| within.join(name));
        fs::create_dir_all(&folder)?;
        fs::create_dir_all(&read_only)?;
        let unit = wire::Unit {
            identity: Some(core_wire::Identity {
                own: "desk-1".to_owned(),
                mark: vec![7; 16].into(),
            }),
            memory_mark: 0,
            folder: folder.display().to_string(),
            outputs: outputs.display().to_string(),
            folders: [(&folder, true), (&read_only, false)]
                .map(|(target, writable)| wire::UnitFolder {
                    target: target.display().to_string(),
                    writable,
                })
                .into(),
        };
        let mut launcher = Self::listen(within.join("boxes.sock"), unit, Kept::default())?;
        launcher.read_only = read_only;
        Ok(launcher)
    }

    /// Serves `unit` on `socket`. What it keeps of commands is in `file`, and `guard` ends them when
    /// this process is gone.
    pub(crate) fn keeping(
        socket: PathBuf,
        unit: wire::Unit,
        file: PathBuf,
        guard: Guard,
    ) -> io::Result<Self> {
        let mut kept = Kept::load(&file)?;
        kept.file = Some(file);
        kept.guard = Some(guard);
        Self::listen(socket, unit, kept)
    }

    /// Serves another unit from here on, which a part hears of after its next start.
    pub(crate) fn serves(&self, unit: wire::Unit) {
        locked(&self.kept).unit = unit;
    }

    fn listen(socket: PathBuf, unit: wire::Unit, mut kept: Kept) -> io::Result<Self> {
        let [folder, outputs] = [&unit.folder, &unit.outputs].map(PathBuf::from);
        fs::create_dir_all(&outputs)?;
        match fs::remove_file(&socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        kept.unit = unit;
        let kept = Arc::new(Mutex::new(kept));
        let (served, into) = (kept.clone(), outputs.clone());
        // It ends with the process: a check's launcher has nobody to reach it after the check.
        thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(connection) = connection else { return };
                let away = locked(&served).away_until;
                if away.is_some_and(|until| Instant::now() < until) {
                    continue;
                }
                let _broke = answer(connection, &served, &into);
            }
        });
        Ok(Self {
            socket,
            folder,
            outputs,
            read_only: PathBuf::new(),
            kept,
        })
    }

    /// Where it is reached.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The folder that commands start in.
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The folder that is given to read only.
    pub fn read_only(&self) -> &Path {
        &self.read_only
    }

    /// The folder with the outputs of the commands.
    pub fn outputs(&self) -> &Path {
        &self.outputs
    }

    /// The part has asked it something.
    pub fn used(&self) -> bool {
        locked(&self.kept).connected
    }

    /// Breaks the connection and serves nobody for this long. What runs goes on.
    pub fn go_away(&self, for_this_long: Duration) {
        let mut kept = locked(&self.kept);
        kept.away_until = Some(Instant::now() + for_this_long);
        if let Some(connection) = kept.connection.take() {
            // It may be closed already.
            let _gone = connection.shutdown(Shutdown::Both);
        }
    }

    /// How many commands it keeps something of.
    pub fn kept(&self) -> usize {
        locked(&self.kept).boxes.len()
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        for group in locked(&self.kept).groups.values() {
            // It may have ended already.
            let _gone = kill_process_group(*group, Signal::KILL);
        }
    }
}

fn write(connection: &mut UnixStream, id: u64, message: Answer) -> io::Result<()> {
    let message = wire::LauncherToSandbox {
        id,
        message: Some(message),
    };
    let bytes = message.encode_to_vec();
    let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    connection.write_all(&[&length.to_be_bytes()[..], &bytes].concat())
}

fn answer(mut connection: UnixStream, kept: &Arc<Mutex<Kept>>, outputs: &Path) -> io::Result<()> {
    locked(kept).connection = Some(connection.try_clone()?);
    loop {
        let mut length = [0; 4];
        connection.read_exact(&mut length)?;
        let mut bytes = vec![0; u32::from_be_bytes(length) as usize];
        connection.read_exact(&mut bytes)?;
        let asked = wire::SandboxToLauncher::decode(bytes.as_slice()).map_err(io::Error::other)?;
        let Some(request) = asked.request else {
            continue;
        };
        // Held while the answer is written, so that no event cuts into it.
        let mut now = locked(kept);
        now.connected = true;
        let answer = match request {
            Request::GetUnit(_) => Answer::Unit(wire::Unit {
                memory_mark: now.mark,
                ..now.unit.clone()
            }),
            Request::KeepMark(keep) => {
                now.mark = keep.mark;
                Answer::MarkKept(wire::MarkKept {})
            }
            Request::OpenBox(open) => open_box(&mut now, kept, open, outputs),
            Request::LookAtBox(look) => Answer::BoxState(look_at(&mut now, name(look.name))),
            Request::SignalBox(signal) => Answer::BoxState(signal_box(&mut now, signal)),
            Request::ListBoxes(_) => {
                let names: Vec<Name> = now.boxes.keys().cloned().collect();
                Answer::BoxListing(wire::BoxListing {
                    boxes: names.iter().map(|name| measured(&now, name)).collect(),
                })
            }
            Request::ForgetBox(forget) => {
                let key = forget.repeat_key;
                now.boxes.retain(|name, _| name.0 != key);
                now.forgotten.insert(key.clone());
                Answer::BoxForgotten(wire::BoxForgotten { repeat_key: key })
            }
            Request::EraseBoxes(erase) => {
                let prefix = erase.key_prefix;
                for (name, group) in &now.groups {
                    if name.0.starts_with(&prefix) {
                        let _gone = kill_process_group(*group, Signal::KILL);
                    }
                }
                let gone: Vec<Name> = now.boxes.keys().cloned().collect();
                for name in gone.iter().filter(|name| name.0.starts_with(&prefix)) {
                    if let Some(state) = now.boxes.remove(name) {
                        let _gone = fs::remove_file(state.output_path);
                    }
                }
                now.erased.push(prefix.clone());
                Answer::BoxesErased(wire::BoxesErased { key_prefix: prefix })
            }
        };
        // On the disk before it is said.
        now.save()?;
        write(&mut connection, asked.id, answer)?;
    }
}

fn name(name: Option<wire::BoxName>) -> Name {
    let name = name.unwrap_or_default();
    (name.repeat_key, name.sending)
}

fn empty(name: &Name) -> wire::BoxState {
    wire::BoxState {
        name: Some(wire::BoxName {
            repeat_key: name.0.clone(),
            sending: name.1,
        }),
        ..wire::BoxState::default()
    }
}

/// The state with the size that the output has now.
fn measured(kept: &Kept, name: &Name) -> wire::BoxState {
    let mut state = kept.boxes.get(name).cloned().unwrap_or_else(|| empty(name));
    state.output_bytes = fs::metadata(&state.output_path).map_or(0, |file| file.len());
    state
}

fn not_started(state: &mut wire::BoxState, cause: wire::NotStartedCause) {
    state.state = Some(State::NotStarted(wire::BoxNotStarted {
        cause: cause.into(),
        reason: "it was not started".to_owned(),
    }));
}

/// A name that was never opened is taken by the question.
fn look_at(kept: &mut Kept, name: Name) -> wire::BoxState {
    if !kept.boxes.contains_key(&name) {
        let mut state = empty(&name);
        not_started(&mut state, wire::NotStartedCause::Asked);
        kept.boxes.insert(name.clone(), state);
    }
    measured(kept, &name)
}

fn signal_box(kept: &mut Kept, asked: wire::SignalBox) -> wire::BoxState {
    let name = name(asked.name);
    if !kept.boxes.contains_key(&name) {
        let mut state = empty(&name);
        let cause = match asked.why.is_empty() {
            true => wire::NotStartedCause::Asked,
            false => wire::NotStartedCause::Cancelled,
        };
        not_started(&mut state, cause);
        state.why = asked.why;
        kept.boxes.insert(name.clone(), state);
        return measured(kept, &name);
    }
    if let Some(group) = kept.groups.get(&name).copied() {
        if !asked.why.is_empty()
            && let Some(state) = kept.boxes.get_mut(&name)
        {
            state.why = asked.why;
        }
        if let Some(signal) = Signal::from_named_raw(asked.signal) {
            let _gone = kill_process_group(group, signal);
        }
        if asked.kill_after_ms > 0 {
            let after = Duration::from_millis(asked.kill_after_ms.into());
            thread::spawn(move || {
                thread::sleep(after);
                let _gone = kill_process_group(group, Signal::KILL);
            });
        }
    }
    measured(kept, &name)
}

fn open_box(
    kept: &mut Kept,
    shared: &Arc<Mutex<Kept>>,
    open: wire::OpenBox,
    outputs: &Path,
) -> Answer {
    let name = name(open.name);
    let key = &name.0;
    if kept.boxes.contains_key(&name)
        || kept.forgotten.contains(key)
        || kept.erased.iter().any(|prefix| key.starts_with(prefix))
    {
        return Answer::BoxExists(wire::BoxExists {
            name: empty(&name).name,
        });
    }
    kept.made += 1;
    let mut state = empty(&name);
    let path = outputs.join(kept.made.to_string());
    state.output_path = path.display().to_string();
    let spawned = File::create(&path).and_then(|output| {
        let (program, arguments) = open.command.split_first().ok_or(io::ErrorKind::NotFound)?;
        Command::new(program)
            .args(arguments)
            .current_dir(&open.folder)
            .envs(&open.environment)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .process_group(0)
            .spawn()
    });
    match spawned {
        Ok(mut child) => {
            state.state = Some(State::Running(wire::BoxRunning {}));
            let group = i32::try_from(child.id()).ok().and_then(Pid::from_raw);
            if let Some(group) = group {
                kept.groups.insert(name.clone(), group);
                if let Some(guard) = &kept.guard {
                    guard.started(group);
                }
            }
            kept.boxes.insert(name.clone(), state.clone());
            let (shared, name) = (shared.clone(), name.clone());
            thread::spawn(move || {
                let status = child.wait();
                let mut kept = locked(&shared);
                kept.groups.remove(&name);
                // What a command leaves behind ends with it, as in a box.
                if let Some(group) = group {
                    let _gone = kill_process_group(group, Signal::KILL);
                    if let Some(guard) = &kept.guard {
                        guard.ended(group);
                    }
                }
                let how = status.ok().and_then(|status| match status.code() {
                    Some(code) => Some(core_wire::process_end::How::ExitStatus(code)),
                    None => status.signal().map(core_wire::process_end::How::Signal),
                });
                // Gone when it was forgotten or erased meanwhile.
                let Some(state) = kept.boxes.get_mut(&name) else {
                    return;
                };
                state.state = Some(State::Ended(core_wire::ProcessEnd { how }));
                let state = measured(&kept, &name);
                if let Err(why) = kept.save() {
                    eprintln!("what the commands did is not kept: {why}");
                }
                if let Some(connection) = &mut kept.connection {
                    // A part that went away asks for the states when it is back.
                    let _gone = write(connection, 0, Answer::BoxState(state));
                }
            });
        }
        Err(_) => {
            let cause = match Path::new(&open.folder).is_dir() {
                true => wire::NotStartedCause::Unspecified,
                false => wire::NotStartedCause::Folder,
            };
            not_started(&mut state, cause);
            kept.boxes.insert(name.clone(), state.clone());
        }
    }
    Answer::BoxState(state)
}
