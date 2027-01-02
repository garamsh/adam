//! The boxes of commands: opened, looked at, signalled, forgotten and erased.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::num::NonZeroU64;
use std::os::fd::AsFd as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::time::{Duration, Instant, SystemTime};

use adam_box::{Cause, Output, Record, Spec, State, Status, stop};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;

use crate::disk::failed;
use crate::plugins::process_end;
use crate::service::{COMMANDS_DOOR, box_name, io_for, refused, waits};
use crate::{
    BoxName, CommandError, Given, Happened, OUTPUTS, Reach, Secret, Service, ServiceError, Tell,
    command,
};

/// A deletion of all boxes of a conversation that waits for their processes to be gone.
pub(crate) struct Erasing {
    prefix: String,
    waiting: Vec<BoxName>,
    until: Instant,
}

impl Erasing {
    pub(crate) fn prefix(&self) -> &str {
        &self.prefix
    }

    pub(crate) fn deadline(&self) -> Instant {
        self.until
    }
}

/// What a box of commands may do, as its environment follows from it.
fn environment(
    rules: &core::Box,
    own: impl IntoIterator<Item = (String, String)>,
) -> Result<Vec<String>, ServiceError> {
    let secrets: Vec<Secret<'_>> = rules
        .secrets
        .iter()
        .map(|s| Secret {
            name: &s.name,
            placeholder: &s.placeholder,
            sent: !s.hosts.is_empty(),
        })
        .collect();
    let reach = Reach {
        hosts: !rules.hosts.is_empty(),
        secrets: &secrets,
    };
    let own: BTreeMap<String, String> = own.into_iter().collect();
    command(reach, &own).or_else(|error| refused(error.to_string()))
}

fn cause(cause: Cause) -> wire::NotStartedCause {
    match cause {
        Cause::Other => wire::NotStartedCause::Unspecified,
        Cause::Asked => wire::NotStartedCause::Asked,
        Cause::Cancelled => wire::NotStartedCause::Cancelled,
        Cause::Expired => wire::NotStartedCause::Expired,
        Cause::Folder => wire::NotStartedCause::Folder,
        Cause::NoRoom => wire::NotStartedCause::NoRoom,
    }
}

fn output_path(name: &BoxName) -> String {
    format!("{}/{OUTPUTS}/{}", adam_box::RUN_FOLDER, name.output())
}

/// A box that never starts.
fn never(cause: Cause, reason: &str) -> State {
    State {
        status: Status::NotStarted {
            cause,
            reason: reason.to_owned(),
        },
        why: String::new(),
    }
}

const ERASED: &str = "its conversation was forgotten";
const ASKED: &str = "it was asked about before it started";

impl Service {
    fn box_state(&self, name: &BoxName, state: &State) -> wire::BoxState {
        use wire::box_state::State as Wire;
        let mut out = wire::BoxState {
            name: Some(wire::BoxName {
                repeat_key: name.key().to_owned(),
                sending: name.sending(),
            }),
            why: state.why.clone(),
            ..wire::BoxState::default()
        };
        out.state = Some(match &state.status {
            Status::Waiting => Wire::Waiting(wire::BoxWaiting {}),
            Status::Running => Wire::Running(wire::BoxRunning {}),
            Status::Ended { dropped, .. } => {
                out.dropped_bytes = *dropped;
                Wire::Ended(process_end(state))
            }
            Status::NotStarted { cause: why, reason } => {
                out.state = Some(Wire::NotStarted(wire::BoxNotStarted {
                    cause: cause(*why).into(),
                    reason: reason.clone(),
                }));
                return out;
            }
        });
        out.output_path = output_path(name);
        out.output_bytes = self.output_size(name);
        out
    }

    fn output_size(&self, name: &BoxName) -> u64 {
        fs::metadata(self.layout.outputs().join(name.output())).map_or(0, |found| found.len())
    }

