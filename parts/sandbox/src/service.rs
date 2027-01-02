//! The loop of the part: it registers the unit that the launcher names, hands each action to a task,
//! and answers halts and releases. It never waits for the launcher or the disk itself.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adam_contract::launcher::v1beta2 as wire;
use adam_sdk::connection::{Action, Connection, Event, Piece, Reporter, Sending, Unsure};
use adam_sdk::device::{Limits, Mark, Offer, Reach, State, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::{Key, Origin};
use adam_sdk::kinds::files::{self, Act, Reason};
use adam_sdk::kinds::messages::command::{Signal, SignalFailure, SignalFailureReason, Start};
use adam_sdk::kinds::{command, messages};
use bytes::Bytes;
use prost::Message as _;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep, timeout};

use crate::boxes::{Boxes, Heard};
use crate::commands::{
    Command, Commands, MAX_OUTPUT, Name, Open, Runner, SHELL, Stopping, locked, look_request,
    not_begun, opening, rank, running, stop_request,
};
use crate::files::{Files, MAX_CONTENT, Refused, Root};
use crate::{Error, Settings, kind};

/// The user that scripts run as.
const USER: &str = "agent";
/// How long a halt or a release waits for the launcher before it is answered. The core allows 3 s.
const HALT_WITHIN: Duration = Duration::from_millis(2500);
/// How often it is looked whether what ran before has ended.
const CLEAR_LOOK: Duration = Duration::from_millis(100);
/// The part's numbers of its two devices.
const COMMAND: u32 = 1;
const FILES: u32 = 2;

/// What the tasks tell the loop.
enum Told {
    Up,
    Down,
    Unit(Box<wire::Unit>),
    Stopped {
        epoch: u64,
        unsure: Unsure,
    },
    /// Nothing that a process before this one started runs any more.
    Cleared,
    /// A mark of the core is kept, after what was of another memory is gone.
    Marked,
}

/// A write whose content is not whole yet.
struct Writing {
    sending: Sending,
    act: Act,
    before: Instant,
    content: Vec<u8>,
}

/// The actions on files that have not ended.
#[derive(Default)]
struct Work {
    /// Not begun yet, and why it shall not.
    waiting: HashMap<Name, (Key, Option<Stopping>)>,
    /// Begun: nothing stops it any more.
    doing: HashMap<Name, Key>,
}

struct Part {
    settings: Settings,
    boxes: Boxes,
    reporter: Reporter,
    commands: Commands,
    work: Arc<Mutex<Work>>,
    /// What the launcher said that this is the part of.
    unit: Option<wire::Unit>,
    files: Option<Arc<Files>>,
    registered: bool,
    /// The mark of the core that the launcher keeps for the memory of commands, 0 for none.
    mark: u64,
    /// The launcher had a mark when this process came: a process before this one was given
    /// actions, and the core may ask about them.
    took_over: bool,
    /// What ran before this process was started is being ended or has been, where it had to be.
    clearing: bool,
    /// How many marks of the core are not kept yet. The devices are not ready until none is.
    marking: usize,
    /// The launcher cannot be reached.
    away: bool,
    writing: HashMap<Name, Writing>,
    told: mpsc::UnboundedSender<Told>,
    /// Ends when the last command was given to the launcher.
    opened: oneshot::Receiver<()>,
    /// Ends when the last change of a file was made.
    changed: Option<oneshot::Receiver<()>>,
    tasks: JoinSet<()>,
}

pub(crate) async fn serve(mut connection: Connection, settings: Settings) -> Result<(), Error> {
    let (told, mut heard) = mpsc::unbounded_channel();
    let commands = Commands::default();
    let (boxes, _reaching) = {
        let (commands, told) = (commands.clone(), told.clone());
        Boxes::reach(settings.boxes.clone(), move |heard| {
            // The loop outlives what reaches the launcher.
            let _ = match heard {
                Heard::Up => told.send(Told::Up),
                Heard::Down => told.send(Told::Down),
                Heard::State(state) => {
                    box_changed(&commands, *state);
                    Ok(())
                }
            };
        })
    };
    let mut part = Part {
        settings,
        boxes,
        reporter: connection.reporter(),
        commands,
        work: Arc::default(),
        unit: None,
        files: None,
        registered: false,
        mark: 0,
        took_over: false,
        clearing: false,
        marking: 0,
        away: false,
        writing: HashMap::new(),
        told,
        opened: oneshot::channel().1,
        changed: None,
        tasks: JoinSet::new(),
    };
    loop {
        tokio::select! {
            event = connection.next() => {
                let now = connection.now();
                let event = event?;
                if let Event::Act(action) = &event {
                    let left = action.start_before.since(now);
                    part.act(action, Instant::now() + left);
                } else {
                    part.take(event)?;
                }
            }
            Some(told) = heard.recv() => match told {
                Told::Up => part.up(),
                Told::Down => {
                    part.away = true;
                    part.reach(State::Away);
                }
                Told::Unit(unit) => part.keep(*unit)?,
                Told::Cleared => part.register(&mut connection).await?,
                Told::Marked => part.marked(),
                Told::Stopped { epoch, unsure } => connection.stopped(epoch, unsure).await?,
            },
        }
        while part.tasks.try_join_next().is_some() {}
    }
}

