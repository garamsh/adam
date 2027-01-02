//! What a core does with the pools of shared memory that events are in. The kind belongs to nobody here
//! and has no pictures: the core looks at none.

use std::collections::BTreeMap;
use std::fs::File;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::PoisonError;
use std::time::Duration;

use adam_contract::core::v1beta1::{Device, StreamEvent};
use adam_contract::plugin::v1beta1::{
    StreamPiece, WithdrawUnit, core_to_plugin::Message as FromCore,
    plugin_to_core::Message as ToCore,
};
use adam_contract::pool::v1alpha1::Slot;
use adam_contract::pool::v1alpha1::{ClosePool, OpenPool, PoolOpened, ReturnSlot, SlotFree};
use adam_sdk::pool::Pool;
use prost::Message;
use rustix::fs::{MemfdFlags, memfd_create};

use crate::suite::body::{DESK, Mind, Place, Side};
use crate::suite::core::{arm, with_arm};
use crate::suite::rules::is_ended;
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

/// The stream of states of the arm.
const STREAM: &str = "position";
/// As many as a picture of 1920x1080 pixels has.
const SLOT: usize = 1920 * 1080 * 4;
/// Time in which what must not come would have come.
const A_WHILE: Duration = Duration::from_millis(200);

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = vec![
        Check::new(
            "a brain reads a picture where the connection drew it",
            not_copied,
        ),
        Check::new(
            "a brain has one picture at a time, and then the newest",
            one_at_a_time,
        ),
        Check::new(
            "a brain that is ended gives its picture back",
            comes_back_with_its_end,
        ),
        Check::new(
            "a newer pool takes the place of the older, which is read to the end",
            replaced,
        ),
        Check::new("a pool ends with its device", device_gone),
    ];
    for (wrong, name) in WRONG {
        let name = format!("pools: {name} -> ends the plugin");
        checks.push(Check::new(name, move |subject| breaks(subject, wrong)));
    }
    checks
}

/// A connection that draws and a brain that reads.
pub(super) struct Screen {
    pub(super) place: Place,
    pub(super) desk: Side,
    pub(super) mind: Mind,
    device: Device,
    pool: Pool,
}

/// An event that a brain got.
pub(super) struct Shown {
    pub(super) sequence: u64,
    slot: Slot,
}

/// What a picture is filled with.
fn color(sequence: u64) -> u8 {
    sequence as u8
}

impl Shown {
    /// The next one that comes to this brain.
    pub(super) async fn to(mind: &Mind) -> Result<Self, Failure> {
        let event = mind.side.hears("an event of the stream", event_in).await?;
        let slot = event.slot.ok_or("the event names no slot")?;
        ensure(
            event.encoded_len() < 200,
            format!("the event has {} bytes", event.encoded_len()),
        )?;
        Ok(Self {
            sequence: event.sequence,
            slot,
        })
    }

    /// The picture is there, all of it, as it was drawn.
    pub(super) fn holds(&self, mind: &Mind) -> Outcome {
        let pools = mind.side.pools.lock();
        let pools = pools.unwrap_or_else(PoisonError::into_inner);
        let memory = pools
            .get(&self.slot.pool)
            .ok_or("the brain was not told of the pool before the event")?;
        let mut picture = vec![0; self.slot.length as usize];
        let at = u64::from(self.slot.slot) * SLOT as u64;
        File::from(memory.try_clone()?).read_exact_at(&mut picture, at)?;
        ensure(
            picture.len() == SLOT && picture.iter().all(|byte| *byte == color(self.sequence)),
            format!("the picture {} was drawn over", self.sequence),
        )
    }

    /// The brain gives it back.
    pub(super) fn returned(&self, mind: &Mind) {
        mind.side.tell(ToCore::ReturnSlot(ReturnSlot {
            pool: self.slot.pool,
            slot: self.slot.slot,
        }));
    }
}

fn event_in(message: &FromCore) -> Option<StreamEvent> {
    match message {
        FromCore::StreamEvent(event) if event.stream == STREAM => Some(event.clone()),
        _ => None,
    }
}

fn free_in(message: &FromCore) -> Option<SlotFree> {
    match message {
        FromCore::SlotFree(free) => Some(*free),
        _ => None,
    }
}

fn opened_in(message: &FromCore) -> Option<PoolOpened> {
    match message {
        FromCore::PoolOpened(opened) => Some(*opened),
        _ => None,
    }
}

fn closed_in(message: &FromCore) -> Option<u64> {
    match message {
        FromCore::PoolClosed(closed) => Some(closed.pool),
        _ => None,
    }
}

/// Nothing comes that `pick` takes.
async fn silent<T>(side: &Side, what: &str, pick: fn(&FromCore) -> Option<T>) -> Outcome {
    let came = tokio::time::timeout(A_WHILE, side.hears(what, pick)).await;
    ensure(came.is_err(), format!("{what} came"))
}

