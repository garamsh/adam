//! The table of the sluice that runs, and the watch over it.

use std::collections::BTreeMap;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
use std::path::PathBuf;

use sha2::{Digest as _, Sha256};
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::api::{Binding, Client, Health, SealedSecret, SecretRef, Table, Workspace};
use crate::process::{self, Process};
use crate::{
    ASK_EVERY, CHANGE_WITHIN, Config, Door, EVERY, Event, Fields, HEALTH_WITHIN, ID_LENGTH,
    MAX_LOG, MAX_PAUSE, MAX_SOCKET_PATH, OLDEST, Opening, RELEASE, SEEN_ENDED_WITHIN, SOCKET,
    SealError, SluiceError, VALUE_LABEL, check_value, io_at, seal,
};

#[derive(Debug, Default)]
struct State {
    /// That of the sluice that runs, `None` for none.
    instance: Option<String>,
    /// `None` also for one that a launcher before this one started.
    process: Option<Process>,
    /// Those of its table.
    doors: Vec<Door>,
}

/// A sluice that runs while a box has a door. Dropping it leaves the sluice to the boxes that go on;
/// the next one takes it up.
#[derive(Debug)]
pub struct Gateway {
    config: Config,
    client: Client,
    /// Held for each change of the process and of its table.
    state: Mutex<State>,
}

impl Gateway {
    /// Makes nothing. The folder is made and a sluice started with the first door.
    ///
    /// # Errors
    ///
    /// When the folder's path is too long for sockets in it.
    pub fn new(config: Config) -> Result<Self, SluiceError> {
        let longest = config.folder.join("boxes").join("0".repeat(ID_LENGTH));
        let bytes = longest.join(SOCKET).as_os_str().as_bytes().len();
        if bytes > MAX_SOCKET_PATH {
            return Err(SluiceError::TooLong {
                folder: config.folder,
                bytes,
            });
        }
        let client = Client {
            socket: config.folder.join("control.sock"),
        };
        Ok(Self {
            config,
            client,
            state: Mutex::default(),
        })
    }

    /// Writes the whole table: these doors and no other, each with an [`Opening`] by its box's name.
    /// A door that was there stays open when it is in the new table. Without a door the sluice ends.
    /// `report` hears what the caller's log should have.
    ///
    /// # Errors
    ///
    /// When no sluice can be started or it does not take the table.
    pub async fn serve(
        &self,
        doors: &[Door],
        report: &mut dyn FnMut(Event),
    ) -> Result<BTreeMap<String, Opening>, SluiceError> {
        let mut state = self.state.lock().await;
        if doors.is_empty() {
            self.end(&mut state).await?;
            return Ok(BTreeMap::new());
        }
        // Not the folder above it, since a body is made by whoever asks for one.
        for folder in [
            self.config.folder.clone(),
            self.config.folder.join("keys"),
            self.boxes(),
        ] {
            make_folder(&folder)?;
        }
        let deadline = Instant::now() + CHANGE_WITHIN;
        self.reach(&mut state, deadline, report).await?;
        let mut set = within(deadline, self.set(&state, doors)).await;
        if matches!(set, Err(SluiceError::Refused { status: 409, .. })) {
            // Another sluice took its place since.
            self.start(&mut state, deadline, report).await?;
            set = within(deadline, self.set(&state, doors)).await;
        }
        set?;
        state.doors = doors.to_vec();
        let mut openings = BTreeMap::new();
        let mut used = Vec::new();
        for door in doors {
            let id = id_of(door);
            let ca = if door.secrets.is_empty() {
                Vec::new()
            } else {
                within(deadline, self.client.authority(&id))
                    .await?
                    .into_bytes()
            };
            let opening = Opening {
                folder: self.boxes().join(&id),
                socket: SOCKET,
                ca,
            };
            openings.insert(door.box_name.clone(), opening);
            used.push(id);
        }
        self.drop_folders(&used)?;
        Ok(openings)
    }

