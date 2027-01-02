//! What the part answers when the core asks what became of an action, and what it does with a stop
//! that came while the launcher was away. The core and the launcher are played by the test.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::error::Error;
use std::fs;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use adam_contract::core::v1beta1 as core_wire;
use adam_contract::launcher::v1beta2 as wire;
use adam_link::word::Word as W;
use adam_link::{self as link, Word, report};
use adam_sdk::channel::channel;
use adam_sdk::kinds::messages::{command, files};
use adam_sdk::link::Link;
use prost::Message as _;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

type Failed = Box<dyn Error>;

const SOON: Duration = Duration::from_secs(20);
const COMMAND: u32 = 1;
const FILES: u32 = 2;

#[derive(Default)]
struct Boxes {
    /// A box that is opened waits, and does not run.
    waits: bool,
    state: Option<wire::BoxState>,
    /// The mark that the part had kept.
    mark: u64,
    signals: Vec<i32>,
}

/// The launcher, which the test can take away and bring back.
struct Launcher {
    socket: PathBuf,
    output: PathBuf,
    boxes: Arc<Mutex<Boxes>>,
    say: mpsc::Sender<Option<wire::BoxState>>,
    serving: JoinSet<()>,
    unit: wire::Unit,
}

fn locked(boxes: &Mutex<Boxes>) -> std::sync::MutexGuard<'_, Boxes> {
    boxes.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Launcher {
    fn new(dir: &Path, waits: bool) -> Result<Self, Failed> {
        let [folder, outputs] = ["folder", "outputs"].map(|name| dir.join(name));
        for made in [&folder, &outputs] {
            fs::create_dir(made)?;
        }
        let folder = folder.display().to_string();
        let unit = wire::Unit {
            identity: Some(core_wire::Identity {
                own: "desk-1".to_owned(),
                mark: vec![7; 16].into(),
            }),
            folder: folder.clone(),
            outputs: outputs.display().to_string(),
            memory_mark: 0,
            folders: vec![wire::UnitFolder {
                target: folder,
                writable: true,
            }],
        };
        let boxes = Arc::new(Mutex::new(Boxes {
            waits,
            ..Boxes::default()
        }));
        let mut launcher = Self {
            socket: dir.join("boxes.sock"),
            output: outputs.join("output"),
            boxes,
            say: mpsc::channel(1).0,
            serving: JoinSet::new(),
            unit,
        };
        launcher.come()?;
        Ok(launcher)
    }

    fn come(&mut self) -> Result<(), Failed> {
        let listener = UnixListener::bind(&self.socket)?;
        let (say, told) = mpsc::channel(8);
        self.say = say;
        let (boxes, unit, output) = (self.boxes.clone(), self.unit.clone(), self.output.clone());
        self.serving.spawn(async move {
            // A broken connection ends this, and the test sees that nothing more is answered.
            let _ = serve(listener, told, boxes, unit, output).await;
        });
        Ok(())
    }

    async fn go(&mut self) -> Result<(), Failed> {
        fs::remove_file(&self.socket)?;
        self.serving.shutdown().await;
        Ok(())
    }

    /// Says by itself that the box that was opened is in this state now.
    async fn change(&self, state: wire::box_state::State) -> Result<(), Failed> {
        let mut changed = locked(&self.boxes).state.clone().ok_or("no box")?;
        changed.state = Some(state);
        locked(&self.boxes).state = Some(changed.clone());
        Ok(self.say.send(Some(changed)).await?)
    }
}

async fn serve(
    listener: UnixListener,
    mut told: mpsc::Receiver<Option<wire::BoxState>>,
    boxes: Arc<Mutex<Boxes>>,
    unit: wire::Unit,
    output: PathBuf,
) -> Result<(), Failed> {
    let (socket, _) = listener.accept().await?;
    let (mut sender, mut receiver) = channel::<wire::LauncherToSandbox, _>(socket);
    loop {
        use wire::launcher_to_sandbox::Message as Answer;
        use wire::sandbox_to_launcher::Request;
        let (id, message) = tokio::select! {
            got = receiver.receive() => {
                let Some(wire::SandboxToLauncher { id, request }) = got? else {
                    return Ok(());
                };
                let mut boxes = locked(&boxes);
                let message = match request {
                    Some(Request::GetUnit(_)) => Answer::Unit(wire::Unit {
                        memory_mark: boxes.mark,
                        ..unit.clone()
                    }),
                    Some(Request::KeepMark(keep)) => {
                        boxes.mark = keep.mark;
                        Answer::MarkKept(wire::MarkKept::default())
                    }
                    Some(Request::ListBoxes(_)) => Answer::BoxListing(wire::BoxListing {
                        boxes: boxes.state.iter().cloned().collect(),
                    }),
                    Some(Request::OpenBox(open)) => {
                        fs::write(&output, "hi")?;
                        let state = match boxes.waits {
                            true => wire::box_state::State::Waiting(Default::default()),
                            false => wire::box_state::State::Running(Default::default()),
                        };
                        let state = wire::BoxState {
                            name: open.name,
                            state: Some(state),
                            output_path: output.display().to_string(),
                            ..wire::BoxState::default()
                        };
                        boxes.state = Some(state.clone());
                        Answer::BoxState(state)
                    }
                    Some(Request::SignalBox(signal)) => {
                        boxes.signals.push(signal.signal);
                        Answer::BoxState(boxes.state.clone().unwrap_or_default())
                    }
                    Some(Request::LookAtBox(_)) => {
                        Answer::BoxState(boxes.state.clone().unwrap_or_default())
                    }
                    other => return Err(format!("unexpected request {other:?}").into()),
                };
                (id, message)
            }
            state = told.recv() => {
                let Some(Some(state)) = state else {
                    return Ok(());
                };
                (0, Answer::BoxState(state))
            }
        };
        sender
            .send(&wire::LauncherToSandbox {
                id,
                message: Some(message),
            })
            .await?;
    }
}

