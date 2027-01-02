//! What the launcher of one body does, for the core and for the connection that may open boxes.
//!
//! One thread owns all of it, so each call is whole before the next. What happens by itself comes in
//! as a [`Happened`], from the one party that watches each box, and what is to be said of it goes
//! out as a [`Tell`]. Nobody else settles a box or says how it ended.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;
use std::pin::Pin;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use adam_box::{Maker, Program, Wall, WallError, stop};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use adam_sluice::{Door, Gateway, Opening};
use tokio::sync::mpsc::UnboundedSender;

use crate::boxes::Erasing;
use crate::checks::new_door;
use crate::plugins::Plugin;
use crate::{
    BodyPrograms, BoxName, CommandError, Commands, DiskError, GivenError, Held, Layout, Machine,
    MachineError, Parts, PartsError, Programs, Refused, Secrets, agent_folder, own_mark,
    program_of,
};

/// Every wait of the launcher has an end, and these are all of them beside those of the gateway.
pub mod waits {
    use std::time::Duration;

    /// How long a plugin's box may take until its program starts.
    pub const START_WITHIN: Duration = Duration::from_secs(20);
    /// How long after a `SIGKILL` inside a box the launcher ends the box itself. The supervisor has
    /// that time to bring the output and the end to the disk.
    pub const LATE_KILL: Duration = Duration::from_secs(5);
    /// How long the processes of a box that was killed may take to be gone.
    pub const ENDS_WITHIN: Duration = Duration::from_secs(10);
    /// How long a new launcher waits for the lock of the one before, which a process that it was
    /// starting when it ended may still hold.
    pub const LOCK_WITHIN: Duration = Duration::from_secs(2);
    /// How long a plugin that the launcher ends unasked has to end: one whose socket was made anew,
    /// and every one once no core came back.
    pub const UNASKED_END_GRACE: Duration = Duration::from_secs(10);
    /// How long the plugins go on with no core connected, before the launcher ends them.
    pub const CORE_BACK_WITHIN: Duration = Duration::from_secs(60);
    /// The time between two looks at the logs and the sockets.
    pub const LOOK_EVERY: Duration = Duration::from_secs(5);

    /// In a cluster, how long a new launcher waits for the wrappers, which tell it what runs, and
    /// a start for a wrapper that is away.
    pub const MET_WITHIN: Duration = Duration::from_secs(5);
    /// How long a wrapper may be away before what it ran counts as lost.
    pub const AWAY_FOR: Duration = Duration::from_secs(10);
    /// How long a wrapper may take to start its plugin. Longer than a box on this machine may.
    pub const WRAPPED_START_WITHIN: Duration = Duration::from_secs(20);
    /// How long after the grace of an end and [`AWAY_FOR`] a wrapper may take to tell the end.
    pub const LATE_END: Duration = Duration::from_secs(5);
    /// How long a connection may take to say the token of its wrapper.
    pub const HELLO_WITHIN: Duration = Duration::from_secs(10);
}

/// The core's share of the processor against 100 of a box whose spec says nothing.
const CORE_WEIGHT: u32 = 1000;

/// The door of all command boxes, which hold the same.
pub(crate) const COMMANDS_DOOR: &str = "commands";

/// What a launcher is started with.
pub struct Config {
    /// The body's folder, which its owner alone opens.
    pub folder: PathBuf,
    /// Makes boxes.
    pub maker: Maker,
    /// The body's own gateway. `None`: a box that names hosts does not start.
    pub gateway: Option<Rc<Gateway>>,
    /// The values of the keys and secrets that the launcher was given.
    pub secrets: Secrets,
    /// The programs that run outside every box beside the core.
    pub outside: Vec<Program>,
    /// Why those are not all that are there. No box gets a folder to write in then.
    pub unknown: Option<String>,
    /// How many boxes of commands run at the same time.
    pub max_boxes: usize,
    /// How many bytes the outputs of commands that are not forgotten may have before no new command
    /// starts.
    pub max_output: u64,
    /// How long the name and the output of a forgotten command stay.
    pub kept_for: Duration,
    /// [`waits::CORE_BACK_WITHIN`], which a test makes short.
    pub core_back_within: Duration,
}

