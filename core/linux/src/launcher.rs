//! The core's side of the launcher, which starts each part in a box of its own (`adam.launcher.v1beta2`). The core
//! makes the sockets of a part and hands the part's ends to the launcher, so nobody else ever holds them.
//!
//! What a launcher still runs when a core connects to it belongs to a core that is gone: all of it is ended before
//! anything is started. A core whose launcher is gone ends too, so that whoever starts both starts anew.
//!
//! Before a unit is registered the launcher is asked ([`Asker`]). What it does not clearly allow is refused.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, IoSlice, IoSliceMut, Read as _, Write as _};
use std::mem::MaybeUninit;
use std::net::Shutdown;
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use adam_contract::launcher::v1beta2::{
    CheckUnit, CoreToLauncher, EndPlugin, LauncherToCore, List, Reach, StartPlugin,
    core_to_launcher::Request, launcher_to_core::Message as Told,
};
use adam_contract::start::v1alpha1::{Secret, Start};
use adam_core_decide::{Joined, LinkId, Lost};
use prost::Message as _;
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use tokio::sync::Notify;

use crate::body::spec::{Part, Uses};
use crate::parts::{Starter, log};
use crate::way::{PartSockets, Remote, Seen};

/// Most bytes of a message to or from the launcher.
const MOST: usize = 16 << 20;
/// A launcher that does not answer for this long hangs.
const HANGS_AFTER: Duration = Duration::from_secs(15);
/// How often the launcher is asked what runs, so that one that hangs is seen.
const LIST_EVERY: Duration = Duration::from_secs(5);
/// The time a part has between being told to end and being killed.
const GRACE: Duration = Duration::from_secs(10);
/// That of a part that fell silent, which is taken to hang: it is to be gone within 10 s of its last word.
const SILENT_GRACE: Duration = Duration::from_secs(1);
/// Most bytes of the sentence with which a unit is refused.
const MOST_REASON: usize = 120;
/// A unit that has waited this long for its answer is refused by the deciding part.
const ASKED_FOR: Duration = Duration::from_secs(10);
/// A part of which nothing was heard for this long is lost.
const LOST_AFTER_MS: u32 = 6_000;
/// A part that has had no session for this long, since it was started or since its last one, does not run.
const SESSION_WITHIN: Duration = Duration::from_secs(10);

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
    /// Told when a part may not run any more.
    news: Arc<Notify>,
    /// The lock of each unit that may act on this machine, by the way of its part and its name. It is held while
    /// the file is open.
    locks: Mutex<BTreeMap<(LinkId, String), OwnedFd>>,
}

#[derive(Default)]
struct Parts {
    /// The number of the last request.
    id: u64,
    /// Each part that was started and is not known to have ended, by instance.
    alive: BTreeMap<String, Alive>,
    /// The ways of the parts whose session the core ended itself, until they have a new one or are dropped.
    sent_away: BTreeSet<LinkId>,
    /// The instances that were told to end and have not, with their names.
    ending: BTreeMap<String, String>,
    /// The units that are asked about, by the number of the request.
    asked: BTreeMap<u64, Asked>,
    /// It was asked what runs and has not said. It is not asked again before: what one that does not read is sent
    /// would fill the socket, and a write that cannot go ends the connection, and the core with it.
    listing: bool,
    /// Nothing more comes of the launcher, so no end is waited for.
    gone: bool,
}

struct Alive {
    link: LinkId,
    /// The core has given its way up, though its process may still be there.
    lost: bool,
    /// It gave it up because nothing was heard of it.
    silent: bool,
    /// It has a session.
    up: bool,
    /// Since when it has run without one. None while it has one, and until it is said to have started.
    without: Option<Instant>,
}

/// A question of the deciding part that the launcher has not answered.
struct Asked {
    question: u64,
    link: LinkId,
    unit: String,
    reach: Reach,
    at: Instant,
}

/// Asks the launcher whether a unit may be registered. It does not make who calls it wait.
pub struct Asker {
    shared: Arc<Shared>,
    to_ask: mpsc::Sender<Asked>,
}