    /// Starts sluice again when it ended or hangs, and gives it its table when it has none, until
    /// `stop` is over. The first try is at once, and each one after it waits longer until one stays.
    pub async fn watch(&self, stop: impl Future<Output = ()>, report: &mut dyn FnMut(Event)) {
        let every = self.config.every.unwrap_or(EVERY);
        let mut pause = every;
        tokio::pin!(stop);
        loop {
            let ending = self
                .state
                .lock()
                .await
                .process
                .as_ref()
                .map(|process| process.ending.clone());
            let ended = async {
                match &ending {
                    Some(ending) => process::ended(ending).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = &mut stop => return,
                () = ended => {}
                () = sleep(every) => {}
            }
            match self.mend(report).await {
                Ok(false) => {
                    pause = every;
                    continue;
                }
                Ok(true) => {}
                Err(error) => report(Event::NoWay {
                    error,
                    next_try: pause,
                }),
            }
            tokio::select! {
                () = &mut stop => return,
                () = sleep(pause) => {}
            }
            pause = MAX_PAUSE.min(pause * 2);
        }
    }

    /// Whether there was something to do.
    async fn mend(&self, report: &mut dyn FnMut(Event)) -> Result<bool, SluiceError> {
        let mut state = self.state.lock().await;
        let deadline = Instant::now() + CHANGE_WITHIN;
        let mut why = "it does not answer".to_owned();
        let gone = self.take_end(&mut state, &mut why);
        if state.doors.is_empty() {
            if gone {
                report(Event::GoneUnneeded(why));
            }
            return Ok(false);
        }
        let health = self.health().await;
        let ours = health
            .as_ref()
            .is_ok_and(|health| Some(&health.instance) == state.instance.as_ref());
        if ours && health.as_ref().is_ok_and(|health| health.table) {
            return Ok(false);
        }
        if !ours {
            // Its sockets close before it has ended, and a new one in its place would lose how it did.
            let ending = state.process.as_ref().map(|process| process.ending.clone());
            if !gone
                && let Some(ending) = ending
                && timeout(SEEN_ENDED_WITHIN, process::ended(&ending))
                    .await
                    .is_ok()
            {
                self.take_end(&mut state, &mut why);
            }
            report(Event::StartedAgain(why));
            self.start(&mut state, deadline, report).await?;
        }
        let doors = state.doors.clone();
        within(deadline, self.set(&state, &doors)).await?;
        Ok(true)
    }

    /// Forgets the sluice that this launcher started, once it has ended, and says how it did.
    fn take_end(&self, state: &mut State, why: &mut String) -> bool {
        let Some(status) = state.process.as_mut().and_then(Process::ended) else {
            return false;
        };
        *why = format!(
            "it ended ({status}), and its log with: {}",
            last_line(&self.said(0))
        );
        state.process = None;
        state.instance = None;
        true
    }

    async fn health(&self) -> Result<Health, SluiceError> {
        timeout(HEALTH_WITHIN, self.client.health())
            .await
            .unwrap_or_else(|_| Err(SluiceError::Unanswered("no answer in time".to_owned())))
    }

    /// Makes sure that a sluice of this release runs.
    async fn reach(
        &self,
        state: &mut State,
        deadline: Instant,
        report: &mut dyn FnMut(Event),
    ) -> Result<(), SluiceError> {
        if let Ok(health) = self.health().await {
            if state.instance.is_none() && health.version == RELEASE {
                // That of the launcher before this one, with the connections of the boxes that run.
                state.instance = Some(health.instance.clone());
            }
            if state.instance.as_ref() == Some(&health.instance) {
                return Ok(());
            }
        }
        self.start(state, deadline, report).await
    }

    /// Starts a sluice in the place of whichever runs.
    async fn start(
        &self,
        state: &mut State,
        deadline: Instant,
        report: &mut dyn FnMut(Event),
    ) -> Result<(), SluiceError> {
        let log = self.config.folder.join("log");
        let length = fs::metadata(&log).map_or(0, |found| found.len());
        let anew = length > MAX_LOG;
        let began = if anew { 0 } else { length };
        // Not a pipe, which would break with the end of the launcher. It is written at its end
        // alone, since a sluice that still runs may write in it too.
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&log)
            .map_err(io_at("the log of sluice"))?;
        if anew {
            log.set_len(0).map_err(io_at("the log of sluice"))?;
        }
        let mut random = [0_u8; 16];
        rustix::rand::getrandom(&mut random, rustix::rand::GetRandomFlags::empty())
            .map_err(|error| io_at("a random name")(error.into()))?;
        let instance = hex(&random);
        let replaced = state.process.take();
        state.instance = None;
        let process = Process::start(&self.config.program, &self.config.folder, &instance, log)
            .map_err(io_at("start sluice"));
        let started = match process {
            Ok(process) => {
                // Held by the state from the start, so that it is not lost when a caller gives up.
                state.process = Some(process);
                self.come_up(state, &instance, began, deadline, report)
                    .await
            }
            Err(error) => Err(error),
        };
        if started.is_ok() {
            state.instance = Some(instance);
        } else if let Some(failed) = state.process.take() {
            // The next one waits for the folder until this one is gone.
            failed.stop().await?;
        }
        if let Some(replaced) = replaced {
            replaced.stop().await?;
        }
        started
    }

