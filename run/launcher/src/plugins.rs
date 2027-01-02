//! The plugins: a start, an end, and those that a launcher before this one started.

use std::fs;
use std::io;
use std::os::fd::{AsFd as _, OwnedFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use adam_box::{Cause, End, Record, Spec, State, Status, stop};
use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2 as wire;
use nix::sys::signal::Signal;
use prost::Message as _;

use crate::disk::{failed, write_whole};
use crate::parts::gateway_target;
use crate::service::{COMMANDS_DOOR, Change, Served, Serving, io_for, refused, waits};
use crate::{
    CA_TARGET, Given, Happened, Held, Service, ServiceError, Sockets, Source, Tell,
    box_environment, check_start, is_instance_name, is_name, key_pipe, start_information,
};

/// End the names of what the next launcher has to know of a plugin.
const START_FILE: &str = ".start";
const SOCKETS_FILE: &str = ".sockets";

/// Where a start is.
enum Phase {
    /// It is answered when its program runs, or by this time at the latest.
    Starting { until: Instant },
    /// The core was told that it runs, or a launcher before this one told it.
    Running,
}

/// A start that waits for the doors of its boxes.
pub(crate) struct Begun {
    start: wire::StartPlugin,
    sockets: Vec<OwnedFd>,
    key_lock: Option<Held>,
    change: Option<Change>,
}

/// One start of a plugin.
pub(crate) struct Plugin {
    record: Record,
    start: wire::StartPlugin,
    phase: Phase,
    /// Which file was put in for each socket of the spec.
    sockets: Sockets,
    /// What it has of the machine.
    given: Given,
    /// The core asked for the end, with this time to end in, and so gets it as an answer.
    asked: Option<Duration>,
}

impl Plugin {
    /// When something is to be done about it if nothing happens before.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        match self.phase {
            Phase::Starting { until } => Some(until),
            Phase::Running => None,
        }
    }
}

/// How a program ended, as the contract says it.
pub(crate) fn process_end(state: &State) -> core::ProcessEnd {
    use core::process_end::How;
    let how = match state.status {
        Status::Ended {
            end: End::Exited(code),
            ..
        } => How::ExitStatus(code),
        Status::Ended {
            end: End::Signalled(signal),
            ..
        } => How::Signal(signal),
        _ => How::Lost(core::Lost {}),
    };
    core::ProcessEnd { how: Some(how) }
}

fn ended(plugin: &str, instance: &str, state: Option<&State>) -> Tell {
    let end = state.map_or_else(
        || core::ProcessEnd {
            how: Some(core::process_end::How::Lost(core::Lost {})),
        },
        process_end,
    );
    Tell::Ended(wire::PluginEnded {
        plugin: plugin.to_owned(),
        instance: instance.to_owned(),
        end: Some(end),
    })
}

/// What a start names on the machine, as it leads now.
fn sources_now(start: &wire::StartPlugin) -> Vec<Source> {
    let boxes = start.r#box.iter().chain(&start.command_box);
    let folders = boxes.clone().flat_map(|b| &b.folders);
    let sockets = boxes.flat_map(|b| &b.sockets);
    folders
        .filter(|f| !f.source.is_empty())
        .map(|f| Source::now(&f.source, f.writable))
        .chain(sockets.map(|s| Source::now(&s.source, false)))
        .collect()
}

impl Service {
    fn folder_of(&self, plugin: &str) -> PathBuf {
        self.layout.plugins().join(plugin)
    }

    /// The plugin that may open boxes, and what those hold.
    pub(crate) fn connection(&self) -> Result<(&Plugin, &core::Box), ServiceError> {
        self.plugins
            .values()
            .find_map(|p| p.start.command_box.as_ref().map(|rules| (p, rules)))
            .map_or_else(|| refused("no plugin may open boxes"), Ok)
    }

    /// What the boxes of commands hold and what they are given of the machine.
    pub(crate) fn commands_given(&self) -> Result<(core::Box, &Given), ServiceError> {
        let (plugin, rules) = self.connection()?;
        Ok((rules.clone(), &plugin.given))
    }