impl Asker {
    /// To be given all that the loop of the core sees.
    pub fn seen(&self, seen: &Seen) {
        match seen {
            Seen::MayRegister {
                question,
                link,
                unit,
                reach,
            } => {
                let asked = Asked {
                    question: *question,
                    link: *link,
                    unit: unit.clone(),
                    reach: match reach {
                        adam_link::Reach::InBox => Reach::InBox,
                        adam_link::Reach::Elsewhere => Reach::Elsewhere,
                        // What is not said is taken for the widest.
                        _ => Reach::ThisMachine,
                    },
                    at: Instant::now(),
                };
                // Without the thread nothing is asked, and the deciding part refuses in time.
                let _ = self.to_ask.send(asked);
            }
            Seen::Lost { link, why } => {
                // The unit's numbers are dead.
                self.shared.locks().retain(|(of, _), _| of != link);
                let mut parts = self.shared.parts();
                parts.asked.retain(|_, asked| asked.link != *link);
                if matches!(why, Lost::Forgotten | Lost::NewKinds) {
                    parts.sent_away.insert(*link);
                }
                // Any other one is there to begin anew on the same way.
                if matches!(
                    why,
                    Lost::Silent | Lost::NoAnswer | Lost::Broken(_) | Lost::Closed
                ) {
                    let of_it = parts.alive.values_mut().filter(|one| one.link == *link);
                    let silent = *why == Lost::Silent;
                    of_it.for_each(|one| {
                        one.lost = true;
                        one.silent |= silent;
                    });
                    self.shared.news.notify_one();
                }
            }
            Seen::Session { link, up } => {
                let mut parts = self.shared.parts();
                if *up {
                    parts.sent_away.remove(link);
                }
                for one in parts.alive.values_mut().filter(|one| one.link == *link) {
                    one.up = *up;
                    one.without = (!up).then(Instant::now);
                }
            }
            Seen::Closed { link } => {
                let mut parts = self.shared.parts();
                let of_it = parts.alive.values_mut().filter(|one| one.link == *link);
                of_it.for_each(|one| one.lost = true);
                self.shared.news.notify_one();
            }
            Seen::Doing { .. } | Seen::Stopped { .. } => {}
        }
    }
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
            news: Arc::default(),
            locks: Mutex::default(),
        });
        end_what_runs(&shared, &mut from)?;
        from.set_read_timeout(None)?;
        remote.launcher_heard(true);
        let asked_again = Arc::downgrade(&shared);
        thread::Builder::new()
            .name("listing".to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(LIST_EVERY);
                    let Some(shared) = asked_again.upgrade() else {
                        return;
                    };
                    if std::mem::replace(&mut shared.parts().listing, true) {
                        continue;
                    }
                    // One that takes nothing any more is seen to be gone by who reads from it.
                    if shared.send(Request::List(List {}), None).is_err() {
                        return;
                    }
                }
            })?;
        let (heard, gone) = (shared.clone(), remote.clone());
        thread::Builder::new()
            .name("launcher".to_owned())
            .spawn(move || {
                let why = loop {
                    match read(&mut from) {
                        Ok((told, files)) => {
                            gone.launcher_heard(true);
                            if matches!(told.message, Some(Told::Listing(_))) {
                                heard.parts().listing = false;
                            }
                            let asked = heard.parts().asked.remove(&told.id);
                            match asked {
                                Some(asked) => answer(&heard, &gone, asked, told.message, files),
                                None => {
                                    note(&gone, told.message.as_ref());
                                    heard.hear(told);
                                }
                            }
                        }
                        Err(why) => break why,
                    }
                };
                log(&format!("the launcher is gone: {why}"));
                gone.launcher_heard(false);
                heard.parts().gone = true;
                heard.ended.notify_all();
                gone.end();
            })?;
        Ok(Self { remote, shared })
    }

    /// Who asks this launcher about units.
    ///
    /// # Errors
    ///
    /// When the thread that asks cannot be made.
    pub fn asker(&self) -> io::Result<Asker> {
        let (to_ask, asked) = mpsc::channel::<Asked>();
        let shared = self.shared.clone();
        thread::Builder::new()
            .name("asking".to_owned())
            .spawn(move || {
                for one in asked {
                    shared.ask(one);
                }
            })?;
        Ok(Asker {
            shared: self.shared.clone(),
            to_ask,
        })
    }
}

