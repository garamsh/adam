//! The core and the launcher as the tests of the part play them.

#![allow(dead_code, reason = "each file of tests uses a part of it")]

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
use adam_sdk::kinds::messages::command;
use adam_sdk::link::Link;
use prost::Message as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

pub type Failed = Box<dyn Error>;

pub const SOON: Duration = Duration::from_secs(20);
pub const COMMAND: u32 = 1;
pub const FILES: u32 = 2;

#[derive(Default)]
pub struct Boxes {
    /// A box that is opened waits, and does not run.
    pub waits: bool,
    /// Every box, in the order the names were taken.
    pub states: Vec<wire::BoxState>,
    /// The scripts of the boxes that were opened, in order.
    pub opened: Vec<String>,
    /// Nothing is answered any more but what a part asks at its start.
    pub silent: bool,
    /// The connection is broken instead of the answer to the next box that is opened.
    pub drops: bool,
    /// How often it was asked to erase.
    pub erases: usize,
    /// The mark that the part had kept.
    pub mark: u64,
    /// Every mark that the part had kept, and every prefix that it had erased, in order.
    pub had: Vec<String>,
    /// The prefixes that take no box any more.
    erased: Vec<String>,
    /// So many of the next erasings fail.
    pub refuses: usize,
    pub signals: Vec<i32>,
}

/// The launcher, which the test can take away and bring back.
pub struct Launcher {
    pub socket: PathBuf,
    output: PathBuf,
    pub boxes: Arc<Mutex<Boxes>>,
    say: mpsc::Sender<Option<wire::BoxState>>,
    serving: JoinSet<()>,
    pub unit: wire::Unit,
}