/// Keeps what the launcher says of a box.
fn box_changed(commands: &Commands, state: wire::BoxState) {
    let name = Name::of_box(state.name.as_ref());
    if let Some(command) = locked(commands).get_mut(&name)
        && rank(Some(&state)) > rank(command.state.as_ref())
    {
        command.state = Some(state);
        command.news.notify_one();
    }
}

/// Every box that the launcher keeps.
async fn known(boxes: &Boxes) -> Option<HashMap<Name, wire::BoxState>> {
    let request = wire::sandbox_to_launcher::Request::ListBoxes(wire::ListBoxes {});
    let Ok(wire::launcher_to_sandbox::Message::BoxListing(listing)) = boxes.ask(request).await
    else {
        return None;
    };
    let boxes = listing.boxes.into_iter();
    Some(
        boxes
            .map(|state| (Name::of_box(state.name.as_ref()), state))
            .collect(),
    )
}

/// Has the launcher stop each of `names`, all at the same time.
async fn signal_all(boxes: &Boxes, commands: &Commands, names: HashSet<Name>, why: Stopping) {
    let mut all = JoinSet::new();
    for name in names {
        let (boxes, commands) = (boxes.clone(), commands.clone());
        all.spawn(async move {
            if boxes.ask(stop_request(&name, why)).await.is_ok()
                && let Some(command) = locked(&commands).get_mut(&name)
            {
                command.told = true;
            }
        });
    }
    all.join_all().await;
}

/// Has the launcher stop every box that runs, and returns when none runs.
async fn end_all(boxes: &Boxes) {
    let mut signalled = HashSet::new();
    loop {
        let Some(known) = known(boxes).await else {
            boxes.wait().await;
            sleep(CLEAR_LOOK).await;
            continue;
        };
        let runs = known.into_iter().filter(|(_, state)| rank(Some(state)) < 3);
        let runs: Vec<Name> = runs.map(|(name, _)| name).collect();
        if runs.is_empty() {
            return;
        }
        for name in runs {
            let request = stop_request(&name, Stopping::Cancel);
            if !signalled.contains(&name) && boxes.ask(request).await.is_ok() {
                signalled.insert(name);
            }
        }
        sleep(CLEAR_LOOK).await;
    }
}

/// Has the launcher keep this mark, 0 for none.
async fn keep(boxes: &Boxes, mark: u64) {
    let keep = wire::sandbox_to_launcher::Request::KeepMark(wire::KeepMark { mark });
    // A launcher that refuses keeps none, and the next process then ends what runs.
    while boxes.ask(keep.clone()).await.is_err() {
        boxes.wait().await;
        sleep(CLEAR_LOOK).await;
    }
}

/// Ends and removes all that the launcher keeps of another memory of the core than the one that is
/// about to be kept. `before` is the mark that was kept, 0 for none. No mark is kept while this is
/// not done, so that it is done again after a stop in between.
async fn drop_memory(boxes: &Boxes, outputs: PathBuf, before: u64) {
    if before != 0 {
        keep(boxes, 0).await;
    }
    end_all(boxes).await;
    let mut said = false;
    loop {
        match conversations(boxes, outputs.clone()).await {
            Some(left) if left.is_empty() => return,
            Some(left) => {
                for key_prefix in left {
                    let erase = wire::EraseBoxes {
                        key_prefix,
                        names_stay_free: true,
                    };
                    let request = wire::sandbox_to_launcher::Request::EraseBoxes(erase);
                    let answer = boxes.ask(request).await;
                    if !matches!(
                        answer,
                        Ok(wire::launcher_to_sandbox::Message::BoxesErased(_))
                    ) && !std::mem::replace(&mut said, true)
                    {
                        eprintln!("adam-sandbox: what ran before cannot be removed yet");
                    }
                }
            }
            None => {}
        }
        boxes.wait().await;
        sleep(CLEAR_LOOK).await;
    }
}

/// What the keys of each conversation begin with that has a box or an output. `None` where that
/// cannot be told now.
async fn conversations(boxes: &Boxes, outputs: PathBuf) -> Option<BTreeSet<String>> {
    let boxed = known(boxes).await?;
    let written = tokio::task::spawn_blocking(move || {
        let mut names = Vec::new();
        for entry in std::fs::read_dir(outputs)? {
            names.extend(entry?.file_name().into_string());
        }
        std::io::Result::Ok(names)
    });
    let written = written.await.ok()?.ok()?;
    let keys = boxed.into_keys().map(|name| name.key).chain(written);
    Some(
        keys.filter_map(|key| {
            let (id, _) = key.split_once('-')?;
            let is_id = (1..=16).contains(&id.len())
                && id
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
            is_id.then(|| format!("{id}-"))
        })
        .collect(),
    )
}

/// Keeps that an action is to stop. One that was only to be let go is now to be stopped.
fn ask_to_stop(stop: &mut Option<Stopping>, why: Stopping) {
    if matches!(stop, None | Some(Stopping::Release)) {
        *stop = Some(why);
    }
}

