//! The part on a real core: one command and one file, with the launcher played by the test.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::error::Error;
use std::fs;
use std::os::unix::net::UnixListener as StdUnixListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use adam_contract::start::v1alpha1::{Endpoint, Start};
use adam_core_decide::{Joined, Kind, Part};
use adam_core_linux::store::StoreError;
use adam_core_linux::way::{Local, Remote, Run, start};
use adam_link::word::Word as W;
use adam_link::{Act, Hello, Key, Outcome, Piece, Use, Word};
use adam_sdk::channel::channel;
use adam_sdk::kinds::messages::{command, files};
use prost::Message as _;
use sha2::{Digest as _, Sha256};
use tokio::net::UnixListener;

type Failed = Box<dyn Error>;

/// Long enough that a loaded machine does not make the test fail.
const SOON: Duration = Duration::from_secs(20);

/// A core that knows the two kinds, and the sandbox that it started. Ends both when it goes.
struct Body {
    remote: Remote,
    run: Option<JoinHandle<Result<(), StoreError>>>,
    sandbox: Option<Child>,
}

impl Drop for Body {
    fn drop(&mut self) {
        if let Some(mut sandbox) = self.sandbox.take() {
            // It may have ended already.
            let _ = sandbox.kill();
            let _ = sandbox.wait();
        }
        self.remote.end();
        if let Some(run) = self.run.take() {
            let _ = run.join();
        }
    }
}

impl Body {
    fn new(folder: &Path) -> Result<Self, Failed> {
        let mut kinds = Vec::new();
        for kind in [command::KIND, files::KIND] {
            kinds.push(Kind::parse(kind.package).map_err(|error| format!("{error:?}"))?);
        }
        let run = Run::open(folder, move |_| Ok(kinds.clone()))?;
        let remote = run.remote();
        let run = thread::spawn(move || run.run(|_| {}));
        Ok(Self {
            remote,
            run: Some(run),
            sandbox: None,
        })
    }

    /// Starts the sandbox, whose boxes are reached at `boxes`.
    fn sandbox(&mut self, boxes: &Path) -> Result<(), Failed> {
        let info = Start {
            name: "desk".to_owned(),
            endpoints: vec![Endpoint {
                name: "boxes".to_owned(),
                path: boxes.display().to_string(),
            }],
            ..Start::default()
        };
        let command = Command::new(env!("CARGO_BIN_EXE_adam-sandbox"));
        let info = info.encode_to_vec();
        let (_, child) = start(&self.remote, part("desk"), command, &info, b"")?;
        self.sandbox = Some(child);
        Ok(())
    }
}

fn part(name: &str) -> Part {
    Part {
        name: name.into(),
        lost_after_ms: 60_000,
        away_after_ms: 20_000,
        joined: Joined::All,
        shares_memory: false,
        remembers: false,
        reach: adam_link::Reach::Unspecified,
        may_halt: false,
        asks_to_register: false,
        unguarded: Vec::new(),
        trusted: Vec::new(),
    }
}

/// Serves the one unit on `boxes`. A command is run here, without a box, and has ended when it is answered.
fn launcher(boxes: &Path, unit: wire::Unit) -> Result<(), Failed> {
    let listener = StdUnixListener::bind(boxes)?;
    listener.set_nonblocking(true)?;
    let outputs = PathBuf::from(&unit.outputs);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    thread::spawn(move || {
        runtime
            .block_on(async {
                let listener = UnixListener::from_std(listener)?;
                let (socket, _) = listener.accept().await?;
                let (mut sender, mut receiver) = channel::<wire::LauncherToSandbox, _>(socket);
                while let Some(wire::SandboxToLauncher { id, request }) = receiver.receive().await?
                {
                    use wire::launcher_to_sandbox::Message as Answer;
                    use wire::sandbox_to_launcher::Request;
                    let message = match request {
                        Some(Request::GetUnit(_)) => Answer::Unit(unit.clone()),
                        Some(Request::ListBoxes(_)) => {
                            Answer::BoxListing(wire::BoxListing::default())
                        }
                        Some(Request::ForgetBox(forget)) => {
                            Answer::BoxForgotten(wire::BoxForgotten {
                                repeat_key: forget.repeat_key,
                            })
                        }
                        Some(Request::OpenBox(open)) => Answer::BoxState(run(&open, &outputs)?),
                        Some(Request::KeepMark(_)) => Answer::MarkKept(wire::MarkKept::default()),
                        other => return Err(format!("unexpected request {other:?}").into()),
                    };
                    let answer = wire::LauncherToSandbox {
                        id,
                        message: Some(message),
                    };
                    sender.send(&answer).await?;
                }
                Ok::<_, Failed>(())
            })
            .map_err(|error| error.to_string())
    });
    Ok(())
}

fn run(open: &wire::OpenBox, outputs: &Path) -> Result<wire::BoxState, Failed> {
    let (program, arguments) = open.command.split_first().ok_or("no command")?;
    let output = Command::new(program)
        .args(arguments)
        .current_dir(&open.folder)
        .output()?;
    let path = outputs.join("output");
    fs::write(&path, &output.stdout)?;
    let status = output.status.code().ok_or("ended by a signal")?;
    Ok(wire::BoxState {
        name: open.name.clone(),
        state: Some(wire::box_state::State::Ended(core_wire::ProcessEnd {
            how: Some(core_wire::process_end::How::ExitStatus(status)),
        })),
        output_path: path.display().to_string(),
        output_bytes: output.stdout.len() as u64,
        ..wire::BoxState::default()
    })
}