    /// Takes the name of a box, starts it and returns where its output goes.
    /// [`CommandError::Exists`]: the name was used. Any other error: it was not, and nothing starts.
    /// What goes wrong once the name is taken is the end of the box.
    pub fn open_box(&mut self, open: &wire::OpenBox) -> Result<String, ServiceError> {
        let name = box_name(open.name.as_ref())?;
        let (rules, given) = self.commands_given()?;
        let given = given.share().map_err(io_for("lock what the box gets"))?;
        if open.command.first().is_none_or(String::is_empty) {
            return refused("no program is named");
        }
        let folder = match (open.folder.as_str(), rules.folders.first()) {
            ("", Some(first)) => first.target.clone(),
            (folder, _) => folder.to_owned(),
        };
        if !folder.starts_with('/') {
            return refused(format!("{folder}: not an absolute path"));
        }
        let environment = environment(&rules, open.environment.clone())?;
        let Some(within) = open.start_within else {
            return refused("it is not said until when the command may start");
        };
        // A time that is over already is one that ends at once.
        let within = Duration::new(
            u64::try_from(within.seconds).unwrap_or(0),
            u32::try_from(within.nanos).unwrap_or(0),
        )
        .max(Duration::from_nanos(1));
        if self.commands.is_forgotten(name.key()) || self.commands.is_erased(name.key()) {
            return Err(CommandError::Exists.into());
        }
        let erasing = self.being_erased();
        if erasing.iter().any(|prefix| name.key().starts_with(*prefix)) {
            return refused("its conversation is being erased");
        }
        // Before the limits, since those say that the name was not used.
        if self.commands.record(&name).path().exists() {
            return Err(CommandError::Exists.into());
        }
        self.check_room()?;
        stop::at("box-name.before");
        let record = self.commands.take(&name)?;
        stop::at("box-name.after");
        let spec = Spec {
            command: open.command.clone(),
            environment,
            directory: folder,
            start_within: Some(within),
            max_memory: NonZeroU64::new(rules.max_memory_bytes),
            cpu_weight: (rules.cpu_weight != 0).then_some(rules.cpu_weight),
            ..Spec::default()
        };
        match self.start_box(&name, &record, &rules, &given, spec, open.max_output_bytes) {
            Ok(()) => stop::at("box-process.after"),
            Err(error) => self.settled(&name, &record, Cause::NoRoom, &error.to_string()),
        }
        Ok(output_path(&name))
    }

    /// Refuses a new box when too many run or too much output is kept.
    fn check_room(&mut self) -> Result<(), ServiceError> {
        let run = self.running_boxes()?.len();
        if run >= self.config.max_boxes {
            return refused(format!(
                "{run} commands run already, and no more may at the same time"
            ));
        }
        let (all, _) = self.commands.all()?;
        let kept: u64 = all.iter().map(|name| self.output_size(name)).sum();
        let most = self.config.max_output;
        if kept >= most {
            return refused(format!(
                "the outputs of the commands that are not forgotten have {kept} bytes, and no \
                 command starts from {most} on"
            ));
        }
        Ok(())
    }

    /// The boxes of commands that may have processes. One that cannot be read now is no reason to
    /// refuse others.
    pub(crate) fn running_boxes(&self) -> Result<Vec<BoxName>, ServiceError> {
        let (mut all, _) = self.commands.all()?;
        all.retain(|name| {
            self.commands
                .record(name)
                .state()
                .is_ok_and(|state| matches!(state.status, Status::Waiting | Status::Running))
        });
        Ok(all)
    }

    /// Puts a box of commands together around what `spec` already says of it.
    fn start_box(
        &mut self,
        name: &BoxName,
        record: &Record,
        rules: &core::Box,
        given: &std::os::fd::OwnedFd,
        spec: Spec<'_>,
        most_output: u64,
    ) -> Result<(), ServiceError> {
        let opening = self.opening(COMMANDS_DOOR)?;
        let mounts = self.with_parts(|parts| parts.command(rules, opening.as_ref()))?;
        self.commands_given()
            .and_then(|(_, what)| Ok(Given::check(what, mounts.sources())?))?;
        let null = fs::File::open("/dev/null").map_err(io_for("open /dev/null"))?;
        stop::at("output-file.before");
        let path = self.layout.outputs().join(name.output());
        let output = OpenOptions::new()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .map_err(failed("make", &path))?;
        stop::at("output-file.after");
        // `spec` borrows for longer than what is opened here lives, so it is written out anew.
        let spec = Spec {
            mounts: mounts.list(),
            held: vec![given.as_fd()],
            gateway: opening
                .as_ref()
                .map(|o| format!("{}/gateway/{}", adam_box::RUN_FOLDER, o.socket)),
            inherit: vec![null.as_fd()],
            output: Some(Output {
                file: output.as_fd(),
                most: most_output,
            }),
            command: spec.command,
            environment: spec.environment,
            directory: spec.directory,
            start_within: spec.start_within,
            max_memory: spec.max_memory,
            cpu_weight: spec.cpu_weight,
        };
        let (changed, gone) = (self.happened.clone(), self.happened.clone());
        let (of, over) = (name.clone(), name.clone());
        self.config.maker.start(
            record,
            &spec,
            // Nobody listens once the launcher ends.
            move || drop(changed.send(Happened::BoxChanged(of.clone()))),
            move |_| drop(gone.send(Happened::BoxGone(over))),
        )?;
        Ok(())
    }