    async fn come_up(
        &self,
        state: &mut State,
        instance: &str,
        began: u64,
        deadline: Instant,
        report: &mut dyn FnMut(Event),
    ) -> Result<(), SluiceError> {
        loop {
            if let Ok(health) = self.health().await
                && health.instance == instance
            {
                return self.check_release(&health.version, report);
            }
            if let Some(status) = state.process.as_mut().and_then(Process::ended) {
                let said = self.said(began);
                if said.contains("flag provided but not defined") {
                    return Err(SluiceError::TooOld {
                        program: self.config.program.clone(),
                        found: format!("a sluice that says {:?}", first_line(&said)),
                    });
                }
                return Err(SluiceError::Ended {
                    status: status.to_string(),
                    said: last_line(&said).to_owned(),
                });
            }
            if Instant::now() >= deadline {
                return Err(SluiceError::NotUp);
            }
            sleep(ASK_EVERY).await;
        }
    }

    /// Refuses a sluice that is too old. One that is no release says nothing of itself, and knew all
    /// that it was started with.
    fn check_release(
        &self,
        version: &str,
        report: &mut dyn FnMut(Event),
    ) -> Result<(), SluiceError> {
        let Some(found) = release(version) else {
            report(Event::UnknownRelease(version.to_owned()));
            return Ok(());
        };
        if release(OLDEST).is_some_and(|oldest| found < oldest) {
            return Err(SluiceError::TooOld {
                program: self.config.program.clone(),
                found: format!("sluice {version}"),
            });
        }
        Ok(())
    }

    /// Writes the table of the sluice that runs.
    async fn set(&self, state: &State, doors: &[Door]) -> Result<(), SluiceError> {
        let keys = self.client.keys().await?;
        let key = keys.first().ok_or(SluiceError::NoKey)?;
        let public = key.public()?;
        let mut table = Table {
            instance: state.instance.clone().unwrap_or_default(),
            forbidden: [],
            workspaces: Vec::new(),
            secrets: Vec::new(),
        };
        for door in doors {
            let id = id_of(door);
            let folder = self.boxes().join(&id);
            make_folder(&folder)?;
            let mut workspace = Workspace {
                id: id.clone(),
                socket: folder.join(SOCKET),
                hosts: door.hosts.clone(),
                internal: door.private_hosts.clone(),
                bindings: Vec::new(),
            };
            for (number, secret) in door.secrets.iter().enumerate() {
                // Two boxes may have one secret for other hosts, so each has its own.
                let named = SecretRef {
                    caller: id.clone(),
                    name: format!("secret-{number}"),
                };
                let fields = Fields {
                    caller: named.caller.clone(),
                    name: named.name.clone(),
                    hosts: secret.hosts.clone(),
                    ..Fields::default()
                };
                let sealed = check_value(secret.value.bytes())
                    .and_then(|()| fields.info(VALUE_LABEL).map_err(SealError::from))
                    .and_then(|info| seal(&public, &info, secret.value.bytes()))
                    .map_err(|error| SluiceError::Secret {
                        name: secret.name.clone(),
                        error,
                    })?;
                table.secrets.push(SealedSecret {
                    named: named.clone(),
                    hosts: secret.hosts.clone(),
                    sealed,
                    key_id: key.id.clone(),
                });
                workspace.bindings.push(Binding {
                    placeholder: secret.placeholder.clone(),
                    secret: named,
                });
            }
            table.workspaces.push(workspace);
        }
        self.client.set_table(&table).await
    }