/// What came of something that takes a while, or that happens by itself.
#[derive(Debug)]
pub enum Happened {
    /// The program of a plugin's box runs.
    PluginStarted(String, String),
    /// Nothing of a plugin's box is left.
    PluginGone(String, String),
    /// Something of a command's box changed.
    BoxChanged(BoxName),
    /// Nothing of a command's box is left.
    BoxGone(BoxName),
    /// Nothing is left of a box that is being erased.
    Erased(BoxName, Result<(), String>),
}

/// What the launcher has to say.
#[derive(Debug, PartialEq)]
pub enum Tell {
    /// A plugin runs.
    Started(wire::PluginStarted),
    /// A plugin does not run, and why.
    NotStarted(wire::PluginNotStarted),
    /// None of a plugin's processes is left: the answer to a request to end it, or an event.
    Ended(wire::PluginEnded),
    /// A command started or ended.
    Box(wire::BoxState),
    /// All boxes of this beginning of keys are deleted, or why not.
    Erased(String, Result<(), String>),
    /// What a person has to know.
    Problem(String),
}

/// Why something that was asked for is not done. The sentences reach the core.
#[derive(Debug, thiserror::Error)]
pub enum ServiceError {
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error(transparent)]
    Disk(#[from] DiskError),
    #[error(transparent)]
    Machine(#[from] MachineError),
    #[error(transparent)]
    Given(#[from] GivenError),
    #[error(transparent)]
    Parts(#[from] PartsError),
    #[error(transparent)]
    Commands(#[from] CommandError),
    #[error(transparent)]
    Record(#[from] adam_box::RecordError),
    #[error(transparent)]
    Box(#[from] adam_box::BoxError),
    #[error(transparent)]
    Wall(#[from] WallError),
    #[error("{what}: {source}")]
    Io {
        /// What was being done.
        what: &'static str,
        source: io::Error,
    },
}

pub(crate) fn io_for(what: &'static str) -> impl Fn(io::Error) -> ServiceError {
    move |source| ServiceError::Io { what, source }
}

pub(crate) fn refused<T>(reason: impl Into<String>) -> Result<T, ServiceError> {
    Err(Refused(reason.into()).into())
}

/// What the gateway said to a table of doors, and what is to be said about it.
pub(crate) type Served = (Result<BTreeMap<String, Opening>, String>, Vec<String>);

/// A table of doors on its way to the gateway.
pub(crate) type Serving = Pin<Box<dyn Future<Output = Served>>>;

/// A change of doors that the gateway has yet to take: what was there before.
pub(crate) struct Change {
    before: Vec<(String, Option<Door>)>,
}

/// The launcher of one body.
pub struct Service {
    pub(crate) config: Config,
    pub(crate) layout: Layout,
    /// The body's folder with no link in its path.
    pub(crate) body: PathBuf,
    pub(crate) wall: Wall,
    pub(crate) machine: Machine,
    pub(crate) commands: Commands,
    pub(crate) programs: Programs,
    mark: [u8; 16],
    /// Held for as long as the launcher serves the body.
    _lock: File,
    core: Option<Result<Program, String>>,
    doors: BTreeMap<String, Door>,
    /// Those of `doors`, as the gateway gave them last.
    openings: BTreeMap<String, Opening>,
    pub(crate) plugins: BTreeMap<String, Plugin>,
    pub(crate) erasing: Vec<Erasing>,
    /// When a box is killed if it is still there.
    pub(crate) kills: Vec<(Instant, adam_box::Record)>,
    pub(crate) tells: Vec<Tell>,
    pub(crate) happened: UnboundedSender<Happened>,
}

impl Service {
    /// Takes up the folder of a body, with all that still runs or ended while no launcher was there.
    /// What happens from then on comes to `happened`, for [`Service::on`].
    pub async fn open(
        config: Config,
        happened: UnboundedSender<Happened>,
    ) -> Result<Self, ServiceError> {
        let found = fs::metadata(&config.folder).map_err(io_for("the body's folder"))?;
        if !found.is_dir() || std::os::unix::fs::MetadataExt::mode(&found) & 0o077 != 0 {
            let folder = config.folder.display();
            return refused(format!(
                "{folder} is not a folder that its owner alone opens"
            ));
        }
        stop::watch(&config.folder.join("stop").join("launcher"));
        let wall = Wall::new(&config.folder)?;
        let body = fs::canonicalize(&config.folder).map_err(io_for("the body's folder"))?;
        let layout = Layout::of(&config.folder);
        for folder in [
            layout.launcher(),
            layout.agent(),
            layout.home(),
            layout.outputs(),
            layout.boxes(),
            layout.forgotten(),
            layout.plugins(),
            layout.programs(),
            layout.door(),
            layout.logs(),
        ] {
            make_folder(&folder)?;
        }
        let lock = take_lock(&layout)?;
        let mark = own_mark(&layout)?;
        let machine = Machine::at(body.parent().unwrap_or(&body).join(".machine"));
        let mut service = Self {
            commands: Commands::of(layout.clone()),
            programs: Programs::at(layout.programs()),
            config,
            layout,
            body,
            wall,
            machine,
            mark,
            _lock: lock,
            core: None,
            doors: BTreeMap::new(),
            openings: BTreeMap::new(),
            plugins: BTreeMap::new(),
            erasing: Vec::new(),
            kills: Vec::new(),
            tells: Vec::new(),
            happened,
        };
        let others = service.config.outside.clone();
        service
            .machine
            .note_programs(&service.body, |programs: &mut BodyPrograms| {
                programs.others = others;
            })?;
        service.take_up_plugins().await?;
        service.take_up_boxes()?;
        Ok(service)
    }

    pub(crate) fn core_back_within(&self) -> Duration {
        self.config.core_back_within
    }

    /// What there is to say since this was asked last.
    pub fn tells(&mut self) -> Vec<Tell> {
        std::mem::take(&mut self.tells)
    }

    pub(crate) fn problem(&mut self, what: impl Into<String>) {
        self.tells.push(Tell::Problem(what.into()));
    }

    /// Acts on what happened.
    pub fn on(&mut self, happened: Happened) {
        match happened {
            Happened::PluginStarted(plugin, instance) => self.plugin_started(&plugin, &instance),
            Happened::PluginGone(plugin, instance) => self.plugin_gone(&plugin, &instance),
            Happened::BoxChanged(name) => self.box_changed(&name),
            Happened::BoxGone(name) => self.box_gone(&name),
            Happened::Erased(name, result) => self.box_erased(&name, result),
        }
    }

    /// When [`Service::due`] has something to do next.
    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        let starts = self.plugins.values().filter_map(Plugin::deadline);
        let erasing = self.erasing.iter().map(Erasing::deadline);
        let kills = self.kills.iter().map(|(at, _)| *at);
        starts.chain(erasing).chain(kills).min()
    }

    /// Ends the waits that are over at `now`.
    pub fn due(&mut self, now: Instant) {
        let (late, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.kills)
            .into_iter()
            .partition(|(at, _)| *at <= now);
        self.kills = kept;
        for (_, record) in late {
            if let Err(error) = record.kill() {
                self.problem(format!("a box cannot be ended: {error}"));
            }
        }
        self.late_plugins(now);
        self.late_erasing(now);
    }

    /// Does what is done from time to time.
    pub fn look(&mut self) {
        if let Err(error) = crate::logs::trim(&self.layout.logs()) {
            self.problem(format!(
                "the logs of the plugins are not kept within their limit: {error}"
            ));
        }
        self.end_plugins_with_old_sockets();
        if let Err(error) = self
            .commands
            .drop_forgotten(SystemTime::now(), self.config.kept_for)
        {
            self.problem(format!(
                "what is kept of old commands is not deleted: {error}"
            ));
        }
    }

    /// Says which process is the core, whose program no box may change. It fails when a box of another
    /// body may, and the core is not to be served then.
    pub fn core_runs(&mut self, pid: u32) -> Result<(), ServiceError> {
        let (known, found) = match program_of("the core", pid) {
            Ok(program) => (Ok(program.clone()), Some(program)),
            Err(error) => (Err(error.to_string()), error.found),
        };
        self.core = Some(known);
        self.machine
            .note_programs(&self.body, |programs: &mut BodyPrograms| {
                programs.core = found;
            })?;
        Ok(())
    }

    /// Gives the core its share of the processor against the boxes.
    pub(crate) fn weigh_core(&self, pid: u32) -> Result<(), adam_box::BoxError> {
        self.config.maker.weigh(pid, "adam-core", CORE_WEIGHT)
    }

    /// The programs outside every box. A launcher that was started anew does not know the core until
    /// it connects; the folders were looked at with it when their plugin was started.
    fn outside(&self) -> Result<Vec<Program>, String> {
        if let Some(unknown) = &self.config.unknown {
            return Err(unknown.clone());
        }
        let mut all = self.config.outside.clone();
        if let Some(core) = &self.core {
            all.insert(0, core.clone()?);
        }
        Ok(all)
    }

    /// Calls `put` with what boxes are put together with.
    pub(crate) fn with_parts<T>(&self, put: impl FnOnce(&Parts<'_>) -> T) -> T {
        let outside = self.outside();
        put(&Parts {
            layout: &self.layout,
            wall: &self.wall,
            programs: &self.programs,
            outside: outside.as_ref().map(Vec::as_slice).map_err(String::as_str),
            user: rustix::process::getuid().as_raw(),
            group: rustix::process::getgid().as_raw(),
        })
    }

    /// Why a unit may not be on this machine. For one that may, and that acts here outside a box, it
    /// returns the lock that keeps every brain with a key out for as long as the file is open
    /// anywhere. It is for the core, and the launcher keeps no copy.
    pub fn check_unit(&self, reach: wire::Reach) -> Result<Option<Held>, ServiceError> {
        match reach {
            wire::Reach::InBox | wire::Reach::Elsewhere => Ok(None),
            wire::Reach::ThisMachine => Ok(Some(self.machine.unit_outside()?)),
            wire::Reach::Unspecified => refused("it is not said where the unit acts"),
        }
    }

    /// What the connection that may open boxes registers.
    pub fn unit(&self) -> Result<wire::Unit, ServiceError> {
        let (_, rules) = self.connection()?;
        let Some(first) = rules.folders.first() else {
            return refused("the boxes of commands have no folder");
        };
        let own = if first.source.is_empty() {
            agent_folder(&self.layout)?
        } else {
            String::new()
        };
        Ok(wire::Unit {
            identity: Some(core::Identity {
                own,
                mark: self.mark.to_vec().into(),
            }),
            memory_mark: self.commands.memory_mark()?,
            folder: first.target.clone(),
            outputs: format!("{}/{}", adam_box::RUN_FOLDER, crate::OUTPUTS),
            folders: rules
                .folders
                .iter()
                .map(|f| wire::UnitFolder {
                    target: f.target.clone(),
                    writable: f.writable,
                })
                .collect(),
        })
    }

    /// Enters the doors of boxes in the table, and takes away that of one that names no host.
    /// The future gives the table to the gateway, and [`Service::doors_changed`] takes what came of
    /// it. It holds nothing of the service, which goes on meanwhile. `None` when no door changes.
    pub(crate) fn change_doors(
        &mut self,
        boxes: &[(String, &core::Box)],
    ) -> Result<Option<(Change, Serving)>, ServiceError> {
        let mut doors = Vec::new();
        for (name, b) in boxes {
            let door = new_door(name, b, &self.config.secrets).or_else(|error| {
                if name == COMMANDS_DOOR {
                    refused(format!("the boxes of commands: {error}"))
                } else {
                    Err(error.into())
                }
            })?;
            if !b.hosts.is_empty() || self.doors.contains_key(name) {
                doors.push((name.clone(), (!b.hosts.is_empty()).then_some(door)));
            }
        }
        if doors.is_empty() {
            return Ok(None);
        }
        if self.config.gateway.is_none() {
            return refused("the box names hosts, and this launcher has no gateway");
        }
        let before = doors
            .into_iter()
            .map(|(name, door)| {
                let before = match door {
                    Some(door) => self.doors.insert(name.clone(), door),
                    None => self.doors.remove(&name),
                };
                (name, before)
            })
            .collect();
        Ok(Some((Change { before }, self.serving())))
    }

    /// Takes what the gateway said to a change, and undoes the change when it did not take it.
    pub(crate) fn doors_changed(
        &mut self,
        change: Change,
        served: Served,
    ) -> Result<(), ServiceError> {
        let Err(error) = self.served(served) else {
            return Ok(());
        };
        for (name, before) in change.before {
            match before {
                Some(before) => self.doors.insert(name, before),
                None => self.doors.remove(&name),
            };
        }
        refused(format!("the gateway: {error}"))
    }

    /// The door of a box that names hosts, after the gateway took it.
    pub(crate) fn door_of(
        &self,
        name: &str,
        b: &core::Box,
    ) -> Result<Option<Opening>, ServiceError> {
        if b.hosts.is_empty() {
            return Ok(None);
        }
        let Some(opening) = self.openings.get(name) else {
            return refused("the gateway opened no door for the box");
        };
        let secret = self.doors.get(name).is_some_and(|d| !d.secrets.is_empty());
        if secret && opening.ca.is_empty() {
            return refused("the gateway gave no CA for a box with a secret");
        }
        Ok(Some(opening.clone()))
    }

    /// The door of a box that was opened before, `None` when the box has none.
    pub(crate) fn opening(&self, name: &str) -> Result<Option<Opening>, ServiceError> {
        if !self.doors.contains_key(name) {
            return Ok(None);
        }
        match self.openings.get(name) {
            Some(opening) => Ok(Some(opening.clone())),
            None => refused("the gateway opened no door for the box"),
        }
    }

    /// Gives the gateway all doors, as they are now.
    fn serving(&self) -> Serving {
        let gateway = self.config.gateway.clone();
        let doors: Vec<Door> = self.doors.values().cloned().collect();
        Box::pin(async move {
            let mut events = Vec::new();
            let Some(gateway) = gateway else {
                return (Ok(BTreeMap::new()), events);
            };
            let served = gateway
                .serve(&doors, &mut |event| {
                    events.push(format!("sluice: {event:?}"))
                })
                .await;
            (served.map_err(|error| error.to_string()), events)
        })
    }

    fn served(&mut self, (served, events): Served) -> Result<(), String> {
        self.tells.extend(events.into_iter().map(Tell::Problem));
        self.openings = served?;
        Ok(())
    }

    async fn serve_doors(&mut self) -> Result<(), String> {
        let served = self.serving().await;
        self.served(served)
    }

    /// Gives the boxes that a launcher before this one started their doors, all at once, so that a
    /// gateway that still runs cuts none of them off. Without a box it lets that gateway end.
    pub(crate) async fn take_up_doors(&mut self, boxes: &BTreeMap<String, core::Box>) {
        for (name, b) in boxes.iter().filter(|(_, b)| !b.hosts.is_empty()) {
            match new_door(name, b, &self.config.secrets) {
                Ok(door) => {
                    self.doors.insert(name.clone(), door);
                }
                Err(error) => {
                    self.problem(format!(
                        "the box {name} that runs has lost its door: {error}"
                    ));
                }
            }
        }
        let lost = if self.config.gateway.is_none() && !self.doors.is_empty() {
            Some("this launcher has no gateway".to_owned())
        } else {
            self.serve_doors().await.err()
        };
        if let Some(why) = lost {
            self.problem(format!("the boxes that run have lost their doors: {why}"));
        }
    }

    /// Ends the work of the launcher. What runs goes on, and keeps what it has; the gateway ends when
    /// nothing runs that needs it.
    pub async fn close(mut self) -> Result<(), ServiceError> {
        let busy = !self.plugins.is_empty() || !self.running_boxes()?.is_empty();
        if busy {
            return Ok(());
        }
        self.doors.clear();
        match self.serve_doors().await {
            Ok(()) => Ok(()),
            Err(error) => refused(format!("the gateway: {error}")),
        }
    }

    /// The log of a plugin, to write at its end.
    pub(crate) fn open_log(&self, plugin: &str) -> Result<File, ServiceError> {
        OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(self.layout.logs().join(format!("{plugin}.log")))
            .map_err(io_for("open the log of the plugin"))
    }

    /// The beginnings of keys that are being erased.
    pub(crate) fn being_erased(&self) -> BTreeSet<&str> {
        self.erasing.iter().map(Erasing::prefix).collect()
    }
}

fn make_folder(folder: &std::path::Path) -> Result<(), ServiceError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(folder)
        .map_err(io_for("make a folder of the launcher"))
}

fn take_lock(layout: &Layout) -> Result<File, ServiceError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(layout.lock())
        .map_err(io_for("open the lock of the body"))?;
    let until = Instant::now() + waits::LOCK_WITHIN;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(TryLockError::WouldBlock) => {
                let folder = layout.body().display();
                return refused(format!("another launcher runs for {folder}"));
            }
            Err(TryLockError::Error(error)) => {
                return Err(io_for("lock the body")(error));
            }
        }
    }
}

/// Why a command is not opened or asked about with this name.
pub(crate) fn box_name(name: Option<&wire::BoxName>) -> Result<BoxName, ServiceError> {
    let (key, sending) = name.map_or(("", 0), |n| (n.repeat_key.as_str(), n.sending));
    Ok(BoxName::new(key, sending)?)
}
