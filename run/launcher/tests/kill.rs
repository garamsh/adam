//! A launcher that dies at any place of `stop-points`, and one that comes anew: the next one takes
//! over what ran, answers what is asked again, runs no command twice and leaves no process.

#![expect(clippy::expect_used, reason = "a test fails by panicking")]
#![expect(clippy::panic, reason = "a test fails by panicking")]

use std::fs;
use std::io::{ErrorKind, Read as _};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd};
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_launcher::Layout;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};
use sha2::{Digest as _, Sha256};

const PATIENCE: Duration = Duration::from_secs(30);

/// The places that the sequence below does not pass: a log is cut only when it is large.
const NOT_PASSED: [&str; 2] = ["log.after", "log.before"];

const KEY: &str = "abcdefghijkl-1";

/// The launcher stopped, at the place that was armed.
struct Stopped;

struct Launcher {
    child: Child,
}

impl Launcher {
    fn new(folder: &Path) -> Self {
        let child = Command::new(env!("CARGO_BIN_EXE_adam-launcher"))
            .arg("--dir")
            .arg(folder)
            .stdin(Stdio::null())
            .spawn()
            .expect("started");
        Self { child }
    }

    fn stopped(&mut self) -> bool {
        assert!(
            self.child.try_wait().expect("asked").is_none(),
            "the launcher ended by itself"
        );
        let stat =
            fs::read_to_string(format!("/proc/{}/stat", self.child.id())).expect("its state");
        stat.rsplit(')')
            .next()
            .is_some_and(|rest| rest.trim_start().starts_with('T'))
    }

