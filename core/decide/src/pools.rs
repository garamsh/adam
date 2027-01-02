//! Large data in shared memory: who was told of which pool, who reads which slot, and when a slot can be written
//! again. The memory itself is in the hands of who runs the core.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use adam_link::kind::DeliveryClass;
use adam_link::word::Word as W;
use adam_link::{Event, Slot, SlotFree};

use crate::links::Breach;
use crate::{Core, Lane, LinkId, Out};

/// Most pools that a part has open, over all its units.
const MOST_POOLS: usize = 16;
/// Most slots of a pool.
const MOST_SLOTS: u32 = 64;
/// Most bytes of a slot.
const MOST_SLOT_BYTES: u64 = 2 << 30;

/// A pool that is open.
pub struct Pool {
    /// The part that writes it, and its own number for it.
    of: (LinkId, u32),
    device: u32,
    stream: u32,
    slots: u32,
    slot_bytes: u64,
    told: BTreeSet<LinkId>,
}

/// What a part reads of one stream.
#[derive(Default)]
pub struct Reading {
    /// The pool and the slot that it has not given back.
    held: Option<(u32, u32)>,
    /// There is a newer event than the one that it reads.
    waits: bool,
}

impl Core {
    /// A part opens a pool, or closes one.
    pub(crate) fn pool(&mut self, link: LinkId, said: adam_link::Pool) -> Result<(), Breach> {
        if !self.up(link).is_some_and(|session| session.has_pools) {
            return Err("a pool of a part that did not say that it has some".into());
        }
        let of = (link, said.pool);
        let known = self.pools.iter().find(|(_, pool)| pool.of == of);
        let known = known.map(|(number, _)| *number);
        if said.closed {
            if let Some(number) = known {
                self.close_pool(number);
            }
            return Ok(());
        }
        if known.is_some() {
            return Err("a pool is opened twice".into());
        }
        if !(2..=MOST_SLOTS).contains(&said.slots)
            || !(1..=MOST_SLOT_BYTES).contains(&said.slot_bytes)
        {
            return Err("a pool has more or larger slots than are allowed, or too few".into());
        }
        // Of a batch that was refused, or of a device that is gone.
        let Some(device) = self.given_by(link, said.device) else {
            return Ok(());
        };
        let rules = self
            .devices
            .get(&device)
            .and_then(|device| device.rules.as_ref());
        let stream = rules.and_then(|rules| rules.streams.get(&said.stream));
        if stream.is_none_or(|stream| stream.delivery() != DeliveryClass::State) {
            return Err("a pool is of a stream that is no state".into());
        }
        self.close_pools(|pool| pool.device == device && pool.stream == said.stream);
        let own = self.pools.values().filter(|pool| pool.of.0 == link);
        if own.count() >= MOST_POOLS {
            return Err("more pools than the core takes".into());
        }
        self.last_pool += 1;
        let pool = Pool {
            of,
            device,
            stream: said.stream,
            slots: said.slots,
            slot_bytes: said.slot_bytes,
            told: BTreeSet::new(),
        };
        self.pools.insert(self.last_pool, pool);
        self.out.push(Out::Memory {
            pool: self.last_pool,
            of: Some(of),
        });
        Ok(())
    }

    /// Closes the pools for which this holds. What nobody was given of them is given to nobody.
    pub(crate) fn close_pools(&mut self, which: impl Fn(&Pool) -> bool) {
        let some = self.pools.iter().filter(|(_, pool)| which(pool));
        for number in some.map(|(number, _)| *number).collect::<Vec<_>>() {
            self.close_pool(number);
        }
    }

    /// Closes the pools of a part, or those of a device.
    pub(crate) fn close_pools_of(&mut self, link: Option<LinkId>, device: Option<u32>) {
        self.close_pools(|pool| Some(pool.of.0) == link || Some(pool.device) == device);
    }

    fn close_pool(&mut self, number: u32) {
        let Some(pool) = self.pools.remove(&number) else {
            return;
        };
        if let Some(device) = self.devices.get_mut(&pool.device) {
            let is_in_it = |event: &Event| event.slot.is_some_and(|slot| slot.pool == number);
            if device.latest.get(&pool.stream).is_some_and(is_in_it) {
                device.latest.remove(&pool.stream);
            }
        }
        for reader in pool.told {
            let closed = adam_link::Pool {
                pool: number,
                closed: true,
                ..adam_link::Pool::default()
            };
            self.send(reader, Lane::Sure, W::Pool(closed));
        }
        self.out.push(Out::Memory {
            pool: number,
            of: None,
        });
    }