    /// Starts a plugin. `sockets` are its ordinary and its urgent socket. That it runs is said
    /// later by a [`Tell::Started`] or [`Tell::NotStarted`]; an error says why nothing was started.
    pub async fn start_plugin(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<(), ServiceError> {
        let (begun, serving) = self.begin_start(start, sockets)?;
        let served = match serving {
            Some(serving) => Some(serving.await),
            None => None,
        };
        self.finish_start(begun, served)
    }

    /// Looks at a start and asks for the doors of its boxes. With a future, the start goes on with
    /// [`Service::finish_start`] once that is done. No other start may begin before.
    pub(crate) fn begin_start(
        &mut self,
        start: wire::StartPlugin,
        sockets: Vec<OwnedFd>,
    ) -> Result<(Begun, Option<Serving>), ServiceError> {
        let running: Vec<&wire::StartPlugin> = self.plugins.values().map(|p| &p.start).collect();
        check_start(&start, sockets.len(), &self.config.secrets, &running)?;
        let (name, instance) = (start.plugin.clone(), start.instance.clone());
        let folder = self.folder_of(&name);
        if folder.join(&instance).exists() {
            return refused(format!("{name} was started as {instance} before"));
        }
        let key_lock = if start.key.is_empty() {
            None
        } else {
            Some(self.machine.brain_with_key()?)
        };
        let own = start.r#box.clone().unwrap_or_default();
        let mut boxes = vec![(format!("plugin-{name}"), &own)];
        if let Some(rules) = &start.command_box {
            boxes.push((COMMANDS_DOOR.to_owned(), rules));
        }
        let (change, serving) = self.change_doors(&boxes)?.unzip();
        let begun = Begun {
            start,
            sockets,
            key_lock,
            change,
        };
        Ok((begun, serving))
    }

    /// Takes the doors of a start that is not to be made after all.
    pub(crate) fn call_off_start(&mut self, begun: Begun, served: Served) {
        if let Some(change) = begun.change
            && let Err(error) = self.doors_changed(change, served)
        {
            self.problem(error.to_string());
        }
    }

    pub(crate) fn finish_start(
        &mut self,
        begun: Begun,
        served: Option<Served>,
    ) -> Result<(), ServiceError> {
        let Begun {
            start,
            sockets,
            key_lock,
            change,
        } = begun;
        if let (Some(change), Some(served)) = (change, served) {
            self.doors_changed(change, served)?;
        }
        let (name, instance) = (start.plugin.clone(), start.instance.clone());
        let folder = self.folder_of(&name);
        let own = start.r#box.clone().unwrap_or_default();
        let opening = self.door_of(&format!("plugin-{name}"), &own)?;
        let mut sources = Vec::new();
        if let Some(rules) = &start.command_box {
            let commands = self
                .door_of(COMMANDS_DOOR, rules)
                .or_else(|error| refused(format!("the boxes of commands: {error}")))?;
            // Found out now, and not at the first command.
            let mounts = self
                .with_parts(|parts| parts.command(rules, commands.as_ref()))
                .or_else(|error| refused(format!("the boxes of commands: {error}")))?;
            sources.extend_from_slice(mounts.sources());
        }
        let (mounts, socket_files) =
            self.with_parts(|parts| parts.plugin(&start, opening.as_ref()))?;

        let null = fs::File::open("/dev/null").map_err(io_for("open /dev/null"))?;
        let log = self.open_log(&name)?;
        let information =
            start_information(&start, opening.as_ref().map(gateway_target).as_deref())
                .map_err(io_for("make the start information"))?;
        let key = self.config.secrets.get(&start.key).map(|k| k.as_slice());
        let key = key_pipe(key.unwrap_or_default()).map_err(io_for("hand the key over"))?;
        // What was opened above is what the box gets, so nothing changes between this look and the
        // mount.
        sources.extend_from_slice(mounts.sources());
        let given = self.machine.give(&self.body, &name, &instance, sources)?;

        // What is left of the start before goes only now, since until now this one could be refused.
        match fs::remove_dir_all(&folder) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(failed("remove", &folder)(error).into());
            }
            _ => {}
        }
        fs::create_dir(&folder).map_err(failed("make", &folder))?;
        let socket_list = serde_json::to_vec(&socket_files)
            .map_err(|error| io_for("write what a plugin was given")(error.into()))?;
        stop::at("plugin-order.before");
        write_whole(
            &folder.join(format!("{instance}{START_FILE}")),
            &start.encode_to_vec(),
        )?;
        write_whole(
            &folder.join(format!("{instance}{SOCKETS_FILE}")),
            &socket_list,
        )?;
        stop::at("plugin-order.after");
        stop::at("plugin-name.before");
        let record = Record::make(folder.join(&instance))?;
        stop::at("plugin-name.after");