impl Screen {
    pub(super) async fn open(subject: Subject) -> Result<Self, Failure> {
        let (place, desk, package) = with_arm(subject).await?;
        desk.offer(arm(&package), "the-mark-of-the-arm");
        let registered = |message: &FromCore| match message {
            FromCore::UnitRegistered(registered) => Some(registered.slot_readers),
            _ => None,
        };
        let readers = desk.hears("a UnitRegistered", registered).await?;
        ensure(
            readers > 0,
            "the core does not say how many readers there are",
        )?;
        desk.asked().await?;
        let mind = place.mind().await?;
        let device = mind.device("desk.arm").await?;
        let mut screen = Self {
            place,
            desk,
            mind,
            device,
            pool: Pool::new(1, readers, SLOT)?,
        };
        screen.opens(Pool::new(1, readers, SLOT)?)?;
        Ok(screen)
    }

    /// From now on it draws in this pool.
    fn opens(&mut self, pool: Pool) -> Outcome {
        let (offer, file) = pool.offer(self.device.number, STREAM)?;
        self.desk.tell_with(ToCore::OpenPool(offer), Some(file));
        self.pool = pool;
        Ok(())
    }

    fn sends(&self, sequence: u64, slot: Option<Slot>) {
        self.desk.tell(ToCore::StreamPiece(StreamPiece {
            event: Some(StreamEvent {
                device_number: self.device.number,
                stream: STREAM.to_owned(),
                sequence,
                slot,
                ..StreamEvent::default()
            }),
        }));
    }

    /// Takes the slots that came back. Returns which.
    fn takes_back(&mut self) -> Vec<u32> {
        let desk = self.desk.clone();
        let free = || desk.mail.take(|came| free_in(came.message.as_ref()?));
        let of_this = |free: &SlotFree| free.pool == self.pool.number();
        let free: Vec<u32> = std::iter::from_fn(free)
            .filter(of_this)
            .map(|free| free.slot)
            .collect();
        for slot in &free {
            self.pool.freed(*slot);
        }
        free
    }

    /// Draws a picture if a slot is free. Returns the slot.
    fn tries(&mut self, sequence: u64) -> Option<u32> {
        self.takes_back();
        let slot = self.pool.write(|bytes| {
            bytes.fill(color(sequence));
            bytes.len()
        })?;
        self.sends(sequence, Some(slot));
        Some(slot.slot)
    }

    /// Draws a picture where a slot has to be free.
    pub(super) fn draws(&mut self, sequence: u64) -> Result<u32, Failure> {
        let none = || Failure(format!("no slot is free for the picture {sequence}"));
        self.tries(sequence).ok_or_else(none)
    }

    /// Draws a picture once a slot is free.
    pub(super) async fn draws_soon(&mut self, sequence: u64) -> Result<u32, Failure> {
        loop {
            if let Some(slot) = self.tries(sequence) {
                return Ok(slot);
            }
            let free = self.desk.hears("a free slot", free_in).await?;
            if free.pool == self.pool.number() {
                self.pool.freed(free.slot);
            }
        }
    }
}

async fn not_copied(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    screen.draws(1)?;
    let shown = Shown::to(&screen.mind).await?;
    let pools = || {
        let pools = screen.mind.side.pools.lock();
        pools.unwrap_or_else(PoisonError::into_inner)
    };
    let inode = |file: OwnedFd| File::from(file).metadata().map(|file| file.ino());
    let (_, drawn) = screen.pool.offer(screen.device.number, STREAM)?;
    let read: Result<BTreeMap<_, _>, std::io::Error> = pools()
        .iter()
        .map(|(number, file)| Ok((*number, inode(file.try_clone()?)?)))
        .collect();
    let (read, drawn) = (read?, inode(drawn)?);
    ensure(
        read == BTreeMap::from([(shown.slot.pool, drawn)]),
        format!("the brain has the memory {read:?}, and it was drawn in {drawn}"),
    )?;
    shown.holds(&screen.mind)
}

async fn one_at_a_time(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    let first = screen.draws(1)?;
    let shown = Shown::to(&screen.mind).await?;
    // The brain reads, and the connection goes on with the slots that are left.
    for sequence in 2..=6 {
        let slot = screen.draws_soon(sequence).await?;
        ensure(slot != first, "the slot that is read was free")?;
    }
    silent(&screen.mind.side, "a second picture", event_in).await?;
    ensure(
        !screen.takes_back().contains(&first),
        "the slot that is read was free",
    )?;
    shown.holds(&screen.mind)?;
    shown.returned(&screen.mind);
    let shown = Shown::to(&screen.mind).await?;
    ensure(
        shown.sequence == 6,
        format!("the next picture is {}", shown.sequence),
    )?;
    shown.holds(&screen.mind)?;
    let is_first = |message: &FromCore| free_in(message).filter(|free| free.slot == first);
    screen.desk.hears("the first slot", is_first).await?;
    // One that was told once is not told again.
    let opened = screen.mind.side.mail.take(|came| {
        let opened = opened_in(came.message.as_ref()?)?;
        (opened.pool != shown.slot.pool).then_some(opened)
    });
    ensure(opened.is_none(), format!("it was told of {opened:?}"))
}