    /// The slot of an event in the core's own words.
    pub(crate) fn slot_of(
        &self,
        link: LinkId,
        device: u32,
        event: &Event,
    ) -> Result<Option<Slot>, Breach> {
        let Some(slot) = event.slot else {
            return Ok(None);
        };
        let pool = self.pools.iter().find(|(_, pool)| {
            pool.of == (link, slot.pool) && pool.device == device && pool.stream == event.stream
        });
        let Some((number, pool)) = pool else {
            return Err("an event is in a pool that is not open for its stream".into());
        };
        if slot.slot >= pool.slots || slot.length > pool.slot_bytes {
            return Err("an event is in a slot that its pool does not have".into());
        }
        if self.is_used(*number, slot.slot) {
            return Err("an event is in a slot that was not free".into());
        }
        Ok(Some(Slot {
            pool: *number,
            ..slot
        }))
    }

    /// Somebody reads the slot, or the newest event is in it.
    fn is_used(&self, pool: u32, slot: u32) -> bool {
        let latest = self.pools.get(&pool).and_then(|of| {
            let device = self.devices.get(&of.device)?;
            device.latest.get(&of.stream)?.slot
        });
        latest.is_some_and(|latest| (latest.pool, latest.slot) == (pool, slot))
            || self
                .readings
                .values()
                .any(|reading| reading.held == Some((pool, slot)))
    }

    /// Lets the slot be written again when nobody needs it.
    pub(crate) fn free_slot(&mut self, pool: u32, slot: u32) {
        if self.is_used(pool, slot) {
            return;
        }
        // A pool that is closed is not written any more.
        if let Some((link, theirs)) = self.pools.get(&pool).map(|pool| pool.of) {
            let free = SlotFree { pool: theirs, slot };
            self.send(link, Lane::Sure, W::SlotFree(free));
        }
    }

    /// Gives an event to who uses the device. One in a pool waits until its reader has given back the one before,
    /// and only the newest waits.
    pub(crate) fn give(&mut self, reader: LinkId, lane: Lane, event: &Event) {
        let slot = event.slot;
        let has_pools = self.up(reader).is_some_and(|session| session.has_pools);
        let (Some(slot), true) = (slot, has_pools) else {
            let event = Event {
                slot: None,
                ..event.clone()
            };
            return self.send(reader, lane, W::Event(event));
        };
        let reading = self
            .readings
            .entry((reader, event.device, event.stream))
            .or_default();
        reading.waits = reading.held.is_some();
        if reading.waits {
            return;
        }
        reading.held = Some((slot.pool, slot.slot));
        if let Some(pool) = self.pools.get_mut(&slot.pool)
            && pool.told.insert(reader)
        {
            let open = adam_link::Pool {
                pool: slot.pool,
                device: pool.device,
                stream: pool.stream,
                slots: pool.slots,
                slot_bytes: pool.slot_bytes,
                closed: false,
            };
            self.send(reader, Lane::Sure, W::Pool(open));
        }
        // There is one at a time, so the way has nothing to drop.
        self.send(reader, Lane::Sure, W::Event(event.clone()));
    }

    /// A reader gives a slot back.
    pub(crate) fn slot_free(&mut self, link: LinkId, free: SlotFree) -> Result<(), Breach> {
        let slot = (free.pool, free.slot);
        let reading = self
            .readings
            .iter_mut()
            .find(|((reader, ..), reading)| *reader == link && reading.held == Some(slot));
        let Some((&(_, device, stream), reading)) = reading else {
            return Err("a slot is given back that the part does not have".into());
        };
        reading.held = None;
        if core::mem::take(&mut reading.waits) {
            let latest = self.devices.get(&device);
            if let Some(event) = latest
                .and_then(|device| device.latest.get(&stream))
                .cloned()
            {
                self.give(link, Lane::Newest, &event);
            }
        }
        self.free_slot(free.pool, free.slot);
        Ok(())
    }

    /// The session of a reader is over, and what it read is free.
    pub(crate) fn reader_gone(&mut self, link: LinkId) {
        for pool in self.pools.values_mut() {
            pool.told.remove(&link);
        }
        let mut held = Vec::new();
        self.readings.retain(|(reader, ..), reading| {
            let stays = *reader != link;
            if !stays {
                held.extend(reading.held);
            }
            stays
        });
        for (pool, slot) in held {
            self.free_slot(pool, slot);
        }
    }
}