/// Sends every stop that the launcher has not taken, as one that came while it was away.
async fn stop_again(boxes: &Boxes, commands: &Commands) {
    for why in [Stopping::Cancel, Stopping::Halt] {
        let names: HashSet<Name> = locked(commands)
            .iter()
            .filter(|(_, command)| command.stop == Some(why) && !command.told)
            .filter(|(_, command)| rank(command.state.as_ref()) < 3)
            .map(|(name, _)| name.clone())
            .collect();
        signal_all(boxes, commands, names, why).await;
    }
}

/// What was given to this process and has not ended, with why.
fn unsure(commands: &Commands, work: &Mutex<Work>) -> Unsure {
    let mut reasons = std::collections::BTreeMap::new();
    for key in locked(work).doing.values() {
        reasons.insert(key.clone(), "it had begun and has not ended".to_owned());
    }
    for command in locked(commands).values() {
        let reason = match (rank(command.state.as_ref()), command.told) {
            (3, _) => continue,
            (_, true) => "it was told to stop and has not ended",
            (_, false) => "the launcher has not said that it was told to stop",
        };
        reasons.insert(command.key.clone(), reason.to_owned());
    }
    Unsure {
        actions: reasons.into_iter().collect(),
    }
}

fn check(unit: &wire::Unit) -> Result<(), Error> {
    let mark = unit
        .identity
        .as_ref()
        .map_or(0, |identity| identity.mark.len());
    if mark < 16 {
        return Err(Error::Launcher(
            "broke the contract: a unit without a mark".into(),
        ));
    }
    let mut folders = unit.folders.iter();
    if !unit.folder.is_empty() && folders.any(|folder| folder.target == unit.folder) {
        return Ok(());
    }
    let message = format!(
        "broke the contract: {:?} is not among the folders",
        unit.folder
    );
    Err(Error::Launcher(message))
}

fn signal_number(name: &str) -> Option<i32> {
    use libc as l;
    Some(match name {
        "HUP" => l::SIGHUP,
        "INT" => l::SIGINT,
        "QUIT" => l::SIGQUIT,
        "ILL" => l::SIGILL,
        "TRAP" => l::SIGTRAP,
        "ABRT" | "IOT" => l::SIGABRT,
        "BUS" => l::SIGBUS,
        "FPE" => l::SIGFPE,
        "KILL" => l::SIGKILL,
        "USR1" => l::SIGUSR1,
        "SEGV" => l::SIGSEGV,
        "USR2" => l::SIGUSR2,
        "PIPE" => l::SIGPIPE,
        "ALRM" => l::SIGALRM,
        "TERM" => l::SIGTERM,
        "CHLD" => l::SIGCHLD,
        "CONT" => l::SIGCONT,
        "STOP" => l::SIGSTOP,
        "TSTP" => l::SIGTSTP,
        "TTIN" => l::SIGTTIN,
        "TTOU" => l::SIGTTOU,
        "URG" => l::SIGURG,
        "XCPU" => l::SIGXCPU,
        "XFSZ" => l::SIGXFSZ,
        "VTALRM" => l::SIGVTALRM,
        "PROF" => l::SIGPROF,
        "WINCH" => l::SIGWINCH,
        "IO" => l::SIGIO,
        "SYS" => l::SIGSYS,
        _ => return None,
    })
}

fn failed_signal(reason: SignalFailureReason, message: impl Into<String>) -> End {
    let mut end = End::new(Outcome::Failed, Why::Kind, message);
    let failure = SignalFailure {
        reason: reason.into(),
    };
    end.detail = failure.encode_to_vec().into();
    end
}

/// Does the action `signal`.
async fn send_signal(boxes: &Boxes, signal: &Signal) -> End {
    let Some(number) = signal_number(&signal.signal) else {
        let message = format!("there is no signal {:?}", signal.signal);
        return failed_signal(SignalFailureReason::UnknownSignal, message);
    };
    let Some(known) = known(boxes).await else {
        return failed_signal(
            SignalFailureReason::Unspecified,
            "the launcher is not reached",
        );
    };
    let start = Key::numbered(signal.origin, signal.number).to_string();
    let not_running = || {
        let message = format!("no command runs under {start}");
        failed_signal(SignalFailureReason::NotRunning, message)
    };
    let running = known
        .iter()
        .filter(|(name, state)| name.key == start && rank(Some(state)) == 2);
    let Some((to, _)) = running.max_by_key(|(name, _)| name.number) else {
        return not_running();
    };
    let request = wire::sandbox_to_launcher::Request::SignalBox(wire::SignalBox {
        name: to.wire(),
        signal: number,
        kill_after_ms: 0,
        why: String::new(),
    });
    let Ok(wire::launcher_to_sandbox::Message::BoxState(state)) = boxes.ask(request).await else {
        let message = "the launcher did not say whether the signal was sent";
        return End::new(Outcome::Unknown, Why::Unspecified, message);
    };
    let by_it = matches!(
        &state.state,
        Some(wire::box_state::State::Ended(ended))
            if ended.how == Some(adam_contract::core::v1beta1::process_end::How::Signal(number))
    );
    if by_it || rank(Some(&state)) == 2 {
        End::done(Bytes::new())
    } else {
        not_running()
    }
}