impl Starter for Launcher {
    type Running = Running;

    fn start(&mut self, part: &Part) -> io::Result<Running> {
        let started = self.start_one(part);
        if let Err(why) = &started {
            let why = why.to_string();
            self.remote.part_ran(&part.name, |ran| ran.reason = why);
        }
        started
    }

    fn runs(&self, running: &Running) -> bool {
        let parts = self.shared.parts();
        let of_it = parts.alive.get(&running.instance);
        let late = |since: Instant| since.elapsed() >= SESSION_WITHIN;
        of_it.is_some_and(|one| !one.lost && !one.without.is_some_and(late))
    }

    fn was_sent_away(&self, running: &Running) -> bool {
        self.shared.parts().sent_away.contains(&running.link)
    }

    fn news(&self) -> Arc<Notify> {
        self.shared.news.clone()
    }
}

impl Launcher {
    fn start_one(&mut self, part: &Part) -> io::Result<Running> {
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
            command_box: part.command_box.clone(),
        };
        let alive = Alive {
            link,
            lost: false,
            silent: false,
            up: false,
            without: None,
        };
        self.shared.parts().alive.insert(instance.clone(), alive);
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
}

impl Drop for Running {
    fn drop(&mut self) {
        self.remote.close(self.link);
        let mut parts = self.shared.parts();
        let of_it = parts.alive.remove(&self.instance);
        parts.sent_away.remove(&self.link);
        let grace = match of_it.is_some_and(|one| one.silent) {
            true => SILENT_GRACE,
            false => GRACE,
        };
        parts
            .ending
            .insert(self.instance.clone(), self.plugin.clone());
        drop(parts);
        let end = end(&self.plugin, &self.instance, grace);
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

    fn locks(&self) -> MutexGuard<'_, BTreeMap<(LinkId, String), OwnedFd>> {
        self.locks.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_id(&self) -> u64 {
        let mut parts = self.parts();
        parts.id += 1;
        parts.id
    }

    fn ask(&self, asked: Asked) {
        let check = CheckUnit {
            unit: asked.unit.clone(),
            reach: asked.reach.into(),
        };
        let id = self.next_id();
        let mut parts = self.parts();
        parts.asked.retain(|_, one| one.at.elapsed() < ASKED_FOR);
        parts.asked.insert(id, asked);
        drop(parts);
        if let Err(why) = self.send_as(id, Request::CheckUnit(check), None) {
            log(&format!("the launcher is not asked: {why}"));
        }
    }

    /// Sends a request, with the ends of a part's sockets where it starts one.
    fn send(&self, request: Request, ends: Option<&PartSockets>) -> io::Result<()> {
        self.send_as(self.next_id(), request, ends)
    }

    fn send_as(&self, id: u64, request: Request, ends: Option<&PartSockets>) -> io::Result<()> {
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
            Some(Told::PluginStarted(started)) => {
                if let Some(one) = self.parts().alive.get_mut(&started.instance)
                    && !one.up
                    // Said again, it gives no new time.
                    && one.without.is_none()
                {
                    one.without = Some(Instant::now());
                }
                return;
            }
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
        self.news.notify_one();
    }

    fn wait_for_the_end_of(&self, plugin: &str) -> io::Result<()> {
        let still =
            |parts: &mut Parts| !parts.gone && parts.ending.values().any(|name| name == plugin);
        let (parts, waited) = self
            .ended
            .wait_timeout_while(self.parts(), GRACE + HANGS_AFTER, still)
            .unwrap_or_else(PoisonError::into_inner);
        if parts.gone || waited.timed_out() {
            return Err(io::Error::other("the one before it has not ended"));
        }
        Ok(())
    }
}

/// Keeps what the launcher says of how a part ran, for the status.
fn note(remote: &Remote, told: Option<&Told>) {
    match told {
        Some(Told::PluginEnded(ended)) => {
            remote.part_ran(&ended.plugin, |ran| ran.end = ended.end);
        }
        Some(Told::PluginNotStarted(not)) => {
            remote.part_ran(&not.plugin, |ran| ran.reason.clone_from(&not.reason));
        }
        _ => {}
    }
}

/// Gives the deciding part the launcher's answer about a unit. Only a clear yes registers it, and one for a unit
/// that acts on this machine only with the lock.
fn answer(
    shared: &Arc<Shared>,
    remote: &Remote,
    asked: Asked,
    told: Option<Told>,
    mut files: Vec<OwnedFd>,
) {
    let many = files.len() > 1;
    let file = files.pop();
    let may = match told {
        Some(Told::UnitChecked(checked)) if !checked.allowed => Err(refusal(checked.reason)),
        // Which of them is the lock is not known.
        Some(Told::UnitChecked(_)) if many => {
            Err("the launcher allowed it with more than one lock".to_owned())
        }
        Some(Told::UnitChecked(_)) if asked.reach == Reach::ThisMachine && file.is_none() => {
            Err("the launcher allowed it without the lock for it".to_owned())
        }
        Some(Told::UnitChecked(_)) => Ok(()),
        _ => Err(refusal(String::new())),
    };
    let shared = shared.clone();
    remote.call(true, move |core| {
        // Here, in the loop, no end of the session comes between the answer and the keeping of the lock.
        if core.may_register(asked.question, may) {
            let of = (asked.link, asked.unit);
            match file {
                Some(file) => shared.locks().insert(of, file),
                None => shared.locks().remove(&of),
            };
        }
    });
}

/// The launcher's sentence, as long as the part can be told one.
fn refusal(mut reason: String) -> String {
    if reason.is_empty() {
        return "the launcher did not say that it may be".to_owned();
    }
    let mut end = reason.len().min(MOST_REASON);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason.truncate(end);
    reason
}

/// Asks what runs, ends it, and waits until it has ended.
fn end_what_runs(shared: &Shared, from: &mut UnixStream) -> io::Result<()> {
    shared.send(Request::List(List {}), None)?;
    let listing = loop {
        if let Some(Told::Listing(listing)) = read(from)?.0.message {
            break listing;
        }
    };
    for old in listing.plugins {
        shared
            .parts()
            .ending
            .insert(old.instance.clone(), old.plugin.clone());
        shared.send(end(&old.plugin, &old.instance, GRACE), None)?;
    }
    while !shared.parts().ending.is_empty() {
        shared.hear(read(from)?.0);
    }
    Ok(())
}

fn end(plugin: &str, instance: &str, grace: Duration) -> Request {
    Request::EndPlugin(EndPlugin {
        plugin: plugin.to_owned(),
        instance: instance.to_owned(),
        grace_ms: u32::try_from(grace.as_millis()).unwrap_or(u32::MAX),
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

/// A message, and the files that came with its first byte: one at most from a launcher that holds to the contract.
fn read(from: &mut UnixStream) -> io::Result<(LauncherToCore, Vec<OwnedFd>)> {
    let mut length = [0; 4];
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut beside = RecvAncillaryBuffer::new(&mut space);
    let mut into = [IoSliceMut::new(&mut length)];
    let got = recvmsg(&*from, &mut into, &mut beside, RecvFlags::CMSG_CLOEXEC)?.bytes;
    // Room for two is enough to see that there is more than one; the kernel closes what has no room.
    let files = beside
        .drain()
        .filter_map(|one| match one {
            RecvAncillaryMessage::ScmRights(files) => Some(files),
            _ => None,
        })
        .flatten()
        .collect();
    if got == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    from.read_exact(&mut length[got..])?;
    let length = u32::from_be_bytes(length) as usize;
    if length > MOST {
        return Err(io::Error::other("a message is larger than is taken"));
    }
    let mut bytes = vec![0; length];
    from.read_exact(&mut bytes)?;
    let told = LauncherToCore::decode(bytes.as_slice()).map_err(io::Error::other)?;
    Ok((told, files))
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
        remembers: part.remembers,
        reach: part.reach,
        asks_to_register: true,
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