    pub(crate) fn box_changed(&mut self, name: &BoxName) {
        if self.commands.is_erased(name.key()) || self.commands.is_forgotten(name.key()) {
            return;
        }
        match self.commands.record(name).state() {
            // Its end is told by the one that waits for it.
            Ok(state) if state.status == Status::Running => {
                let told = self.box_state(name, &state);
                self.tells.push(Tell::Box(told));
            }
            Ok(_) => {}
            Err(error) => {
                self.problem(format!("{} cannot be looked at: {error}", name.output()));
            }
        }
    }

    pub(crate) fn box_gone(&mut self, name: &BoxName) {
        let record = self.commands.record(name);
        // Without a mark its supervisor did not come up.
        let reason = format!("its box did not come up: {}", record.notes());
        self.settled(name, &record, Cause::Other, &reason);
    }

    /// Tells the last state of a box, and makes sure that it is one.
    fn settled(&mut self, name: &BoxName, record: &Record, why: Cause, reason: &str) {
        // Nobody waits for the end of one whose folder goes or is gone.
        if self.commands.is_erased(name.key()) || self.commands.is_forgotten(name.key()) {
            return;
        }
        match record.settle(why, reason) {
            Ok(state) => {
                let told = self.box_state(name, &state);
                self.tells.push(Tell::Box(told));
            }
            Err(error) => {
                self.problem(format!("the end of {} is not kept: {error}", name.output()));
            }
        }
    }

    /// Settles what became of a box and returns it.
    pub fn look_at_box(
        &mut self,
        name: Option<&wire::BoxName>,
    ) -> Result<wire::BoxState, ServiceError> {
        self.settle(&box_name(name)?, Cause::Asked, ASKED)
    }

    /// Takes the name of a box if it is free, and the start mark if it is free. Of a forgotten action
    /// it tells what was kept, and takes nothing.
    fn settle(
        &mut self,
        name: &BoxName,
        why: Cause,
        reason: &str,
    ) -> Result<wire::BoxState, ServiceError> {
        if self.commands.is_erased(name.key()) {
            return Ok(self.box_state(name, &never(why, ERASED)));
        }
        if let Some(state) = self.forgotten(name, why, reason)? {
            return Ok(state);
        }
        stop::at("settled-name.before");
        let taken = self.commands.take(name);
        stop::at("settled-name.after");
        match taken {
            Ok(_) | Err(CommandError::Exists) => {}
            Err(error) => return Err(error.into()),
        }
        let state = self.commands.record(name).settle(why, reason)?;
        Ok(self.box_state(name, &state))
    }

    /// What was kept of a sending of a forgotten action, `None` for an action that was not forgotten.
    /// A sending that never was one did not start and never will, since the name of the action is
    /// refused.
    fn forgotten(
        &self,
        name: &BoxName,
        why: Cause,
        reason: &str,
    ) -> Result<Option<wire::BoxState>, ServiceError> {
        if !self.commands.is_forgotten(name.key()) {
            return Ok(None);
        }
        let state = self.commands.forgotten_state(name)?;
        let state = state.unwrap_or_else(|| never(why, reason));
        Ok(Some(self.box_state(name, &state)))
    }

    /// Signals a box and returns what is known of it then.
    pub fn signal_box(&mut self, signal: &wire::SignalBox) -> Result<wire::BoxState, ServiceError> {
        let name = box_name(signal.name.as_ref())?;
        let number = signal.signal;
        if !(1..=64).contains(&number) {
            return refused(format!("{} is not a signal", signal.signal));
        }
        let record = self.commands.record(&name);
        if !signal.why.is_empty() {
            let reason = format!("it was stopped before it started: {}", signal.why);
            let state = self.settle(&name, Cause::Cancelled, &reason)?;
            if matches!(state.state, Some(wire::box_state::State::NotStarted(_))) {
                return Ok(state);
            }
        } else if !record.path().exists() {
            return self.settle(&name, Cause::Asked, ASKED);
        }
        // Of a forgotten action there is nothing left to signal.
        if let Some(state) = self.forgotten(&name, Cause::Asked, ASKED)? {
            return Ok(state);
        }
        let state = record.state()?;
        if state.status != Status::Running {
            return Ok(self.box_state(&name, &state));
        }
        let kill_after = Duration::from_millis(signal.kill_after_ms.into());
        record.signal(number, kill_after, &signal.why)?;
        if !kill_after.is_zero() {
            let at = Instant::now() + kill_after + waits::LATE_KILL;
            self.kills.push((at, record.clone()));
        }
        let state = record.state()?;
        Ok(self.box_state(&name, &state))
    }

    /// Lets what is kept of all sendings of an action go.
    pub fn forget_box(&mut self, key: &str) -> Result<(), ServiceError> {
        Ok(self.commands.forget(key, SystemTime::now())?)
    }

    /// Keeps the core's mark of the memory of commands.
    pub fn keep_mark(&mut self, mark: u64) -> Result<(), ServiceError> {
        Ok(self.commands.keep_mark(mark)?)
    }