impl Part {
    fn runner(&self) -> Runner {
        Runner {
            commands: self.commands.clone(),
            boxes: self.boxes.clone(),
            reporter: self.reporter.clone(),
        }
    }

    /// Asks the launcher which unit this is.
    fn up(&mut self) {
        self.away = false;
        let (boxes, told) = (self.boxes.clone(), self.told.clone());
        self.tasks.spawn(async move {
            let request = wire::sandbox_to_launcher::Request::GetUnit(wire::GetUnit {});
            if let Ok(wire::launcher_to_sandbox::Message::Unit(unit)) = boxes.ask(request).await {
                let _ = told.send(Told::Unit(Box::new(unit)));
            }
        });
    }

    /// Takes the unit the launcher named.
    fn keep(&mut self, mut unit: wire::Unit) -> Result<(), Error> {
        check(&unit)?;
        // It changes as this part has it kept, and says nothing of which unit this is.
        let mark = std::mem::take(&mut unit.memory_mark);
        match &self.unit {
            Some(before) if *before != unit => {
                let message = "has another unit now, which takes a new start of this part";
                return Err(Error::Launcher(message.into()));
            }
            Some(_) => {}
            None => {
                (self.mark, self.took_over) = (mark, mark != 0);
                let outputs = Root {
                    path: unit.outputs.clone(),
                    writable: false,
                };
                let folders = unit.folders.iter().map(|folder| Root {
                    path: folder.target.clone(),
                    writable: folder.writable,
                });
                let roots = std::iter::once(outputs).chain(folders).collect();
                self.files = Some(Arc::new(Files::new(unit.folder.clone(), roots)));
                self.unit = Some(unit);
            }
        }
        if !self.registered {
            if self.mark == 0 {
                self.clear();
            } else if !std::mem::replace(&mut self.clearing, true) {
                let _ = self.told.send(Told::Cleared);
            }
            return Ok(());
        }
        if self.marking == 0 {
            self.reach(State::Ready);
        }
        let (boxes, commands) = (self.boxes.clone(), self.commands.clone());
        // The states come by themselves, with all that was missed.
        self.tasks.spawn(async move {
            known(&boxes).await;
            stop_again(&boxes, &commands).await;
        });
        Ok(())
    }

    /// Ends what runs of a process before this one. Without a mark of the core the part promises
    /// that nothing from before goes on.
    fn clear(&mut self) {
        if std::mem::replace(&mut self.clearing, true) {
            return;
        }
        let (boxes, told) = (self.boxes.clone(), self.told.clone());
        self.tasks.spawn(async move {
            end_all(&boxes).await;
            let _ = told.send(Told::Cleared);
        });
    }

    async fn register(&mut self, connection: &mut Connection) -> Result<(), Error> {
        let Some(unit) = &self.unit else {
            return Ok(());
        };
        let identity = unit.identity.clone().unwrap_or_default();
        let command = messages::command::Values {
            os: std::env::consts::OS.to_owned(),
            shell: SHELL.to_owned(),
            folder: unit.folder.clone(),
            user: USER.to_owned(),
            max_output_bytes: MAX_OUTPUT,
        };
        let file = messages::files::Values {
            folder: unit.folder.clone(),
            max_content_bytes: MAX_CONTENT,
        };
        let offer = |number, name: &str, kind: &str, values: Vec<u8>| Offer {
            number,
            name: name.to_owned(),
            kind: kind.to_owned(),
            values: values.into(),
            ..Offer::default()
        };
        let devices = vec![
            offer(COMMAND, "command", command::KIND, command.encode_to_vec()),
            Offer {
                // A write takes pieces, and the whole of its content may be on the way at once.
                limits: Limits {
                    max_ahead: MAX_CONTENT,
                    ..Limits::default()
                },
                ..offer(FILES, "files", files::KIND, file.encode_to_vec())
            },
        ];
        let unit = Unit {
            name: self.settings.unit.clone(),
            own: identity.own.into_bytes(),
            mark: Some(self.mark)
                .filter(|mark| *mark != 0)
                .and_then(|mark| Mark::from_bytes(&mark.to_le_bytes()).ok()),
            reach: Reach::InBox,
            devices,
        };
        connection.register(unit).await?;
        self.registered = true;
        Ok(())
    }

    fn reach(&mut self, state: State) {
        if self.registered {
            let reporter = self.reporter.clone();
            // Refused while the core has not answered the registration, which says it is ready.
            self.tasks.spawn(async move {
                let _ = reporter.state(&[COMMAND, FILES], state).await;
            });
        }
    }

    fn take(&mut self, event: Event) -> Result<(), Error> {
        match event {
            Event::Refused { reason, .. } => {
                let message = format!("named a unit that the core refused: {reason}");
                return Err(Error::Launcher(message));
            }
            // A loss of the core stops nothing that runs: `Lost` says what to let go.
            Event::Stop {
                why: Why::SenderGone,
                ..
            } => {}
            Event::Stop { sending, why } => {
                let why = match why {
                    Why::Halt => Stopping::Halt,
                    _ => Stopping::Cancel,
                };
                self.cancel(sending, why);
            }
            Event::Halt { epoch } => self.halt(epoch),
            Event::Release { epoch, .. } => {
                let work = self.release();
                self.answer_within(epoch, work, false);
            }
            Event::Lost { .. } => {
                let work = self.release();
                self.tasks.spawn(work);
            }
            Event::Piece(piece) => self.piece(piece),
            Event::Ask {
                sending,
                device,
                action,
                output_from,
            } => self.ask(sending, device, &action, output_from),
            Event::Registered { mark, .. } => self.keep_mark(&mark),
            Event::Forget { unit, keys } => self.forget(unit, keys),
            Event::Erase { unit, origin } => self.erase(unit, origin),
            _ => {}
        }
        Ok(())
    }