    fn connect(&mut self, path: &Path) -> Result<Peer, Stopped> {
        let until = Instant::now() + PATIENCE;
        loop {
            if let Ok(socket) = UnixStream::connect(path) {
                socket
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .expect("a timeout");
                return Ok(Peer {
                    socket,
                    read: Vec::new(),
                });
            }
            if self.stopped() {
                return Err(Stopped);
            }
            assert!(Instant::now() < until, "{path:?} does not listen");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Drop for Launcher {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Peer {
    socket: UnixStream,
    read: Vec<u8>,
}

impl Peer {
    fn send(&mut self, message: &impl prost::Message, files: &[BorrowedFd<'_>]) {
        let body = prost::Message::encode_to_vec(message);
        let length = u32::try_from(body.len()).expect("a length").to_be_bytes();
        let frame = [&length[..], &body].concat();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        if !files.is_empty() {
            assert!(control.push(SendAncillaryMessage::ScmRights(files)));
        }
        // A launcher that stopped takes it into the socket, or is seen at the next read.
        let slices = [std::io::IoSlice::new(&frame)];
        let _ = sendmsg(&self.socket, &slices, &mut control, SendFlags::NOSIGNAL);
    }

    fn receive<M: prost::Message + Default>(
        &mut self,
        launcher: &mut Launcher,
    ) -> Result<M, Stopped> {
        let until = Instant::now() + PATIENCE;
        loop {
            if let Some(header) = self.read.first_chunk::<4>() {
                let end = 4 + u32::from_be_bytes(*header) as usize;
                if self.read.len() >= end {
                    let message =
                        <M as prost::Message>::decode(&self.read[4..end]).expect("a message");
                    self.read.drain(..end);
                    return Ok(message);
                }
            }
            let mut chunk = [0; 4096];
            match self.socket.read(&mut chunk) {
                Ok(0) => panic!("the connection ended"),
                Ok(n) => self.read.extend_from_slice(&chunk[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    if launcher.stopped() {
                        return Err(Stopped);
                    }
                    assert!(Instant::now() < until, "no answer");
                }
                Err(e) => panic!("{e}"),
            }
        }
    }
}

fn name(key: &str) -> Option<wire::BoxName> {
    Some(wire::BoxName {
        repeat_key: key.to_owned(),
        sending: 1,
    })
}

/// A body's folder and the program of its plugin.
struct Body {
    folder: tempfile::TempDir,
    /// What the plugin's program sleeps for, by which its process is found.
    seconds: String,
    program: core::Program,
}

impl Body {
    fn new() -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder.path().join("b"))
            .expect("made");
        let path = folder.path().join("connection");
        let folder_name = folder.path().to_string_lossy();
        let own = Sha256::digest(folder_name.as_bytes());
        let seconds = format!(
            "300.{}",
            u32::from_be_bytes([own[0], own[1], own[2], own[3]])
        );
        let content = format!("#!/bin/sh\nexec sleep {seconds}\n");
        fs::write(&path, &content).expect("written");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).expect("runnable");
        let program = core::Program {
            path: path.to_str().expect("a path").to_owned(),
            digest: Sha256::digest(content.as_bytes()).to_vec().into(),
            arguments: Vec::new(),
        };
        Self {
            folder,
            seconds,
            program,
        }
    }

    fn path(&self) -> PathBuf {
        self.folder.path().join("b")
    }

    fn arm(&self, point: &str) {
        let stop = self.path().join("stop/launcher");
        fs::create_dir_all(&stop).expect("made");
        fs::write(stop.join("stop-at"), format!("{point} 1\n")).expect("armed");
    }

    /// What the core and the sandbox ask of a launcher, in one go. Every request is answered,
    /// with yes or with no.
    fn ask_all(
        &self,
        launcher: &mut Launcher,
        instance: &str,
        started: &mut bool,
    ) -> Result<(), Stopped> {
        use wire::core_to_launcher::Request;
        use wire::launcher_to_sandbox::Message as Told;
        use wire::sandbox_to_launcher::Request as Ask;

        let folder = self.path();
        let mut core = launcher.connect(&folder.join("launcher.sock"))?;
        let mut asked = 0;
        let mut ask = |core: &mut Peer,
                       launcher: &mut Launcher,
                       request: Request,
                       files: &[BorrowedFd<'_>]| {
            asked += 1;
            let message = wire::CoreToLauncher {
                id: asked,
                request: Some(request),
            };
            core.send(&message, files);
            loop {
                let answer: wire::LauncherToCore = core.receive(launcher)?;
                if answer.id == asked {
                    return Ok(answer.message.expect("a message"));
                }
            }
        };

        let (_ordinary, other) = UnixStream::pair().expect("a pair");
        let (_urgent, second) = UnixStream::pair().expect("a pair");
        let start = wire::StartPlugin {
            plugin: "connection".to_owned(),
            instance: instance.to_owned(),
            program: Some(self.program.clone()),
            command_box: Some(core::Box {
                folders: vec![core::Folder {
                    source: String::new(),
                    target: "/work".to_owned(),
                    writable: true,
                }],
                ..core::Box::default()
            }),
            ..wire::StartPlugin::default()
        };
        let files = [other.as_fd(), second.as_fd()];
        let answer = ask(&mut core, launcher, Request::StartPlugin(start), &files)?;
        *started = matches!(answer, wire::launcher_to_core::Message::PluginStarted(_));
        assert!(*started, "{answer:?}");

        let mut boxes = launcher.connect(&Layout::of(&folder).door().join("boxes.sock"))?;
        let mut sent = 0;
        let mut sandbox = |boxes: &mut Peer, launcher: &mut Launcher, request: Ask| {
            sent += 1;
            let message = wire::SandboxToLauncher {
                id: sent,
                request: Some(request),
            };
            boxes.send(&message, &[]);
            loop {
                let told: wire::LauncherToSandbox = boxes.receive(launcher)?;
                if told.id == sent {
                    return Ok(told.message.expect("a message"));
                }
            }
        };
        // A stop before the start, which settles the name.
        let stop = wire::SignalBox {
            name: name("abcdefghijkl-2"),
            signal: 15,
            why: "cancel".to_owned(),
            ..wire::SignalBox::default()
        };
        sandbox(&mut boxes, launcher, Ask::SignalBox(stop))?;
        let open = wire::OpenBox {
            name: name(KEY),
            command: ["sh", "-c", "echo ran >> /work/ran"]
                .map(str::to_owned)
                .into(),
            start_within: Some(prost_types::Duration {
                seconds: 20,
                nanos: 0,
            }),
            max_output_bytes: 4096,
            ..wire::OpenBox::default()
        };
        let opened = sandbox(&mut boxes, launcher, Ask::OpenBox(open))?;
        // A launcher that died after it started the command left it running, and what runs is not
        // forgotten.
        if matches!(opened, Told::BoxExists(_)) {
            let look = wire::LookAtBox { name: name(KEY) };
            while matches!(
                sandbox(&mut boxes, launcher, Ask::LookAtBox(look.clone()))?,
                Told::BoxState(s) if matches!(s.state, Some(wire::box_state::State::Running(_)))
            ) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        if matches!(opened, Told::BoxOpened(_)) {
            loop {
                let told: wire::LauncherToSandbox = boxes.receive(launcher)?;
                if matches!(
                    told.message,
                    Some(Told::BoxState(s))
                        if !matches!(s.state, Some(wire::box_state::State::Running(_)))
                ) {
                    break;
                }
            }
        }
        let forget = wire::ForgetBox {
            repeat_key: KEY.to_owned(),
        };
        sandbox(&mut boxes, launcher, Ask::ForgetBox(forget))?;
        let erase = wire::EraseBoxes {
            key_prefix: "abcdefghijkl-".to_owned(),
            ..wire::EraseBoxes::default()
        };
        let erased = sandbox(&mut boxes, launcher, Ask::EraseBoxes(erase))?;
        assert!(matches!(erased, Told::BoxesErased(_)), "{erased:?}");

        let end = wire::EndPlugin {
            plugin: "connection".to_owned(),
            instance: instance.to_owned(),
            grace_ms: 0,
        };
        ask(&mut core, launcher, Request::EndPlugin(end), &[])?;
        Ok(())
    }

    /// The processes of the plugin's program that live.
    fn plugins(&self) -> Vec<Pid> {
        let wanted = format!("sleep\0{}\0", self.seconds);
        fs::read_dir("/proc")
            .expect("the processes")
            .flatten()
            .filter(|entry| {
                fs::read(entry.path().join("cmdline")).is_ok_and(|line| line == wanted.as_bytes())
            })
            .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
            .map(Pid::from_raw)
            .collect()
    }

    /// Waits until as many processes of the plugin's program live.
    fn wait_for_plugins(&self, wanted: usize, what: &str) {
        let until = Instant::now() + PATIENCE;
        while self.plugins().len() != wanted {
            assert!(
                Instant::now() < until,
                "{what}: {} live",
                self.plugins().len()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends what the sequence may have left running, and says what runs then.
    fn take_over(
        &self,
        launcher: &mut Launcher,
        started: bool,
        point: &str,
    ) -> Vec<wire::RunningPlugin> {
        use wire::core_to_launcher::Request;
        use wire::launcher_to_core::Message;

        let Ok(mut core) = launcher.connect(&self.path().join("launcher.sock")) else {
            panic!("the next launcher stopped");
        };
        let mut id = 0;
        let mut ask = |core: &mut Peer, launcher: &mut Launcher, request| {
            id += 1;
            core.send(
                &wire::CoreToLauncher {
                    id,
                    request: Some(request),
                },
                &[],
            );
            loop {
                let Ok(answer) = core.receive::<wire::LauncherToCore>(launcher) else {
                    panic!("the next launcher stopped");
                };
                if answer.id == id {
                    return answer.message.expect("a message");
                }
            }
        };
        let listed = |message| match message {
            Message::Listing(listing) => listing.plugins,
            other => panic!("{other:?}"),
        };
        let running = listed(ask(&mut core, launcher, Request::List(wire::List {})));
        // What was said to have started is taken over, and lives.
        if started {
            assert!(
                running.iter().any(|p| p.instance == "one"),
                "{point}: {running:?}"
            );
            self.wait_for_plugins(1, point);
        }
        for plugin in running {
            let end = wire::EndPlugin {
                plugin: plugin.plugin,
                instance: plugin.instance,
                grace_ms: 0,
            };
            ask(&mut core, launcher, Request::EndPlugin(end));
        }
        listed(ask(&mut core, launcher, Request::List(wire::List {})))
    }
}

impl Drop for Body {
    /// A check that failed leaves nothing running either.
    fn drop(&mut self) {
        for process in self.plugins() {
            let _ = kill(process, Signal::SIGKILL);
        }
    }
}

/// Runs the sequence with a launcher that dies at `point`. None: it never came there.
fn dies_at(point: &str) -> Option<()> {
    let body = Body::new();
    body.arm(point);
    let mut started = false;
    {
        let mut first = Launcher::new(&body.path());
        if body.ask_all(&mut first, "one", &mut started).is_ok() {
            return None;
        }
    }
    fs::remove_file(body.path().join("stop/launcher/stop-at")).expect("disarmed");
    let mut next = Launcher::new(&body.path());
    let left = body.take_over(&mut next, started, point);
    assert!(left.is_empty(), "{point}: {left:?}");
    // Also a plugin whose start was never answered.
    body.wait_for_plugins(0, point);
    assert!(
        body.ask_all(&mut next, "two", &mut false).is_ok(),
        "{point}: stopped"
    );
    let ran = fs::read_to_string(Layout::of(body.path()).made().join("ran")).unwrap_or_default();
    assert!(ran.lines().count() <= 1, "{point}: it ran twice");
    body.wait_for_plugins(0, point);
    Some(())
}

#[test]
fn a_launcher_that_dies_at_any_write_is_taken_over() {
    let points = include_str!("../stop-points");
    let missed: Vec<&str> = std::thread::scope(|scope| {
        let runs: Vec<_> = points
            .lines()
            .map(|point| (point, scope.spawn(move || dies_at(point))))
            .collect();
        runs.into_iter()
            .filter_map(|(point, run)| match run.join() {
                Ok(Some(())) => None,
                Ok(None) => Some(point),
                Err(_) => panic!("{point} failed"),
            })
            .collect()
    });
    assert_eq!(missed, NOT_PASSED);
}

/// Lets the launcher open a command, kills the box's supervisor at `point`, and returns the state of
/// the box and how often the command ran. None: the supervisor never came there.
fn supervisor_dies_at(point: &str) -> Option<(wire::box_state::State, usize)> {
    use wire::launcher_to_sandbox::Message as Told;
    use wire::sandbox_to_launcher::Request as Ask;

    let body = Body::new();
    // The box has its record and no supervisor yet, so this is where its stop file is put.
    body.arm("box-name.after");
    let mut launcher = Launcher::new(&body.path());
    assert!(body.ask_all(&mut launcher, "one", &mut false).is_err());
    let at = Layout::of(body.path());
    let record = at.boxes().join(KEY).join("1");
    fs::write(record.join("stop-at"), format!("{point} 1\n")).expect("armed");
    fs::remove_file(body.path().join("stop/launcher/stop-at")).expect("disarmed");
    let pid = Pid::from_raw(i32::try_from(launcher.child.id()).expect("a pid"));
    kill(pid, Signal::SIGCONT).expect("goes on");

    let mut boxes = launcher
        .connect(&at.door().join("boxes.sock"))
        .unwrap_or_else(|_| panic!("the launcher stopped"));
    let mut id = 0;
    let mut look = |boxes: &mut Peer, launcher: &mut Launcher| {
        id += 1;
        let name = name(KEY);
        boxes.send(
            &wire::SandboxToLauncher {
                id,
                request: Some(Ask::LookAtBox(wire::LookAtBox { name })),
            },
            &[],
        );
        loop {
            let Ok(told) = boxes.receive::<wire::LauncherToSandbox>(launcher) else {
                panic!("the launcher stopped");
            };
            if told.id == id {
                let Some(Told::BoxState(state)) = told.message else {
                    panic!("{:?}", told.message);
                };
                return state.state.expect("a state");
            }
        }
    };

    let record = adam_box::Record::at(record);
    let until = Instant::now() + PATIENCE;
    let mut passed = false;
    loop {
        // The supervisor is the first process of its box, which no signal from there stops: it
        // says where it waits.
        if at.boxes().join(KEY).join("1/stopped-at").exists() {
            let supervisor = record.supervisor().expect("looked").expect("a supervisor");
            let supervisor = Pid::from_raw(supervisor.as_raw_nonzero().get());
            kill(supervisor, Signal::SIGKILL).expect("killed");
            break;
        }
        // Only read: to ask the launcher would settle a box that is still to start.
        let state = record.state().expect("the state");
        // An end is written before the point after it says that it waits there, so it tells that the
        // point was passed by only once the supervisor is gone.
        if matches!(state.status, adam_box::Status::Ended { .. })
            && record.supervisor().expect("looked").is_none()
        {
            passed = true;
            break;
        }
        assert!(Instant::now() < until, "{point}: {state:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let state = loop {
        let state = look(&mut boxes, &mut launcher);
        if matches!(
            state,
            wire::box_state::State::Ended(_) | wire::box_state::State::NotStarted(_)
        ) {
            break state;
        }
        assert!(Instant::now() < until, "{point}: {state:?}");
        std::thread::sleep(Duration::from_millis(20));
    };
    let ran = fs::read_to_string(at.made().join("ran")).unwrap_or_default();
    (!passed).then(|| (state, ran.lines().count()))
}

#[test]
fn a_command_whose_supervisor_dies_at_any_write_runs_at_most_once_and_is_not_misreported() {
    // A refusal is written only for a box that is refused.
    let points = include_str!("../../box/stop-points")
        .lines()
        .filter(|p| p.starts_with("supervisor-") && !p.starts_with("supervisor-refusal"));
    for point in points {
        let (state, ran) = supervisor_dies_at(point).expect("passed by");
        assert!(ran <= 1, "{point}: it ran twice");
        if matches!(state, wire::box_state::State::NotStarted(_)) {
            assert_eq!(ran, 0, "{point}: {state:?}");
        }
    }
}
