//! The loop of the part: it registers the device once the source has answered, tells the list anew
//! when it changes, and turns each read into one end. The device is away while the source, after a
//! read did not reach it, still does not answer, and the last list stays.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use adam_kinds::skills::{self, Read, ReadEnd, ReadFailure, SkillList, Values};
use adam_sdk::connection::{Action, Connection, Event, Reporter, Sending, Unsure};
use adam_sdk::device::{Limits, Observation, Offer, State, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::{Key, Origin};
use adam_sdk::moment::Moment;
use bytes::Bytes;
use prost::Message as _;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio::time::sleep;

use crate::Error;
use crate::source::{Source, Unlisted};

/// The part's number of its one device.
const DEVICE: u32 = 1;
const ACTION: &str = "read";
const STREAM: &str = "skills";
/// The wait before the first new try to reach a source.
const RETRY_FIRST: Duration = Duration::from_secs(1);
/// The most reads that the core has open on the device at once.
const MAX_READS: u32 = 64;

/// What is known of the source.
#[derive(Clone, Default)]
pub(crate) struct Known {
    /// The last list, once the source has answered.
    pub(crate) list: Option<Arc<SkillList>>,
    pub(crate) away: bool,
}

/// Looks at the source and says what differs from before.
pub(crate) async fn follow(source: Source, told: watch::Sender<Known>) {
    let mut retry = RETRY_FIRST;
    let mut missed = false;
    loop {
        let listed = source.list().await;
        let wait = if matches!(listed, Err(Unlisted::Unreached)) {
            let wait = retry;
            retry = (retry * 2).min(source.retry_most());
            wait
        } else {
            retry = RETRY_FIRST;
            source.poll()
        };
        told.send_if_modified(|known| {
            let list = match listed {
                Ok(list) => list,
                // What was read before stays, with why there is nothing newer.
                Err(Unlisted::Unread(unread)) => SkillList {
                    unread,
                    ..known.list.as_deref().cloned().unwrap_or_default()
                },
                Err(Unlisted::Unreached) => {
                    let away = known.away || missed;
                    return std::mem::replace(&mut known.away, away) != away;
                }
            };
            let was_away = std::mem::take(&mut known.away);
            let changed = known.list.as_deref() != Some(&list);
            if changed {
                known.list = Some(Arc::new(list));
            }
            changed || was_away
        });
        missed = tokio::select! {
            () = sleep(wait) => false,
            () = source.missed() => true,
        };
    }
}

/// What the core is to be told. Only the newest is said, so that nothing piles up for a core that
/// takes no more.
#[derive(Clone, Default)]
struct Telling {
    /// How often the core took the unit. It starts from a device that is ready.
    taken: u64,
    away: bool,
    /// The number of the newest list to say, from 1 on.
    sequence: u64,
    list: Option<(Arc<SkillList>, Moment)>,
}

/// Says the state of the device and the list, beside the loop: saying waits until the core takes
/// it, and a halt does not wait for that.
async fn tell(mut telling: watch::Receiver<Telling>, reporter: Reporter) -> Result<(), Error> {
    let (mut taken, mut away, mut sequence) = (0, false, 0);
    while telling.changed().await.is_ok() {
        let told = telling.borrow_and_update().clone();
        if told.taken != taken {
            (taken, away) = (told.taken, false);
        }
        if told.away != away {
            away = told.away;
            let state = if away { State::Away } else { State::Ready };
            reporter.state(&[DEVICE], state).await?;
        }
        if told.sequence != sequence
            && let Some((list, at)) = &told.list
        {
            sequence = told.sequence;
            let data = list.encode_to_vec();
            let piece = Observation::new(DEVICE, STREAM, sequence, *at, data);
            reporter.observe(piece).await?;
        }
    }
    Ok(())
}

/// One sending that came: the way to stop it while it runs, and its end afterwards.
struct Kept {
    stop: watch::Sender<Option<Why>>,
    end: Option<End>,
    /// The core let go of the key while the read ran. It goes when it ends.
    forgotten: bool,
}

type Reads = Arc<Mutex<HashMap<Sending, Kept>>>;

fn locked(reads: &Reads) -> MutexGuard<'_, HashMap<Sending, Kept>> {
    reads.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn read(source: Source, id: String, mut stop: watch::Receiver<Option<Why>>) -> End {
    tokio::select! {
        biased;
        why = stop.wait_for(Option::is_some) => {
            let why = why.ok().and_then(|why| *why).unwrap_or(Why::Stopped);
            End::new(Outcome::Stopped, why, "the read was stopped")
        }
        read = source.read(id) => match read {
            Ok(read) => End::done(Bytes::from(ReadEnd::encode_to_vec(&read))),
            Err(failed) => {
                let mut end = End::new(Outcome::Failed, Why::Kind, failed.message);
                let failure = ReadFailure { reason: failed.reason.into() };
                end.detail = failure.encode_to_vec().into();
                end
            }
        },
    }
}

struct Part {
    unit: String,
    source: Source,
    reporter: Reporter,
    known: watch::Receiver<Known>,
    reads: Reads,
    registered: bool,
    /// The core has taken the unit, so that it can be told of the device.
    numbered: bool,
    telling: watch::Sender<Telling>,
    tasks: JoinSet<()>,
}

pub(crate) async fn serve(
    mut connection: Connection,
    source: Source,
    unit: String,
) -> Result<(), Error> {
    let (told, mut known) = watch::channel(Known::default());
    let mut following = JoinSet::new();
    following.spawn(follow(source.clone(), told));
    let (telling, told_core) = watch::channel(Telling::default());
    let mut teller = JoinSet::new();
    teller.spawn(tell(told_core, connection.reporter()));
    let mut part = Part {
        unit,
        source,
        reporter: connection.reporter(),
        known: known.clone(),
        reads: Arc::default(),
        registered: false,
        numbered: false,
        telling,
        tasks: JoinSet::new(),
    };
    loop {
        tokio::select! {
            event = connection.next() => part.take(event?, &mut connection).await?,
            Ok(()) = known.changed() => {
                known.mark_unchanged();
                if !part.registered {
                    if part.known.borrow().list.is_some() {
                        part.register(&mut connection).await?;
                    }
                } else if part.numbered {
                    part.publish(&connection);
                }
            }
            // The way to the core is gone. The loop hears of that itself, unless this is first.
            Some(ended) = teller.join_next() => {
                if let Ok(ended) = ended {
                    ended?;
                }
            }
        }
        while part.tasks.try_join_next().is_some() {}
    }
}

impl Part {
    async fn register(&mut self, connection: &mut Connection) -> Result<(), Error> {
        let values = Values {
            source: self.source.name().to_owned(),
        };
        let offer = Offer {
            number: DEVICE,
            name: "skills".to_owned(),
            kind: skills::KIND.name.to_owned(),
            values: values.encode_to_vec().into(),
            limits: Limits {
                max_open_actions: MAX_READS,
                ..Limits::default()
            },
            ..Offer::default()
        };
        let unit = Unit {
            name: self.unit.clone(),
            reach: self.source.reach(),
            devices: vec![offer],
            ..Unit::default()
        };
        connection.register(unit).await?;
        self.registered = true;
        Ok(())
    }

    fn publish(&self, connection: &Connection) {
        let known = self.known.borrow().clone();
        let at = connection.now();
        self.telling.send_if_modified(|telling| {
            let mut changed = std::mem::replace(&mut telling.away, known.away) != known.away;
            if let Some(list) = known.list
                && telling
                    .list
                    .as_ref()
                    .is_none_or(|(told, _)| !Arc::ptr_eq(told, &list))
            {
                telling.sequence += 1;
                telling.list = Some((list, at));
                changed = true;
            }
            changed
        });
    }

    async fn take(&mut self, event: Event, connection: &mut Connection) -> Result<(), Error> {
        match event {
            Event::Registered { .. } => {
                self.numbered = true;
                // The core starts anew from a device that is ready and has no list.
                self.telling.send_modify(|telling| {
                    telling.taken += 1;
                    telling.away = false;
                    telling.list = None;
                });
                self.publish(connection);
            }
            Event::Refused { reason, .. } => eprintln!("the core refused the unit: {reason}"),
            Event::Act(action) => self.act(action, connection),
            Event::Stop { sending, why } => {
                let why = match why {
                    Why::Halt => Why::Halt,
                    _ => Why::Stopped,
                };
                if let Some(kept) = locked(&self.reads).get(&sending) {
                    kept.stop.send_replace(Some(why));
                }
            }
            Event::Halt { epoch } => {
                for kept in locked(&self.reads).values() {
                    kept.stop.send_replace(Some(Why::Halt));
                }
                // A read changes nothing, so nothing is unsure.
                connection.stopped(epoch, Unsure::default()).await?;
            }
            Event::Release { epoch, .. } => connection.stopped(epoch, Unsure::default()).await?,
            Event::Ask { sending, .. } => self.answer(sending),
            Event::Forget { unit, keys } => self.forget(unit, keys),
            Event::Erase { unit, origin } => self.erase(unit, origin),
            _ => {}
        }
        Ok(())
    }

    fn act(&mut self, action: Action, connection: &Connection) {
        let sending = action.sending;
        let late = action.start_before.since(connection.now()).is_zero();
        let request = (action.device == DEVICE && action.action == ACTION)
            .then(|| Read::decode(&action.arguments[..]).ok())
            .flatten()
            // A decoder skips a field that it does not know, and such arguments are refused.
            .filter(|read| read.encode_to_vec()[..] == action.arguments[..]);
        let reporter = self.reporter.clone();
        let Some(request) = request else {
            self.tasks.spawn(async move {
                let message = "the arguments cannot be read";
                let _ = reporter.not_started(&sending, Why::Invalid, message).await;
            });
            return;
        };
        if late {
            self.tasks.spawn(async move {
                let _ = reporter.not_started(&sending, Why::Unspecified, "").await;
            });
            return;
        }
        let (stop, stopping) = watch::channel(None);
        {
            let mut reads = locked(&self.reads);
            // The same sending again: its end comes once.
            if reads.contains_key(&sending) {
                return;
            }
            let kept = Kept {
                stop,
                end: None,
                forgotten: false,
            };
            reads.insert(sending.clone(), kept);
        }
        let (source, reads) = (self.source.clone(), self.reads.clone());
        self.tasks.spawn(async move {
            let end = read(source, request.id, stopping).await;
            {
                let mut reads = locked(&reads);
                match reads.get_mut(&sending) {
                    Some(kept) if !kept.forgotten => kept.end = Some(end.clone()),
                    _ => {
                        reads.remove(&sending);
                        return;
                    }
                }
            }
            if let Err(error) = reporter.ended(&sending, end).await {
                eprintln!("the end of a read could not be told: {error}");
            }
        });
    }

    /// Says what is known of an open sending. Nothing is kept across a start of the part, so a
    /// sending from before it is unknown.
    fn answer(&mut self, sending: Sending) {
        let kept = locked(&self.reads)
            .get(&sending)
            .map(|kept| kept.end.clone());
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = match kept {
                Some(None) => reporter.running(&sending, Bytes::new()).await,
                Some(Some(end)) => reporter.ended(&sending, end).await,
                None => {
                    let end = End::new(Outcome::Unknown, Why::Unspecified, "");
                    reporter.ended(&sending, end).await
                }
            };
        });
    }

    fn forget(&mut self, unit: String, keys: Vec<Key>) {
        let gone: HashSet<&Key> = keys.iter().collect();
        locked(&self.reads).retain(|name, kept| {
            if !gone.contains(name.key()) {
                return true;
            }
            kept.forgotten = true;
            kept.end.is_none()
        });
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = reporter.forgotten(&unit, &keys).await;
        });
    }

    /// Lets go of all that was kept of a conversation that was forgotten.
    fn erase(&mut self, unit: String, origin: Origin) {
        locked(&self.reads).retain(|name, kept| {
            if !origin.made(name.key()) {
                return true;
            }
            kept.stop.send_replace(Some(Why::Stopped));
            false
        });
        let reporter = self.reporter.clone();
        self.tasks.spawn(async move {
            let _ = reporter.erased(&unit, &origin).await;
        });
    }
}