        let program = start.program.clone().unwrap_or_default();
        let mut command = vec![program.path];
        command.extend(program.arguments);
        let mut inherit = vec![null.as_fd(), log.as_fd(), log.as_fd()];
        inherit.extend(sockets.iter().map(|s| s.as_fd()));
        inherit.extend([information.as_fd(), key.as_fd()]);
        let mut held = Vec::new();
        if let Some(lock) = &key_lock {
            held.push(lock.as_fd());
        }
        held.push(given.as_fd());
        let spec = Spec {
            mounts: mounts.list(),
            command,
            environment: box_environment(&own, CA_TARGET),
            directory: "/tmp".to_owned(),
            start_within: Some(waits::START_WITHIN),
            inherit,
            held,
            max_memory: std::num::NonZeroU64::new(own.max_memory_bytes),
            cpu_weight: (own.cpu_weight != 0).then_some(own.cpu_weight),
            ..Spec::default()
        };
        let (changed, gone) = (self.happened.clone(), self.happened.clone());
        let (of, one) = (name.clone(), instance.clone());
        let (gone_of, gone_one) = (name.clone(), instance.clone());
        let started = self.config.maker.start(
            &record,
            &spec,
            move || {
                // Nobody listens once the launcher ends.
                let _ = changed.send(Happened::PluginStarted(of.clone(), one.clone()));
            },
            move |_| {
                let _ = gone.send(Happened::PluginGone(gone_of, gone_one));
            },
        );
        drop(spec);
        if let Err(error) = started {
            record.settle(Cause::Other, &error.to_string())?;
            return Err(error.into());
        }
        stop::at("plugin-process.after");
        let until = Instant::now() + waits::START_WITHIN + waits::LATE_KILL;
        self.plugins.insert(
            name,
            Plugin {
                record,
                start,
                phase: Phase::Starting { until },
                sockets: socket_files,
                given,
                asked: None,
            },
        );
        Ok(())
    }

    fn current(&mut self, plugin: &str, instance: &str) -> Option<&mut Plugin> {
        self.plugins
            .get_mut(plugin)
            .filter(|p| p.start.instance == instance)
    }

    pub(crate) fn plugin_started(&mut self, plugin: &str, instance: &str) {
        let Some(p) = self.current(plugin, instance) else {
            return;
        };
        // A change that is not the start, as a refusal of the supervisor, says nothing here.
        let running = matches!(
            p.record.state(),
            Ok(State {
                status: Status::Running,
                ..
            })
        );
        if running && matches!(p.phase, Phase::Starting { .. }) {
            p.phase = Phase::Running;
            let asked = p.asked;
            self.tells.push(Tell::Started(wire::PluginStarted {
                plugin: plugin.to_owned(),
                instance: instance.to_owned(),
            }));
            // It was asked to end before it could hear that.
            if let Some(grace) = asked {
                self.signal_end(plugin, grace);
            }
        }
    }

    pub(crate) fn plugin_gone(&mut self, plugin: &str, instance: &str) {
        if self.current(plugin, instance).is_none() {
            return;
        }
        let Some(p) = self.plugins.remove(plugin) else {
            return;
        };
        let starting = matches!(p.phase, Phase::Starting { .. });
        // Of one that never ran there is no end in the record until someone writes it.
        let state = p
            .record
            .settle(Cause::Other, "its box did not come up")
            .map_err(|error| {
                self.problem(format!("the end of {plugin} cannot be read: {error}"));
            })
            .ok();
        let never = match &state {
            Some(State {
                status: Status::NotStarted { reason, .. },
                ..
            }) => Some(format!("{reason} {}", p.record.notes()).trim().to_owned()),
            _ => None,
        };
        if starting {
            self.tells.push(match &never {
                Some(reason) => Tell::NotStarted(wire::PluginNotStarted {
                    plugin: plugin.to_owned(),
                    instance: instance.to_owned(),
                    reason: reason.clone(),
                }),
                // It ran, for however short a time, and its end is told as that of any other.
                None => Tell::Started(wire::PluginStarted {
                    plugin: plugin.to_owned(),
                    instance: instance.to_owned(),
                }),
            });
        }
        if let Some(grace) = p.asked {
            let killed = state.as_ref().is_some_and(|s| {
                matches!(
                    s.status,
                    Status::Ended {
                        end: End::Signalled(9),
                        ..
                    }
                )
            });
            if killed && !grace.is_zero() {
                self.problem(format!(
                    "{plugin} did not end when it was asked to, and was killed"
                ));
            }
            self.tells.push(ended(plugin, instance, state.as_ref()));
        } else if never.is_none() {
            self.tells.push(ended(plugin, instance, state.as_ref()));
        }
        // Its lock on what it was given goes with this, and stays with what still has it.
        drop(p.given);
    }

    /// Ends a plugin. That none of its processes is left is said by a [`Tell::Ended`].
    pub fn end_plugin(&mut self, end: &wire::EndPlugin) {
        let (plugin, instance) = (end.plugin.as_str(), end.instance.as_str());
        let grace = Duration::from_millis(end.grace_ms.into());
        let Some(p) = self.current(plugin, instance) else {
            // It ended before, or was never there.
            let state = (is_name(plugin) && is_instance_name(instance))
                .then(|| {
                    Record::at(self.folder_of(plugin).join(instance))
                        .state()
                        .ok()
                })
                .flatten();
            self.tells.push(ended(plugin, instance, state.as_ref()));
            return;
        };
        p.asked = Some(grace);
        // A box whose program does not run yet hears no signal. It gets it once it does.
        if matches!(p.phase, Phase::Running) {
            self.signal_end(plugin, grace);
        }
    }

    fn signal_end(&mut self, plugin: &str, grace: Duration) {
        let Some(record) = self.plugins.get(plugin).map(|p| p.record.clone()) else {
            return;
        };
        let signal = if grace.is_zero() {
            Signal::SIGKILL
        } else {
            Signal::SIGTERM
        };
        if let Err(error) = record.signal(signal as i32, grace, "") {
            self.problem(format!("{plugin} does not hear that it is to end: {error}"));
        }
        self.kills
            .push((Instant::now() + grace + waits::LATE_KILL, record));
    }

    pub(crate) fn late_plugins(&mut self, now: Instant) {
        let late: Vec<(String, Record)> = self
            .plugins
            .iter_mut()
            .filter(|(_, p)| p.deadline().is_some_and(|until| until <= now))
            .map(|(name, p)| {
                // Its end, which follows, answers the start.
                p.phase = Phase::Starting {
                    until: now + waits::LATE_KILL,
                };
                (name.clone(), p.record.clone())
            })
            .collect();
        for (name, record) in late {
            if let Err(error) = record.kill() {
                self.problem(format!("{name} cannot be ended: {error}"));
            }
        }
    }

    /// Ends every plugin, as when no core came back for them. The boxes of commands go on.
    pub(crate) fn end_all_plugins(&mut self) {
        let grace_ms = u32::try_from(waits::UNASKED_END_GRACE.as_millis()).unwrap_or(u32::MAX);
        for running in self.plugins() {
            self.end_plugin(&wire::EndPlugin {
                plugin: running.plugin,
                instance: running.instance,
                grace_ms,
            });
        }
    }

    /// What runs. One that the core was not told of yet does not count.
    #[must_use]
    pub fn plugins(&self) -> Vec<wire::RunningPlugin> {
        self.plugins
            .iter()
            .filter(|(_, p)| matches!(p.phase, Phase::Running))
            .map(|(name, p)| wire::RunningPlugin {
                plugin: name.clone(),
                instance: p.start.instance.clone(),
            })
            .collect()
    }

    /// Finds the plugins of the launcher before this one.
    pub(crate) async fn take_up_plugins(&mut self) -> Result<(), ServiceError> {
        let plugins = self.layout.plugins();
        let mut digests: Vec<Vec<u8>> = Vec::new();
        let mut boxes = std::collections::BTreeMap::new();
        for folder in fs::read_dir(&plugins).map_err(failed("list", &plugins))? {
            let folder = folder.map_err(failed("list", &plugins))?.path();
            for file in fs::read_dir(&folder).map_err(failed("list", &folder))? {
                let file = file.map_err(failed("list", &folder))?.file_name();
                let Some(instance) = file.to_str().and_then(|f| f.strip_suffix(START_FILE)) else {
                    continue;
                };
                let Some(start) = self.take_up_plugin(&folder, instance)? else {
                    continue;
                };
                if let Some(program) = &start.program {
                    digests.push(program.digest.to_vec());
                }
                if let Some(b) = &start.r#box {
                    boxes.insert(format!("plugin-{}", start.plugin), b.clone());
                }
                if let Some(rules) = &start.command_box {
                    boxes.insert(COMMANDS_DOOR.to_owned(), rules.clone());
                }
            }
        }
        self.take_up_doors(&boxes).await;
        let used: Vec<&[u8]> = digests.iter().map(Vec::as_slice).collect();
        self.programs.drop_all_but(&used)?;
        Ok(())
    }

    /// Takes up a plugin that still runs, and returns its start. The end of one that does not is
    /// told.
    fn take_up_plugin(
        &mut self,
        folder: &std::path::Path,
        instance: &str,
    ) -> Result<Option<wire::StartPlugin>, ServiceError> {
        let file = folder.join(format!("{instance}{START_FILE}"));
        let content = fs::read(&file).map_err(failed("read", &file))?;
        let start = wire::StartPlugin::decode(content.as_slice())
            .map_err(|error| io_for("read a start")(error.into()))?;
        let record = Record::at(folder.join(instance));
        if !record.path().exists() {
            return Ok(None);
        }
        record.repair()?;
        // The core got no answer for one that is still on its way, and starts the plugin under a
        // new name.
        let state = record.settle(Cause::Asked, "the launcher ended before the plugin started")?;
        match state.status {
            Status::Running => {}
            Status::Ended { .. } => {
                self.tells
                    .push(ended(&start.plugin, instance, Some(&state)));
                return Ok(None);
            }
            Status::Waiting | Status::NotStarted { .. } => return Ok(None),
        }
        let file = folder.join(format!("{instance}{SOCKETS_FILE}"));
        let content = fs::read(&file).map_err(failed("read", &file))?;
        let sockets: Sockets = serde_json::from_slice(&content)
            .map_err(|error| io_for("read what a plugin was given")(error.into()))?;
        let given =
            self.machine
                .take_up(&self.body, &start.plugin, instance, sources_now(&start))?;
        let (watched, sender) = (record.clone(), self.happened.clone());
        let gone = (start.plugin.clone(), instance.to_owned());
        std::thread::Builder::new()
            .name("box".to_owned())
            .spawn(move || {
                // A box that cannot be watched is taken to run: nothing is said of it.
                if watched.follow(|| {}).is_ok() {
                    let _ = sender.send(Happened::PluginGone(gone.0, gone.1));
                }
            })
            .map_err(io_for("watch a box"))?;
        self.plugins.insert(
            start.plugin.clone(),
            Plugin {
                record,
                start: start.clone(),
                phase: Phase::Running,
                sockets,
                given,
                asked: None,
            },
        );
        Ok(Some(start))
    }

    /// Ends each plugin that has the old socket of a program that made a new one, since a box that
    /// runs cannot get another. The core starts it again. A socket that is only gone ends nothing.
    pub(crate) fn end_plugins_with_old_sockets(&mut self) {
        use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};
        let old = |p: &Plugin| {
            p.start.r#box.iter().flat_map(|b| &b.sockets).any(|socket| {
                fs::metadata(&socket.source).is_ok_and(|now| {
                    now.file_type().is_socket()
                        && p.sockets.get(&socket.source)
                            != Some(&crate::file_id(now.dev(), now.ino()))
                })
            })
        };
        let stale: Vec<(String, Record)> = self
            .plugins
            .iter()
            .filter(|(_, p)| old(p))
            .map(|(name, p)| (name.clone(), p.record.clone()))
            .collect();
        for (name, record) in stale {
            self.problem(format!(
                "{name} ends, since a socket it was given was made anew"
            ));
            let grace = waits::UNASKED_END_GRACE;
            if let Err(error) = record.signal(Signal::SIGTERM as i32, grace, "") {
                self.problem(format!("{name} does not hear that it is to end: {error}"));
            }
        }
    }
}