    /// Ends the sluice that runs, also one of the launcher before this one.
    async fn end(&self, state: &mut State) -> Result<(), SluiceError> {
        state.instance = None;
        state.doors = Vec::new();
        process::end_listener(&self.client.socket).await?;
        if let Some(process) = state.process.take() {
            process.stop().await?;
        }
        self.drop_folders(&[])
    }

    /// Deletes the folders of the boxes that the table does not have any more.
    fn drop_folders(&self, used: &[String]) -> Result<(), SluiceError> {
        let what = "the folders of the boxes";
        let entries = match fs::read_dir(self.boxes()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_at(what)(error)),
        };
        for entry in entries {
            let entry = entry.map_err(io_at(what))?;
            if !used.iter().any(|id| entry.file_name() == id.as_str()) {
                let removed = if entry.file_type().map_err(io_at(what))?.is_dir() {
                    fs::remove_dir_all(entry.path())
                } else {
                    fs::remove_file(entry.path())
                };
                removed.map_err(io_at(what))?;
            }
        }
        Ok(())
    }

    fn boxes(&self) -> PathBuf {
        self.config.folder.join("boxes")
    }

    /// What is in the log from a place on.
    fn said(&self, from: u64) -> String {
        match fs::read(self.config.folder.join("log")) {
            Ok(content) => {
                let from = usize::try_from(from).unwrap_or(content.len());
                let rest = content.get(from.min(content.len())..).unwrap_or_default();
                String::from_utf8_lossy(rest).trim().to_owned()
            }
            Err(error) => error.to_string(),
        }
    }
}

async fn within<T>(
    deadline: Instant,
    work: impl Future<Output = Result<T, SluiceError>>,
) -> Result<T, SluiceError> {
    timeout_at(deadline, work)
        .await
        .unwrap_or_else(|_| Err(SluiceError::Unanswered("no answer in time".to_owned())))
}

fn make_folder(folder: &std::path::Path) -> Result<(), SluiceError> {
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != ErrorKind::AlreadyExists => {
            Err(io_at(folder.display().to_string())(error))
        }
        _ => Ok(()),
    }
}

/// A release's tag as a version, `None` when it is none.
fn release(tag: &str) -> Option<semver::Version> {
    semver::Version::parse(tag.strip_prefix('v')?).ok()
}

/// Names a box in the table. It is another one when the hosts change, since sluice makes the CA of a
/// box for the hosts it had first, and the same for the next launcher, since the box holds the folder.
fn id_of(door: &Door) -> String {
    let mut sum = Sha256::new();
    let secrets = door.secrets.iter().map(|secret| &secret.hosts);
    // Each part with its length, so that no two doors are the same bytes.
    for list in [std::slice::from_ref(&door.box_name), &door.hosts]
        .into_iter()
        .chain(secrets.map(Vec::as_slice))
    {
        sum.update(list.len().to_le_bytes());
        for part in list {
            sum.update(part.len().to_le_bytes());
            sum.update(part.as_bytes());
        }
    }
    hex(&sum.finalize()).chars().take(ID_LENGTH).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

fn last_line(text: &str) -> &str {
    text.lines().next_back().unwrap_or_default()
}