/// A brain inside the test, and what the core told it of itself and of the devices.
struct Brain {
    way: Local,
    origin: u64,
    command: u32,
    files: u32,
}

impl Brain {
    fn join(remote: &Remote) -> Result<Self, Failed> {
        let way = remote.local(part("mind"));
        let uses = [command::KIND, files::KIND].map(|kind| Use {
            kind: kind.name.to_owned(),
            holds: true,
            ..Use::default()
        });
        say(
            &way,
            W::Hello(Hello {
                versions: vec![1],
                max_word: 1 << 20,
                lost_after_ms: 60_000,
                uses: uses.into(),
                // Bytes go in pieces only between two that can.
                can: vec![adam_link::Addition::Flow.into()],
                room: 1 << 20,
                ..Hello::default()
            }),
        );
        Ok(Self {
            way,
            origin: 0,
            command: 0,
            files: 0,
        })
    }

    /// Hears until the core has told of both devices.
    fn meet(&mut self) -> Result<(), Failed> {
        let until = Instant::now() + SOON;
        while self.command == 0 || self.files == 0 {
            match hear(&self.way, until)? {
                W::Hello(hello) => self.origin = hello.origin,
                W::Register(register) => {
                    for device in register.devices {
                        let kind = device.kind.unwrap_or_default().name;
                        if kind == command::KIND.name {
                            self.command = device.number;
                        } else if kind == files::KIND.name {
                            self.files = device.number;
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn act(&self, number: u64, device: u32, action: u32, arguments: Vec<u8>) {
        let act = Act {
            device,
            r#type: action,
            key: Some(Key {
                origin: self.origin,
                number,
            }),
            arguments,
            epoch: u32::MAX,
            ..Act::default()
        };
        say(&self.way, W::Act(act));
    }

    /// Hears until the action of this number has ended, with the bytes that it gave.
    fn end(&self, number: u64) -> Result<(adam_link::Ended, Vec<u8>), Failed> {
        let until = Instant::now() + SOON;
        let mut given = Vec::new();
        loop {
            match hear(&self.way, until)? {
                W::Piece(piece) if piece.key.is_some_and(|key| key.number == number) => {
                    given.extend(piece.data);
                }
                W::Report(report) if report.key.is_some_and(|key| key.number == number) => {
                    match report.what {
                        Some(adam_link::report::What::Ended(ended)) => return Ok((ended, given)),
                        Some(adam_link::report::What::NotStarted(not)) => {
                            return Err(format!("not started: {not:?}").into());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

fn say(way: &Local, word: W) {
    way.say(Word { word: Some(word) });
}

fn hear(way: &Local, until: Instant) -> Result<W, Failed> {
    while Instant::now() < until {
        if let Some(word) = way
            .hear(Duration::from_millis(100))
            .and_then(|word| word.word)
        {
            return Ok(word);
        }
    }
    Err("the core said nothing more".into())
}

#[test]
fn runs_a_command_and_writes_a_file_for_a_brain_of_a_core() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let [core, folder, outputs] = ["core", "folder", "outputs"].map(|name| dir.path().join(name));
    for made in [&core, &folder, &outputs] {
        fs::create_dir(made)?;
    }
    let folder_name = folder.display().to_string();
    let unit = wire::Unit {
        identity: Some(core_wire::Identity {
            own: "desk-1".to_owned(),
            mark: vec![7; 16].into(),
        }),
        folder: folder_name.clone(),
        outputs: outputs.display().to_string(),
        memory_mark: 0,
        folders: vec![wire::UnitFolder {
            target: folder_name,
            writable: true,
        }],
    };
    let boxes = dir.path().join("boxes.sock");
    launcher(&boxes, unit)?;
    let mut body = Body::new(&core)?;
    let mut brain = Brain::join(&body.remote)?;
    body.sandbox(&boxes)?;
    brain.meet()?;

    let script = command::Start {
        script: "printf hello".to_owned(),
        ..command::Start::default()
    };
    let start = command::action::START;
    brain.act(1, brain.command, start, script.encode_to_vec());
    let (ended, given) = brain.end(1)?;
    assert_eq!(ended.outcome(), Outcome::Done, "{ended:?}");
    assert_eq!(given, b"hello");
    let detail = command::StartEnd::decode(ended.detail.as_slice())?;
    assert_eq!(detail.how, Some(command::start_end::How::ExitStatus(0)));

    let content = b"made by a brain".to_vec();
    let write = files::Write {
        path: "made.txt".to_owned(),
        from: Some(files::write::From::Absent(true)),
        to: Sha256::digest(&content).to_vec(),
    };
    brain.act(2, brain.files, files::action::WRITE, write.encode_to_vec());
    say(
        &brain.way,
        W::Piece(Piece {
            key: Some(Key {
                origin: brain.origin,
                number: 2,
            }),
            data: content.clone(),
            last: true,
            ..Piece::default()
        }),
    );
    let (ended, _) = brain.end(2)?;
    assert_eq!(ended.outcome(), Outcome::Done, "{ended:?}");
    assert_eq!(fs::read(folder.join("made.txt"))?, content);
    Ok(())
}