/// The core's end of the socket of ordinary words, with the part behind it.
struct Core {
    words: UnixStream,
    // Kept open for as long as the part runs.
    _urgent: StdUnixStream,
    _part: JoinSet<()>,
    /// The mark that the part offered its unit with.
    offered: u64,
}

impl Core {
    /// Starts the part on a link to the test, and takes the unit that it offers.
    async fn meet(boxes: &Path) -> Result<Self, Failed> {
        let (main, core) = StdUnixStream::pair()?;
        let (halt, urgent) = StdUnixStream::pair()?;
        core.set_nonblocking(true)?;
        let settings = adam_sandbox::Settings {
            unit: "desk".to_owned(),
            boxes: boxes.to_owned(),
        };
        let link = Link::words(main, halt)?;
        let mut part = JoinSet::new();
        part.spawn(async move {
            // What it ends with shows as words that do not come.
            let _ = adam_sandbox::run(link, settings).await;
        });
        let mut core = Self {
            words: UnixStream::from_std(core)?,
            _urgent: urgent,
            _part: part,
            offered: 0,
        };
        let W::Hello(_) = timeout(SOON, core.hear()).await?? else {
            return Err("no hello".into());
        };
        core.say(W::Hello(link::Hello {
            versions: vec![1],
            max_word: 1 << 20,
            lost_after_ms: 60_000,
            now_us: 1000,
            room: 1 << 20,
            can: vec![link::Addition::Flow.into()],
            ..link::Hello::default()
        }))
        .await?;
        loop {
            if let W::Register(register) = timeout(SOON, core.hear()).await?? {
                let offered = register.unit.ok_or("no unit")?;
                core.offered = offered.mark;
                let unit = offered.number;
                core.say(W::Registered(link::Registered {
                    unit,
                    mark: 42,
                    epoch: 1,
                    taken: true,
                    ..link::Registered::default()
                }))
                .await?;
                return Ok(core);
            }
        }
    }

    async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.words.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.words.write_all(&word).await?)
    }

    async fn hear(&mut self) -> Result<W, Failed> {
        let length = self.words.read_u32().await?;
        let mut bytes = vec![0; usize::try_from(length)?];
        self.words.read_exact(&mut bytes).await?;
        Ok(Word::decode(bytes.as_slice())?
            .word
            .ok_or("an empty word")?)
    }

    /// The next thing said of an action. Signs of life come all along, so the time is for it all.
    async fn report(&mut self) -> Result<report::What, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Report(report) = self.hear().await? {
                    return Ok(report.what.ok_or("an empty report")?);
                }
            }
        })
        .await?
    }

    async fn piece(&mut self) -> Result<link::Piece, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Piece(piece) = self.hear().await? {
                    return Ok(piece);
                }
            }
        })
        .await?
    }

    async fn act(&mut self, device: u32, action: u32, arguments: Vec<u8>) -> Result<(), Failed> {
        self.say(W::Act(link::Act {
            device,
            r#type: action,
            key: Some(key()),
            retry: 1,
            arguments,
            epoch: 1,
            ..link::Act::default()
        }))
        .await
    }

    async fn start(&mut self) -> Result<(), Failed> {
        let script = command::Start {
            script: "true".to_owned(),
            ..command::Start::default()
        };
        self.act(COMMAND, command::action::START, script.encode_to_vec())
            .await
    }

    async fn ask(&mut self, device: u32) -> Result<(), Failed> {
        self.say(W::Ask(link::Ask {
            key: Some(key()),
            retry: 1,
            device,
            from: 0,
        }))
        .await
    }
}

fn key() -> link::Key {
    link::Key {
        origin: 0xa,
        number: 1,
    }
}

