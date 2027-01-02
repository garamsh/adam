//! The core's side of the launcher, which starts each part in a box of its own (`adam.launcher.v1beta2`). The core
//! makes the sockets of a part and hands the part's ends to the launcher, so nobody else ever holds them.
//!
//! What a launcher still runs when a core connects to it belongs to a core that is gone: all of it is ended before
//! anything is started. A core whose launcher is gone ends too, so that whoever starts both starts anew.

use std::collections::BTreeMap;
use std::io::{self, IoSlice, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::net::Shutdown;
use std::os::fd::AsFd as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use adam_contract::launcher::v1beta2::{
    CoreToLauncher, EndPlugin, LauncherToCore, List, StartPlugin, core_to_launcher::Request,
    launcher_to_core::Message as Told,
};
use adam_contract::start::v1alpha1::{Secret, Start};
use adam_core_decide::{Joined, LinkId};
use prost::Message as _;
use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags, sendmsg};

use crate::body::spec::{Part, Uses};
use crate::parts::{Starter, log};
use crate::way::{PartSockets, Remote};

/// Most bytes of a message to or from the launcher.
const MOST: usize = 16 << 20;
/// A launcher that does not answer for this long hangs.
const HANGS_AFTER: Duration = Duration::from_secs(15);
/// The time a part has between being told to end and being killed.
const GRACE: Duration = Duration::from_secs(10);
/// A part of which nothing was heard for this long is lost.
const LOST_AFTER_MS: u32 = 10_000;

/// The connection to the launcher.
pub struct Launcher {
    remote: Remote,
    shared: Arc<Shared>,
}

struct Shared {
    /// Where is written to. What is read comes on a clone of it.
    to: Mutex<UnixStream>,
    parts: Mutex<Parts>,
    /// Told when a part has ended.
    ended: Condvar,
}

#[derive(Default)]
struct Parts {
    /// The number of the last request.
    id: u64,
    /// Of each part that was started and is not known to have ended, by instance: its name.
    alive: BTreeMap<String, String>,
    /// The instances that were told to end and have not, with their names.
    ending: BTreeMap<String, String>,
}

/// A part that the launcher was told to start. Dropping it ends it.
pub struct Running {
    shared: Arc<Shared>,
    remote: Remote,
    link: LinkId,
    plugin: String,
    instance: String,
}

impl Launcher {
    /// Connects to the launcher that listens on `socket`, and has it end all that it runs.
    ///
    /// # Errors
    ///
    /// When it is not there or does not answer.
    pub fn connect(socket: &Path, remote: Remote) -> io::Result<Self> {
        let to = UnixStream::connect(socket)?;
        to.set_write_timeout(Some(HANGS_AFTER))?;
        to.set_read_timeout(Some(HANGS_AFTER))?;
        let mut from = to.try_clone()?;
        let shared = Arc::new(Shared {
            to: Mutex::new(to),
            parts: Mutex::default(),
            ended: Condvar::new(),
        });
        end_what_runs(&shared, &mut from)?;
        from.set_read_timeout(None)?;
        let (heard, gone) = (shared.clone(), remote.clone());
        thread::Builder::new()
            .name("launcher".to_owned())
            .spawn(move || {
                let why = loop {
                    match read(&mut from) {
                        Ok(told) => heard.hear(told),
                        Err(why) => break why,
                    }
                };
                log(&format!("the launcher is gone: {why}"));
                gone.end();
            })?;
        Ok(Self { remote, shared })
    }
}

impl Starter for Launcher {
    type Running = Running;

    fn start(&mut self, part: &Part) -> io::Result<Running> {
        let program = part.program.clone();
        let program = program.ok_or_else(|| io::Error::other("it has no program to run"))?;
        // Two of a part would act twice.
        self.shared.wait_for_the_end_of(&part.name)?;
        let (link, ends) = self.remote.sockets(decided(part))?;
        let instance = instance()?;
        let start = StartPlugin {
            plugin: part.name.clone(),
            instance: instance.clone(),
            program: Some(program),
            start: Some(told_at_its_start(part)),
            r#box: Some(part.contents.clone().unwrap_or_default()),
            key: part.key.clone(),
            command_box: None,
        };
        self.shared
            .parts()
            .alive
            .insert(instance.clone(), part.name.clone());
        // Dropped where the message does not go: that ends what may have started, and closes the way.
        let running = Running {
            shared: self.shared.clone(),
            remote: self.remote.clone(),
            link,
            plugin: part.name.clone(),
            instance,
        };
        self.shared.send(Request::StartPlugin(start), Some(&ends))?;
        Ok(running)
    }

    fn runs(&self, running: &Running) -> bool {
        self.shared.parts().alive.contains_key(&running.instance)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.remote.close(self.link);
        let mut parts = self.shared.parts();
        parts.alive.remove(&self.instance);
        parts
            .ending
            .insert(self.instance.clone(), self.plugin.clone());
        drop(parts);
        let end = end(&self.plugin, &self.instance);
        // A launcher that takes nothing any more is seen to be gone by who reads from it.
        if let Err(why) = self.shared.send(end, None) {
            log(&format!("{} is not ended: {why}", self.plugin));
        }
    }
}