    /// Ends every box whose key begins with this and deletes all that is kept of each. That it is done
    /// is said by a [`Tell::Erased`]. No box of the conversation opens meanwhile, and none later
    /// unless `names_stay_free`.
    pub fn erase_boxes(&mut self, prefix: &str, names_stay_free: bool) -> Result<(), ServiceError> {
        let boxes = match names_stay_free {
            true => self.commands.under(prefix)?,
            false => self.commands.mark_erased(prefix)?,
        };
        for name in &boxes {
            let record = self.commands.record(name);
            // One whose making a crash cut short never had a process.
            record.repair()?;
            record.settle(Cause::Cancelled, ERASED)?;
            record.kill()?;
            let (sender, of) = (self.happened.clone(), name.clone());
            std::thread::Builder::new()
                .name("box".to_owned())
                .spawn(move || {
                    let gone = record.follow(|| {}).map_err(|error| error.to_string());
                    let _ = sender.send(Happened::Erased(of, gone));
                })
                .map_err(io_for("watch a box"))?;
        }
        if self.being_erased().contains(prefix) {
            // The one answer answers both.
            return Ok(());
        }
        self.erasing.push(Erasing {
            prefix: prefix.to_owned(),
            waiting: boxes,
            until: Instant::now() + waits::ENDS_WITHIN,
        });
        self.finish_erasing();
        Ok(())
    }

    pub(crate) fn box_erased(&mut self, name: &BoxName, gone: Result<(), String>) {
        match gone {
            Ok(()) => {
                for erasing in &mut self.erasing {
                    erasing.waiting.retain(|waiting| waiting != name);
                }
                self.finish_erasing();
            }
            Err(error) => {
                let (failed, kept) = std::mem::take(&mut self.erasing)
                    .into_iter()
                    .partition(|e: &Erasing| e.waiting.contains(name));
                self.erasing = kept;
                let why = format!("the box {}: {error}", name.output());
                self.tell_erased(failed, &Err(why));
            }
        }
    }

    fn tell_erased(&mut self, erasing: Vec<Erasing>, result: &Result<(), String>) {
        self.tells.extend(
            erasing
                .into_iter()
                .map(|e| Tell::Erased(e.prefix, result.clone())),
        );
    }

    /// Deletes what is left of the conversations whose boxes are all gone.
    fn finish_erasing(&mut self) {
        let (over, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.erasing)
            .into_iter()
            .partition(|e| e.waiting.is_empty());
        self.erasing = kept;
        for erasing in over {
            let result = self
                .commands
                .erase(&erasing.prefix)
                .map_err(|error| error.to_string());
            self.tells.push(Tell::Erased(erasing.prefix, result));
        }
    }

    pub(crate) fn late_erasing(&mut self, now: Instant) {
        let (late, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.erasing)
            .into_iter()
            .partition(|e| e.until <= now);
        self.erasing = kept;
        for erasing in late {
            let names: Vec<String> = erasing.waiting.iter().map(BoxName::output).collect();
            let why = format!("killed and not ended: {}", names.join(", "));
            self.tells.push(Tell::Erased(erasing.prefix, Err(why)));
        }
    }

    /// Every box that is not forgotten.
    pub fn boxes(&mut self) -> Result<Vec<wire::BoxState>, ServiceError> {
        let (all, unread) = self.commands.all()?;
        for error in unread {
            self.problem(error.to_string());
        }
        all.iter()
            .map(|name| {
                let state = self.commands.record(name).state()?;
                Ok(self.box_state(name, &state))
            })
            .collect()
    }

    /// Finds the commands of the launcher before this one, and follows those that may still run.
    pub(crate) fn take_up_boxes(&mut self) -> Result<(), ServiceError> {
        self.commands
            .drop_forgotten(SystemTime::now(), self.config.kept_for)?;
        let (all, unread) = self.commands.all()?;
        for error in unread {
            self.problem(error.to_string());
        }
        for name in all {
            let record = self.commands.record(&name);
            let state = record.repair().and_then(|()| record.state());
            match state {
                Ok(state) if matches!(state.status, Status::Waiting | Status::Running) => {}
                Ok(_) => continue,
                Err(error) => {
                    self.problem(format!("{} cannot be taken up: {error}", name.output()));
                    continue;
                }
            }
            let sender = self.happened.clone();
            std::thread::Builder::new()
                .name("box".to_owned())
                .spawn(move || {
                    let changed = || drop(sender.send(Happened::BoxChanged(name.clone())));
                    // A box that cannot be watched is taken to run: nothing is said of it.
                    if record.follow(changed).is_ok() {
                        let _ = sender.send(Happened::BoxGone(name.clone()));
                    }
                })
                .map_err(io_for("watch a box"))?;
        }
        Ok(())
    }
}