#[tokio::test]
async fn a_command_that_has_not_begun_is_said_to_go_on_when_the_core_asks() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), true)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    while locked(&launcher.boxes).state.is_none() {
        sleep(Duration::from_millis(5)).await;
    }
    core.ask(COMMAND).await?;
    let said = core.report().await?;
    assert!(matches!(said, report::What::Running(_)), "{said:?}");

    // It was said to run, so its end is an end, also when the box never starts.
    let not = wire::BoxNotStarted {
        cause: wire::NotStartedCause::Expired.into(),
        reason: String::new(),
    };
    launcher
        .change(wire::box_state::State::NotStarted(not))
        .await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Stopped);
    Ok(())
}

#[tokio::test]
async fn a_running_command_is_said_to_run_again_and_gives_its_output_again() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    assert_eq!(core.piece().await?.data, b"hi");
    core.ask(COMMAND).await?;
    let (mut runs, mut given) = (false, false);
    timeout(SOON, async {
        while !(runs && given) {
            match core.hear().await? {
                W::Report(report) => runs |= matches!(report.what, Some(report::What::Running(_))),
                W::Piece(piece) => given |= piece.position == 0 && piece.data == b"hi",
                _ => {}
            }
        }
        Ok::<_, Failed>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
async fn a_write_that_waits_for_its_content_goes_on_after_the_core_asked() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    let content = b"made by a brain".to_vec();
    let write = files::Write {
        path: "made.txt".to_owned(),
        from: Some(files::write::From::Absent(true)),
        to: Sha256::digest(&content).to_vec(),
    };
    core.act(FILES, files::action::WRITE, write.encode_to_vec())
        .await?;
    let piece = |position: usize, data: &[u8], last| {
        W::Piece(link::Piece {
            key: Some(key()),
            retry: 1,
            position: position as u64,
            data: data.to_vec(),
            last,
            ..link::Piece::default()
        })
    };
    core.say(piece(0, &content[..4], false)).await?;
    core.ask(FILES).await?;
    let said = core.report().await?;
    assert!(matches!(said, report::What::Running(_)), "{said:?}");
    // The core sends again what it has not heard of as applied.
    core.say(piece(0, &content[..4], false)).await?;
    core.say(piece(4, &content[4..], true)).await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Done, "{ended:?}");
    assert_eq!(fs::read(dir.path().join("folder/made.txt"))?, content);
    Ok(())
}

#[tokio::test]
async fn a_stop_that_came_while_the_launcher_was_away_reaches_it() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    core.start().await?;
    core.piece().await?;
    launcher.go().await?;
    // Long enough that the part has seen the loss.
    sleep(Duration::from_millis(200)).await;
    core.say(W::Stop(link::Stop {
        epoch: 1,
        what: Some(link::stop::What::One(link::StopOne {
            key: Some(key()),
            retry: 1,
        })),
    }))
    .await?;
    sleep(Duration::from_millis(200)).await;
    assert!(locked(&launcher.boxes).signals.is_empty());
    launcher.come()?;
    timeout(SOON, async {
        while locked(&launcher.boxes).signals.is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert_eq!(locked(&launcher.boxes).signals, [libc::SIGTERM]);
    Ok(())
}

/// Lets the part die with its link and its connection to the launcher, and waits for another.
async fn again(launcher: &mut Launcher, core: Core) -> Result<Core, Failed> {
    timeout(SOON, async {
        while locked(&launcher.boxes).mark == 0 {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    drop(core);
    launcher.go().await?;
    launcher.come()?;
    Core::meet(&launcher.socket).await
}

#[tokio::test]
async fn a_command_goes_on_when_only_the_part_starts_again() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let mut core = Core::meet(&launcher.socket).await?;
    assert_eq!(core.offered, 0);
    core.start().await?;
    core.piece().await?;
    let mut core = again(&mut launcher, core).await?;
    assert_eq!(core.offered, 42);
    core.ask(COMMAND).await?;
    assert_eq!(core.piece().await?.data, b"hi");
    assert!(locked(&launcher.boxes).signals.is_empty());

    let ended = core_wire::ProcessEnd {
        how: Some(core_wire::process_end::How::ExitStatus(0)),
    };
    launcher
        .change(wire::box_state::State::Ended(ended))
        .await?;
    loop {
        match core.report().await? {
            report::What::Running(_) => {}
            report::What::Ended(ended) => {
                assert_eq!(ended.outcome(), link::Outcome::Done, "{ended:?}");
                return Ok(());
            }
            other => return Err(format!("{other:?}").into()),
        }
    }
}

#[tokio::test]
async fn a_write_asked_about_after_the_part_started_again_cannot_be_told() -> Result<(), Failed> {
    let dir = tempfile::tempdir()?;
    let mut launcher = Launcher::new(dir.path(), false)?;
    let core = Core::meet(&launcher.socket).await?;
    let mut core = again(&mut launcher, core).await?;
    core.ask(FILES).await?;
    let said = core.report().await?;
    let report::What::Ended(ended) = &said else {
        return Err(format!("{said:?}").into());
    };
    assert_eq!(ended.outcome(), link::Outcome::Unspecified);
    Ok(())
}