pub fn locked(boxes: &Mutex<Boxes>) -> std::sync::MutexGuard<'_, Boxes> {
    boxes.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Launcher {
    pub fn new(dir: &Path, waits: bool) -> Result<Self, Failed> {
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

    pub fn come(&mut self) -> Result<(), Failed> {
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

    pub async fn go(&mut self) -> Result<(), Failed> {
        fs::remove_file(&self.socket)?;
        self.serving.shutdown().await;
        Ok(())
    }

    /// Says by itself that the box that was opened is in this state now.
    pub async fn change(&self, state: wire::box_state::State) -> Result<(), Failed> {
        let changed = {
            let mut boxes = locked(&self.boxes);
            let last = boxes.states.last_mut().ok_or("no box")?;
            last.state = Some(state);
            last.clone()
        };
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
    loop {
        let (socket, _) = listener.accept().await?;
        let (mut sender, mut receiver) = channel::<wire::LauncherToSandbox, _>(socket);
        loop {
            use wire::launcher_to_sandbox::Message as Answer;
            let (id, message) = tokio::select! {
                got = receiver.receive() => {
                    let Ok(Some(wire::SandboxToLauncher { id, request })) = got else {
                        break;
                    };
                    let request = request.ok_or("an empty request")?;
                    match answer(&mut locked(&boxes), request, &unit, &output)? {
                        Said::Answer(message) => (id, message),
                        Said::Nothing => continue,
                        Said::Break => break,
                    }
                }
                state = told.recv() => {
                    let Some(Some(state)) = state else {
                        return Ok(());
                    };
                    (0, Answer::BoxState(state))
                }
            };
            let message = wire::LauncherToSandbox {
                id,
                message: Some(message),
            };
            if sender.send(&message).await.is_err() {
                break;
            }
        }
    }
}

enum Said {
    Answer(wire::launcher_to_sandbox::Message),
    Nothing,
    Break,
}

/// The box of a name. Asking about a name that none has takes it, so that it is never opened.
fn taken(
    boxes: &mut Boxes,
    name: Option<wire::BoxName>,
    cause: wire::NotStartedCause,
) -> wire::BoxState {
    if let Some(state) = boxes.states.iter().find(|state| state.name == name) {
        return state.clone();
    }
    let not = wire::BoxNotStarted {
        cause: cause.into(),
        reason: String::new(),
    };
    let state = wire::BoxState {
        name,
        state: Some(wire::box_state::State::NotStarted(not)),
        ..wire::BoxState::default()
    };
    boxes.states.push(state.clone());
    state
}

fn answer(
    boxes: &mut Boxes,
    request: wire::sandbox_to_launcher::Request,
    unit: &wire::Unit,
    output: &Path,
) -> Result<Said, Failed> {
    use wire::NotStartedCause as Cause;
    use wire::launcher_to_sandbox::Message as Answer;
    use wire::sandbox_to_launcher::Request;
    if let Request::EraseBoxes(_) = request {
        boxes.erases += 1;
    }
    if boxes.silent && !matches!(request, Request::GetUnit(_) | Request::KeepMark(_)) {
        return Ok(Said::Nothing);
    }
    let message = match request {
        Request::GetUnit(_) => Answer::Unit(wire::Unit {
            memory_mark: boxes.mark,
            ..unit.clone()
        }),
        Request::KeepMark(keep) => {
            boxes.had.push(format!("mark {}", keep.mark));
            boxes.mark = keep.mark;
            Answer::MarkKept(wire::MarkKept::default())
        }
        Request::ListBoxes(_) => Answer::BoxListing(wire::BoxListing {
            boxes: boxes.states.clone(),
        }),
        Request::OpenBox(open) => {
            let key = open.name.as_ref().map(|name| name.repeat_key.as_str());
            let erased = key.is_some_and(|key| {
                let mut erased = boxes.erased.iter();
                erased.any(|prefix| key.starts_with(prefix.as_str()))
            });
            if erased || boxes.states.iter().any(|state| state.name == open.name) {
                return Ok(Said::Answer(Answer::BoxExists(Default::default())));
            }
            fs::write(output, "hi")?;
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
            boxes
                .opened
                .push(open.command.last().cloned().unwrap_or_default());
            boxes.states.push(state.clone());
            if std::mem::take(&mut boxes.drops) {
                return Ok(Said::Break);
            }
            Answer::BoxState(state)
        }
        Request::SignalBox(signal) => {
            boxes.signals.push(signal.signal);
            Answer::BoxState(taken(boxes, signal.name, Cause::Cancelled))
        }
        Request::LookAtBox(look) => Answer::BoxState(taken(boxes, look.name, Cause::Asked)),
        Request::EraseBoxes(_) if boxes.refuses > 0 => {
            boxes.refuses -= 1;
            return Ok(Said::Break);
        }
        Request::EraseBoxes(erase) => {
            boxes.had.push(format!("erase {}", erase.key_prefix));
            if !erase.names_stay_free {
                boxes.erased.push(erase.key_prefix.clone());
            }
            // As the launcher does, which deletes the outputs with the boxes.
            if let Some(folder) = output.parent() {
                for entry in fs::read_dir(folder)? {
                    let entry = entry?;
                    let name = entry.file_name().into_string().unwrap_or_default();
                    if name.starts_with(&erase.key_prefix) {
                        fs::remove_file(entry.path())?;
                    }
                }
            }
            boxes.states.retain(|state| {
                let key = state.name.as_ref().map(|name| name.repeat_key.as_str());
                !key.is_some_and(|key| key.starts_with(&erase.key_prefix))
            });
            Answer::BoxesErased(Default::default())
        }
        other => return Err(format!("unexpected request {other:?}").into()),
    };
    Ok(Said::Answer(message))
}

/// The core's end of the socket of ordinary words, with the part behind it.
pub struct Core {
    words: UnixStream,
    // Kept open for as long as the part runs.
    urgent: UnixStream,
    _part: JoinSet<()>,
    /// The mark that the part offered its unit with.
    pub offered: u64,
    /// The number of the unit.
    unit: u32,
}

impl Core {
    /// Starts the part on a link to the test, and takes the unit that it offers.
    pub async fn meet(boxes: &Path) -> Result<Self, Failed> {
        let (main, core) = StdUnixStream::pair()?;
        let (halt, urgent) = StdUnixStream::pair()?;
        core.set_nonblocking(true)?;
        urgent.set_nonblocking(true)?;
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
            urgent: UnixStream::from_std(urgent)?,
            _part: part,
            offered: 0,
            unit: 0,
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
                core.unit = unit;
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

    pub async fn say(&mut self, word: W) -> Result<(), Failed> {
        let word = Word { word: Some(word) }.encode_to_vec();
        self.words.write_u32(u32::try_from(word.len())?).await?;
        Ok(self.words.write_all(&word).await?)
    }

    pub async fn hear(&mut self) -> Result<W, Failed> {
        from(&mut self.words).await
    }

    /// The next thing said of an action. Signs of life come all along, so the time is for it all.
    pub async fn report(&mut self) -> Result<report::What, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Report(report) = self.hear().await? {
                    return Ok(report.what.ok_or("an empty report")?);
                }
            }
        })
        .await?
    }

    pub async fn piece(&mut self) -> Result<link::Piece, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Piece(piece) = self.hear().await? {
                    return Ok(piece);
                }
            }
        })
        .await?
    }

    pub async fn act(
        &mut self,
        device: u32,
        action: u32,
        arguments: Vec<u8>,
    ) -> Result<(), Failed> {
        self.act_as(1, device, action, arguments).await
    }

    /// Sends the action of the key with this number.
    pub async fn act_as(
        &mut self,
        number: u64,
        device: u32,
        action: u32,
        arguments: Vec<u8>,
    ) -> Result<(), Failed> {
        self.say(W::Act(link::Act {
            device,
            r#type: action,
            key: Some(numbered(number)),
            retry: 1,
            arguments,
            epoch: 1,
            ..link::Act::default()
        }))
        .await
    }

    pub async fn start(&mut self) -> Result<(), Failed> {
        self.start_as(1, "true").await
    }

    pub async fn start_as(&mut self, number: u64, script: &str) -> Result<(), Failed> {
        let script = command::Start {
            script: script.to_owned(),
            ..command::Start::default()
        };
        self.act_as(
            number,
            COMMAND,
            command::action::START,
            script.encode_to_vec(),
        )
        .await
    }

    pub async fn stop(&mut self, what: link::stop::What) -> Result<(), Failed> {
        self.say(W::Stop(link::Stop {
            epoch: 1,
            what: Some(what),
        }))
        .await
    }

    pub async fn cancel(&mut self, number: u64) -> Result<(), Failed> {
        self.stop(link::stop::What::One(link::StopOne {
            key: Some(numbered(number)),
            retry: 1,
        }))
        .await
    }

    pub async fn halt(&mut self) -> Result<(), Failed> {
        self.stop(link::stop::What::Halt(link::StopAll::default()))
            .await
    }

    pub async fn erase(&mut self) -> Result<(), Failed> {
        let unit = self.unit;
        self.say(W::Erase(link::Erase { unit, origin: 0xa })).await
    }

    /// The numbers of the actions that the next answer to a stop names. It comes the urgent way.
    pub async fn stopped(&mut self) -> Result<Vec<u64>, Failed> {
        timeout(SOON, async {
            loop {
                if let W::Stopped(stopped) = from(&mut self.urgent).await? {
                    let mut named: Vec<u64> = stopped.unsure.iter().map(|key| key.number).collect();
                    named.sort_unstable();
                    return Ok(named);
                }
            }
        })
        .await?
    }

    pub async fn ask(&mut self, device: u32) -> Result<(), Failed> {
        self.say(W::Ask(link::Ask {
            key: Some(key()),
            retry: 1,
            device,
            from: 0,
        }))
        .await
    }
}

/// The next word of one of the two ways.
async fn from(way: &mut UnixStream) -> Result<W, Failed> {
    let length = way.read_u32().await?;
    let mut bytes = vec![0; usize::try_from(length)?];
    way.read_exact(&mut bytes).await?;
    Ok(Word::decode(bytes.as_slice())?
        .word
        .ok_or("an empty word")?)
}

pub fn key() -> link::Key {
    numbered(1)
}

pub fn numbered(number: u64) -> link::Key {
    link::Key {
        origin: 0xa,
        number,
    }
}