    fn act(&mut self, action: &Action, before: Instant) {
        match (action.device, action.action.as_str()) {
            (COMMAND, command::START) => self.start(action, before),
            (COMMAND, command::SIGNAL) => self.signal(action),
            _ => self.file(action, before),
        }
    }

    fn report_end(&mut self, sending: Sending, end: End) {
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            // A report that cannot be sent means that the core is lost, which ends the part.
            let _ = reporter.ended(&sending, end).await;
        });
    }

    fn invalid(&mut self, sending: Sending, message: String) {
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = not_begun(&reporter, &sending, Why::Invalid, message).await;
        });
    }

    fn start(&mut self, action: &Action, before: Instant) {
        let sending = action.sending.clone();
        let name = Name::of(&sending);
        let folder = self.unit.as_ref().map_or("", |unit| unit.folder.as_str());
        let request = Start::decode(action.arguments.clone())
            .map_err(|error| error.to_string())
            .and_then(|start| opening(&name, start, folder));
        let request = match request {
            Ok(request) => request,
            Err(message) => return self.invalid(sending, message),
        };
        let runner = self.runner();
        let mut commands = locked(&self.commands);
        // The same sending again: its end comes once.
        if commands.contains_key(&name) {
            return;
        }
        let (given, next) = oneshot::channel();
        let previous = std::mem::replace(&mut self.opened, next);
        let mut command = Command::new(sending.key().clone());
        let open = Open { request, before };
        command.task = Some(
            self.tasks
                .spawn(runner.start(sending, open, previous, given)),
        );
        commands.insert(name, command);
    }

    /// Answers what the core asks about a sending, and sends the output of a command again. The
    /// core waits for an answer, and hears of all that has not ended that it goes on, begun or
    /// not: the contract has no other word for that. This process remembers all it was given, so
    /// one that it does not know did not come, unless a process before it may have been given it.
    fn ask(&mut self, sending: Sending, device: u32, action: &str, from: u64) {
        let name = Name::of(&sending);
        let commands = self.commands.clone();
        if self.took_over && !self.given(&name) {
            return self.take_over(sending, device, from);
        }
        let detail = match locked(&commands).get_mut(&name) {
            Some(command) => {
                command.from = Some(from);
                command.news.notify_one();
                match command.state.as_ref() {
                    // Its end is on the way.
                    Some(state)
                        if matches!(state.state, Some(wire::box_state::State::NotStarted(_))) =>
                    {
                        return;
                    }
                    Some(state) if rank(Some(state)) > 1 => running(state),
                    _ => Bytes::new(),
                }
            }
            None if self.writing.contains_key(&name) => Bytes::new(),
            None => {
                let work = locked(&self.work);
                let waits = work.waiting.contains_key(&name);
                if !waits && !work.doing.contains_key(&name) {
                    drop(work);
                    // An action that is named ran in a task of this part, which tells its end.
                    if action.is_empty() {
                        self.not_started(sending);
                    }
                    return;
                }
                Bytes::new()
            }
        };
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            // A report that cannot be sent means that the core is lost, which ends the part.
            let _ = reporter.running(&sending, detail).await;
        });
    }

    /// Whether this process has an action that has not ended.
    fn given(&self, name: &Name) -> bool {
        let work = locked(&self.work);
        locked(&self.commands).contains_key(name)
            || self.writing.contains_key(name)
            || work.waiting.contains_key(name)
            || work.doing.contains_key(name)
    }

    /// Answers about a sending that a process before this one may have been given. Of a command
    /// the launcher keeps the box, and it is followed again. Of anything else nothing is kept.
    fn take_over(&mut self, sending: Sending, device: u32, from: u64) {
        let unknown = || {
            let message = "this part was started again and cannot tell what became of it";
            End::new(Outcome::Unknown, Why::Unspecified, message)
        };
        if device != COMMAND {
            return self.report_end(sending, unknown());
        }
        let name = Name::of(&sending);
        let mut command = Command::new(sending.key().clone());
        command.from = Some(from);
        let runner = self.runner();
        // Held until the command is there for the task to find.
        let mut commands = locked(&self.commands);
        let follow = {
            let name = name.clone();
            async move {
                let mut known = loop {
                    runner.boxes.wait().await;
                    match known(&runner.boxes).await {
                        Some(known) => break known,
                        None => sleep(CLEAR_LOOK).await,
                    }
                };
                let Some(state) = known.remove(&name) else {
                    return runner.done(&name, &sending, Some(unknown())).await;
                };
                let waits = rank(Some(&state)) == 1;
                let stop = match locked(&runner.commands).get_mut(&name) {
                    Some(command) => {
                        if rank(Some(&state)) > rank(command.state.as_ref()) {
                            command.state = Some(state);
                        }
                        command.stop
                    }
                    None => return,
                };
                // The core waits for an answer, and a box that waits may wait for long.
                if waits {
                    let _ = runner.reporter.running(&sending, Bytes::new()).await;
                }
                // One that came before the box was known.
                if let Some(why @ (Stopping::Cancel | Stopping::Halt)) = stop {
                    signal_all(&runner.boxes, &runner.commands, [name.clone()].into(), why).await;
                }
                runner.watch(&name, &sending).await;
            }
        };
        command.task = Some(self.tasks.spawn(follow));
        commands.insert(name, command);
    }

    /// Has the launcher keep the mark that the core gave. No command is opened and no file is
    /// touched until it has. With another mark than was kept, the core knows nothing of what
    /// was before, which is ended and removed first; the devices are away meanwhile.
    fn keep_mark(&mut self, mark: &Mark) {
        let Ok(mark) = <[u8; 8]>::try_from(mark.as_bytes()) else {
            return;
        };
        let mark = u64::from_le_bytes(mark);
        let before = std::mem::replace(&mut self.mark, mark);
        if before == mark {
            return;
        }
        if before != 0 {
            self.took_over = false;
        }
        let (opened, next) = oneshot::channel::<()>();
        let last_opened = std::mem::replace(&mut self.opened, next);
        let (changed, next) = oneshot::channel::<()>();
        let last_changed = self.changed.replace(next);
        self.marking += 1;
        if before != 0 {
            self.reach(State::Away);
        }
        let outputs = self.unit.as_ref().map(|unit| unit.outputs.clone());
        let outputs = PathBuf::from(outputs.unwrap_or_default());
        let (boxes, told) = (self.boxes.clone(), self.told.clone());
        self.tasks.spawn(async move {
            // What was on its way is there before it is looked for.
            let _ = last_opened.await;
            if let Some(last) = last_changed {
                let _ = last.await;
            }
            drop_memory(&boxes, outputs, before).await;
            keep(&boxes, mark).await;
            drop((opened, changed));
            let _ = told.send(Told::Marked);
        });
    }

    fn marked(&mut self) {
        self.marking -= 1;
        if self.marking == 0 && !self.away {
            self.reach(State::Ready);
        }
    }

    /// Stops one sending: a command by its box, an action on files only when it has not begun.
    fn cancel(&mut self, sending: Sending, why: Stopping) {
        let name = Name::of(&sending);
        if let Some(writing) = self.writing.remove(&name) {
            return self.let_write_go(writing.sending, why);
        }
        if let Some((_, stop)) = locked(&self.work).waiting.get_mut(&name) {
            ask_to_stop(stop, why);
            return;
        }
        let tracked = match locked(&self.commands).get_mut(&name) {
            Some(command) => {
                ask_to_stop(&mut command.stop, why);
                command.news.notify_one();
                true
            }
            None => false,
        };
        let runner = self.runner();
        self.tasks.spawn(async move {
            let mut following = JoinSet::new();
            if !tracked {
                // The core asks again when the unit is back.
                let Some(mut known) = known(&runner.boxes).await else {
                    return;
                };
                let Some(state) = known.remove(&name) else {
                    return;
                };
                let mut command = Command::new(sending.key().clone());
                command.from = Some(state.output_bytes);
                (command.state, command.told_running) = (Some(state), true);
                command.stop = Some(why);
                locked(&runner.commands).insert(name.clone(), command);
                let (follower, name) = (runner.clone(), name.clone());
                following.spawn(async move { follower.watch(&name, &sending).await });
            }
            signal_all(&runner.boxes, &runner.commands, [name].into(), why).await;
            following.join_all().await;
        });
    }

    /// Stops every command of the unit, also one that this process does not know. It is answered
    /// when the launcher has taken each signal, or after [`HALT_WITHIN`], with what has not ended
    /// by then.
    fn halt(&mut self, epoch: u64) {
        let mut names = HashSet::new();
        for (name, command) in locked(&self.commands).iter_mut() {
            ask_to_stop(&mut command.stop, Stopping::Halt);
            command.news.notify_one();
            if rank(command.state.as_ref()) < 3 {
                names.insert(name.clone());
            }
        }
        self.stop_waiting(Stopping::Halt);
        self.let_writes_go(Stopping::Halt);
        let (boxes, commands) = (self.boxes.clone(), self.commands.clone());
        let work = async move {
            // Not for a unit that is out of reach: the core stops what runs there when it is back.
            let Some(known) = known(&boxes).await else {
                return;
            };
            for (name, state) in known {
                if rank(Some(&state)) < 3 {
                    names.insert(name);
                } else {
                    names.remove(&name);
                }
            }
            signal_all(&boxes, &commands, names, Stopping::Halt).await;
        };
        self.answer_within(epoch, work, true);
    }

    /// Lets go what has not started, and returns the rest of that work. What runs goes on.
    fn release(&mut self) -> impl Future<Output = ()> + Send + 'static {
        let mut names = Vec::new();
        for (name, command) in locked(&self.commands).iter_mut() {
            if rank(command.state.as_ref()) < 2 {
                command.stop.get_or_insert(Stopping::Release);
                command.news.notify_one();
                names.push(name.clone());
            }
        }
        self.stop_waiting(Stopping::Release);
        self.let_writes_go(Stopping::Release);
        let boxes = self.boxes.clone();
        async move {
            for name in names {
                // Looking takes the name, so that the box is never opened. An unreached launcher
                // opens none either.
                let _ = boxes.ask(look_request(&name)).await;
            }
        }
    }

    /// Answers a halt or a release when `work` is done, or after [`HALT_WITHIN`]. Work that is
    /// slower goes on.
    fn answer_within(
        &mut self,
        epoch: u64,
        work: impl Future<Output = ()> + Send + 'static,
        tell_unsure: bool,
    ) {
        let (commands, files, told) = (self.commands.clone(), self.work.clone(), self.told.clone());
        let work = self.tasks.spawn(work);
        self.tasks.spawn(async move {
            let _ = timeout(HALT_WITHIN, async {
                while !work.is_finished() {
                    sleep(Duration::from_millis(5)).await;
                }
            })
            .await;
            let unsure = match tell_unsure {
                true => unsure(&commands, &files),
                false => Unsure::default(),
            };
            let _ = told.send(Told::Stopped { epoch, unsure });
        });
    }

    fn stop_waiting(&mut self, why: Stopping) {
        for (_, stop) in locked(&self.work).waiting.values_mut() {
            stop.get_or_insert(why);
        }
    }

    /// Does the action `signal`.
    fn signal(&mut self, action: &Action) {
        let sending = action.sending.clone();
        let signal = match Signal::decode(action.arguments.clone()) {
            Ok(signal) => signal,
            Err(error) => return self.invalid(sending, error.to_string()),
        };
        let (name, key) = (Name::of(&sending), sending.key().clone());
        locked(&self.work).doing.insert(name.clone(), key);
        let (boxes, work, reporter) =
            (self.boxes.clone(), self.work.clone(), self.reporter.clone());
        self.tasks.spawn(async move {
            let end = send_signal(&boxes, &signal).await;
            locked(&work).doing.remove(&name);
            let _ = reporter.ended(&sending, end).await;
        });
    }

    /// Takes an action on files. A write waits for its content.
    fn file(&mut self, action: &Action, before: Instant) {
        let sending = action.sending.clone();
        let act = match kind::act(&action.action, action.arguments.clone()) {
            Ok(Some(act)) => act,
            Ok(None) => {
                let message = format!("the kind has no action {}", action.action);
                return self.invalid(sending, message);
            }
            Err(error) => return self.invalid(sending, error.to_string()),
        };
        if self.files.is_none() {
            return self.invalid(sending, "the unit is not there yet".to_owned());
        }
        if matches!(act, Act::Write { .. }) {
            let writing = Writing {
                sending,
                act,
                before,
                content: Vec::new(),
            };
            self.writing.insert(Name::of(&writing.sending), writing);
        } else {
            self.run(sending, act, before);
        }
    }

    /// Takes a piece of the content of a write, which is done after its last one.
    fn piece(&mut self, piece: Piece) {
        let name = Name::of(&piece.sending);
        let Some(writing) = self.writing.get_mut(&name) else {
            return;
        };
        let whole = writing.content.len() as u64;
        // What the core has not heard of as applied comes again after it asked.
        let again = whole.saturating_sub(piece.position);
        let new = piece
            .data
            .get(usize::try_from(again).unwrap_or(usize::MAX)..);
        let new = new.unwrap_or_default();
        let fits = piece.position <= whole && whole + new.len() as u64 <= MAX_CONTENT;
        if fits {
            writing.content.extend_from_slice(new);
        }
        if !fits || piece.last {
            let Some(mut writing) = self.writing.remove(&name) else {
                return;
            };
            if !fits {
                let message = format!("the content is not at most {MAX_CONTENT} bytes in order");
                let mut end = End::new(Outcome::Failed, Why::Kind, message);
                end.detail = kind::failure(Reason::TooLarge);
                return self.report_end(writing.sending, end);
            }
            if let Act::Write { content, .. } = &mut writing.act {
                *content = writing.content.into();
            }
            self.run(writing.sending, writing.act, writing.before);
        }
        let (reporter, sending, next) = (self.reporter.clone(), piece.sending, piece.next_position);
        self.tasks.spawn(async move {
            // Makes room for the next piece.
            let _ = reporter.reached(&sending, next).await;
        });
    }

    /// Ends a write that was not done, since its content was not whole.
    fn let_write_go(&mut self, sending: Sending, why: Stopping) {
        let why = match why {
            Stopping::Silently => return,
            Stopping::Release => return self.not_started(sending),
            Stopping::Halt => Why::Halt,
            Stopping::Cancel => Why::Stopped,
        };
        let end = End::new(Outcome::Stopped, why, "it was stopped before it began");
        self.report_end(sending, end);
    }

    fn let_writes_go(&mut self, why: Stopping) {
        for writing in std::mem::take(&mut self.writing).into_values() {
            self.let_write_go(writing.sending, why);
        }
    }

    fn not_started(&mut self, sending: Sending) {
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = not_begun(&reporter, &sending, Why::Unspecified, String::new()).await;
        });
    }

    /// Does an action on files after every change that came before it. A change does not wait for
    /// the reads before it: each of them sees one whole state of a file.
    fn run(&mut self, sending: Sending, act: Act, before: Instant) {
        let Some(files) = self.files.clone() else {
            return;
        };
        let name = Name::of(&sending);
        let changes = matches!(act, Act::Write { .. } | Act::Remove { .. });
        // A change hands the next one a new thing to wait for. A read waits for the change before
        // it and passes that wait on.
        let previous = self.changed.take();
        let (made, next) = oneshot::channel::<()>();
        self.changed = Some(next);
        let key = sending.key().clone();
        locked(&self.work).waiting.insert(name.clone(), (key, None));
        let (work, reporter) = (self.work.clone(), self.reporter.clone());
        self.tasks.spawn(async move {
            if let Some(previous) = previous {
                let _ = previous.await;
            }
            // Dropped when this is done, or at once for a read.
            let _made = changes.then_some(made);
            let (key, stop) = {
                let mut work = locked(&work);
                let Some((key, stop)) = work.waiting.remove(&name) else {
                    return;
                };
                if stop.is_none() {
                    work.doing.insert(name.clone(), key.clone());
                }
                (key, stop)
            };
            let _ = match stop {
                Some(Stopping::Release) => {
                    not_begun(&reporter, &sending, Why::Unspecified, String::new()).await
                }
                Some(Stopping::Silently) => return,
                Some(why) => {
                    let why = match why {
                        Stopping::Halt => Why::Halt,
                        _ => Why::Stopped,
                    };
                    let end = End::new(Outcome::Stopped, why, "it was stopped before it began");
                    reporter.ended(&sending, end).await
                }
                // Its time was over before it began.
                None if Instant::now() > before => {
                    locked(&work).doing.remove(&name);
                    not_begun(&reporter, &sending, Why::Unspecified, String::new()).await
                }
                None => {
                    let done = tokio::task::spawn_blocking(move || files.act(&key, &act)).await;
                    locked(&work).doing.remove(&name);
                    match done {
                        Ok(Ok(done)) => {
                            let (given, detail) = kind::done(done);
                            if !given.is_empty() {
                                // A link that is lost fails the end below too.
                                let _ = reporter.bytes(&sending, 0, given).await;
                            }
                            reporter.ended(&sending, End::done(detail)).await
                        }
                        Ok(Err(Refused::Failed { reason, message })) => {
                            let mut end = End::new(Outcome::Failed, Why::Kind, message);
                            end.detail = kind::failure(reason);
                            reporter.ended(&sending, end).await
                        }
                        Ok(Err(Refused::Invalid(message))) => {
                            not_begun(&reporter, &sending, Why::Invalid, message).await
                        }
                        Err(error) => {
                            let message = error.to_string();
                            let end = End::new(Outcome::Unknown, Why::Unspecified, message);
                            reporter.ended(&sending, end).await
                        }
                    }
                }
            };
        });
    }

    fn forget(&mut self, unit: String, keys: Vec<Key>) {
        let (boxes, reporter) = (self.boxes.clone(), self.reporter.clone());
        self.tasks.spawn(async move {
            for key in &keys {
                let request = wire::sandbox_to_launcher::Request::ForgetBox(wire::ForgetBox {
                    repeat_key: key.to_string(),
                });
                let answer = boxes.ask(request).await;
                // The core asks again when the unit is back.
                if !matches!(
                    answer,
                    Ok(wire::launcher_to_sandbox::Message::BoxForgotten(_))
                ) {
                    return;
                }
            }
            let _ = reporter.forgotten(&unit, &keys).await;
        });
    }

    /// Ends and deletes all commands of a conversation that was forgotten. Until the launcher has,
    /// a halt names them.
    fn erase(&mut self, unit: String, origin: Origin) {
        for command in locked(&self.commands).values() {
            if origin.made(&command.key) {
                command.drop_task();
            }
        }
        self.writing
            .retain(|_, writing| !origin.made(writing.sending.key()));
        for (key, stop) in locked(&self.work).waiting.values_mut() {
            if origin.made(key) {
                *stop = Some(Stopping::Silently);
            }
        }
        let (boxes, reporter) = (self.boxes.clone(), self.reporter.clone());
        let (commands, work) = (self.commands.clone(), self.work.clone());
        self.tasks.spawn(async move {
            let request = wire::sandbox_to_launcher::Request::EraseBoxes(wire::EraseBoxes {
                key_prefix: origin.as_prefix().to_owned(),
                ..wire::EraseBoxes::default()
            });
            let answer = boxes.ask(request).await;
            // The core asks again when the unit is back.
            if !matches!(
                answer,
                Ok(wire::launcher_to_sandbox::Message::BoxesErased(_))
            ) {
                return;
            }
            locked(&commands).retain(|_, command| !origin.made(&command.key));
            loop {
                let busy = {
                    let work = locked(&work);
                    let waiting = work.waiting.values().any(|(key, _)| origin.made(key));
                    waiting || work.doing.values().any(|key| origin.made(key))
                };
                if !busy {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
            let _ = reporter.erased(&unit, &origin).await;
        });
    }
}