async fn comes_back_with_its_end(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    let first = screen.draws(1)?;
    Shown::to(&screen.mind).await?;
    let second = screen.draws(2)?;
    // The core has the newer ones once it says that the second is over.
    screen.draws(3)?;
    let free = screen.desk.hears("the slot of the second", free_in).await?;
    ensure(free.slot == second, format!("the core says {free:?}"))?;
    screen.pool.freed(free.slot);
    screen.place.lose(&screen.mind.side);
    let free = screen.desk.hears("its slot", free_in).await?;
    ensure(free.slot == first, format!("the core says {free:?}"))?;
    screen.pool.freed(free.slot);
    let mind = screen.place.mind().await?;
    let shown = Shown::to(&mind).await?;
    ensure(
        shown.sequence == 3,
        format!("the next start got the picture {}", shown.sequence),
    )?;
    shown.holds(&mind)
}

async fn replaced(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    screen.draws(1)?;
    let old = Shown::to(&screen.mind).await?;
    screen.opens(Pool::new(2, 1, SLOT)?)?;
    screen.draws(2)?;
    let closed = screen.mind.side.hears("a PoolClosed", closed_in).await?;
    ensure(closed == old.slot.pool, format!("{closed} is closed"))?;
    silent(&screen.mind.side, "a second picture", event_in).await?;
    old.holds(&screen.mind)?;
    old.returned(&screen.mind);
    let new = Shown::to(&screen.mind).await?;
    ensure(
        new.sequence == 2 && new.slot.pool != old.slot.pool,
        format!("the picture {} came in {}", new.sequence, new.slot.pool),
    )?;
    new.holds(&screen.mind)?;
    silent(&screen.desk, "a free slot of the older pool", free_in).await
}

async fn device_gone(subject: Subject) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    screen.draws(1)?;
    let shown = Shown::to(&screen.mind).await?;
    screen.desk.tell(ToCore::WithdrawUnit(WithdrawUnit {
        unit: DESK.to_owned(),
        reason: "it was unplugged".to_owned(),
    }));
    let closed = screen.mind.side.hears("a PoolClosed", closed_in).await?;
    ensure(closed == shown.slot.pool, format!("{closed} is closed"))?;
    // Both may still say what they would have said.
    screen.desk.tell(ToCore::ClosePool(ClosePool {
        pool: screen.pool.number(),
    }));
    shown.returned(&screen.mind);
    let status = screen.place.status().await?;
    ensure(
        status.plugins.iter().all(|plugin| plugin.running),
        "a plugin was ended for it",
    )
}

/// How a plugin breaks the contract with a pool.
#[derive(Clone, Copy)]
enum Wrong {
    NoMemory,
    NotSealed,
    Short,
    FewSlots,
    NumberAgain,
    NoPool,
    NotFree,
    NotHeld,
}

const WRONG: [(Wrong, &str); 8] = [
    (Wrong::NoMemory, "a pool without its memory"),
    (Wrong::NotSealed, "a pool whose memory can change its size"),
    (
        Wrong::Short,
        "a pool whose memory is shorter than its slots",
    ),
    (Wrong::FewSlots, "a pool with a slot less than it needs"),
    (Wrong::NumberAgain, "a pool with a number that was used"),
    (Wrong::NoPool, "an event in a pool that was not opened"),
    (Wrong::NotFree, "an event in a slot that is not free"),
    (
        Wrong::NotHeld,
        "a slot given back that the brain does not hold",
    ),
];

async fn breaks(subject: Subject, wrong: Wrong) -> Outcome {
    let mut screen = Screen::open(subject).await?;
    let (offer, file) = Pool::new(7, 1, SLOT)?.offer(screen.device.number, STREAM)?;
    let open = |offer, file| screen.desk.tell_with(ToCore::OpenPool(offer), file);
    match wrong {
        Wrong::NoMemory => open(offer, None),
        Wrong::NotSealed => {
            let file = memfd_create("open", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
            rustix::fs::ftruncate(&file, u64::from(offer.slots) * offer.slot_bytes)?;
            open(offer, Some(file));
        }
        Wrong::Short => {
            let slot_bytes = offer.slot_bytes + 1;
            open(
                OpenPool {
                    slot_bytes,
                    ..offer
                },
                Some(file),
            );
        }
        Wrong::FewSlots => {
            let slots = offer.slots - 1;
            open(OpenPool { slots, ..offer }, Some(file));
        }
        Wrong::NumberAgain => open(OpenPool { pool: 1, ..offer }, Some(file)),
        Wrong::NoPool => screen.sends(
            1,
            Some(Slot {
                pool: 7,
                ..Slot::default()
            }),
        ),
        Wrong::NotFree => {
            let slot = screen.draws(1)?;
            let slot = Slot {
                pool: 1,
                slot,
                length: 1,
            };
            screen.sends(2, Some(slot));
        }
        Wrong::NotHeld => {
            screen.draws(1)?;
            let shown = Shown::to(&screen.mind).await?;
            shown.returned(&screen.mind);
            shown.returned(&screen.mind);
            return is_ended(&screen.place, &screen.mind.side).await;
        }
    }
    is_ended(&screen.place, &screen.desk).await
}