impl Shared {
    fn parts(&self) -> MutexGuard<'_, Parts> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Sends a request, with the ends of a part's sockets where it starts one.
    fn send(&self, request: Request, ends: Option<&PartSockets>) -> io::Result<()> {
        let id = {
            let mut parts = self.parts();
            parts.id += 1;
            parts.id
        };
        let message = CoreToLauncher {
            id,
            request: Some(request),
        };
        let bytes = message.encode_to_vec();
        if bytes.len() > MOST {
            return Err(io::Error::other("larger than the launcher takes"));
        }
        let length = u32::try_from(bytes.len()).map_err(io::Error::other)?;
        let mut frame = length.to_be_bytes().to_vec();
        frame.extend_from_slice(&bytes);
        let mut to = self.to.lock().unwrap_or_else(PoisonError::into_inner);
        let sent = write(&mut to, &frame, ends);
        if sent.is_err() {
            // Half a message may be on its way, after which nothing is understood.
            let _ = to.shutdown(Shutdown::Both);
        }
        sent
    }

    fn hear(&self, told: LauncherToCore) {
        let instance = match told.message {
            Some(Told::PluginEnded(ended)) => ended.instance,
            Some(Told::PluginNotStarted(not)) => {
                log(&format!("{} does not start: {}", not.plugin, not.reason));
                not.instance
            }
            _ => return,
        };
        let mut parts = self.parts();
        parts.alive.remove(&instance);
        parts.ending.remove(&instance);
        self.ended.notify_all();
    }

    fn wait_for_the_end_of(&self, plugin: &str) -> io::Result<()> {
        let still = |parts: &mut Parts| parts.ending.values().any(|name| name == plugin);
        let (_parts, waited) = self
            .ended
            .wait_timeout_while(self.parts(), GRACE + HANGS_AFTER, still)
            .unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            return Err(io::Error::other("the one before it has not ended"));
        }
        Ok(())
    }
}

/// Asks what runs, ends it, and waits until it has ended.
fn end_what_runs(shared: &Shared, from: &mut UnixStream) -> io::Result<()> {
    shared.send(Request::List(List {}), None)?;
    let listing = loop {
        if let Some(Told::Listing(listing)) = read(from)?.message {
            break listing;
        }
    };
    for old in listing.plugins {
        shared
            .parts()
            .ending
            .insert(old.instance.clone(), old.plugin.clone());
        shared.send(end(&old.plugin, &old.instance), None)?;
    }
    while !shared.parts().ending.is_empty() {
        shared.hear(read(from)?);
    }
    Ok(())
}

fn end(plugin: &str, instance: &str) -> Request {
    Request::EndPlugin(EndPlugin {
        plugin: plugin.to_owned(),
        instance: instance.to_owned(),
        grace_ms: u32::try_from(GRACE.as_millis()).unwrap_or(u32::MAX),
    })
}

/// Writes a frame, with the descriptors of the ends beside its first byte.
fn write(to: &mut UnixStream, frame: &[u8], ends: Option<&PartSockets>) -> io::Result<()> {
    let Some(ends) = ends else {
        return to.write_all(frame);
    };
    let files = [ends.sure.as_fd(), ends.urgent.as_fd()];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = SendAncillaryBuffer::new(&mut space);
    if !beside.push(SendAncillaryMessage::ScmRights(&files)) {
        return Err(io::Error::other("no room for the descriptors"));
    }
    let bytes = [IoSlice::new(frame)];
    let sent = sendmsg(&*to, &bytes, &mut beside, SendFlags::NOSIGNAL)?;
    to.write_all(&frame[sent..])
}

fn read(from: &mut UnixStream) -> io::Result<LauncherToCore> {
    let mut length = [0; 4];
    from.read_exact(&mut length)?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MOST {
        return Err(io::Error::other("a message is larger than is taken"));
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    LauncherToCore::decode(bytes.as_slice()).map_err(io::Error::other)
}

/// A name that no start had before.
fn instance() -> io::Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// What the deciding part is to know of a part.
fn decided(part: &Part) -> adam_core_decide::Part {
    adam_core_decide::Part {
        name: part.name.clone(),
        joined: match &part.uses {
            Uses::All => Joined::All,
            Uses::Of(uses) => Joined::To(uses.clone()),
        },
        lost_after_ms: LOST_AFTER_MS,
        away_after_ms: part.away_after_ms,
        shares_memory: false,
        // A brain is what names a key.
        remembers: !part.key.is_empty(),
        may_halt: part.may_halt,
        unguarded: Vec::new(),
        trusted: part.trusted.clone(),
    }
}

/// What a part is given to read when it starts. The launcher adds where it connects to.
fn told_at_its_start(part: &Part) -> Start {
    let secrets = part.contents.iter().flat_map(|contents| &contents.secrets);
    Start {
        name: part.name.clone(),
        settings: part.settings.clone(),
        endpoints: Vec::new(),
        secrets: secrets
            .map(|secret| Secret {
                name: secret.name.clone(),
                hosts: secret.hosts.clone(),
                placeholder: secret.placeholder.clone(),
            })
            .collect(),
        internet_limited: part.internet_limited,
    }
}
