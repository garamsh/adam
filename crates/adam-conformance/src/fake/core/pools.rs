//! The pools of shared memory of the fake core, in the plainest form: who holds a slot is looked up in
//! what each brain was lent and in what is newest.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;

use adam_contract::core::v1beta1::StreamEvent;
use adam_contract::plugin::v1beta1::core_to_plugin::Message as ToPlugin;
use adam_contract::pool::v1alpha1::Slot;
use adam_contract::pool::v1alpha1::{OpenPool, PoolClosed, PoolOpened, SlotFree};
use adam_sdk::pool::{SPARE_SLOTS, check};

use super::Core;

/// How many brains read a stream.
pub const READERS: u32 = 1;

/// The name of a device, and of its stream.
pub type Stream = (String, String);

struct Pool {
    connection: String,
    number: u64,
    of: Stream,
    slots: u32,
    slot_bytes: u64,
    file: Arc<OwnedFd>,
}

/// What the core knows of them.
#[derive(Default)]
pub struct Pools {
    given: u64,
    last: BTreeMap<String, u64>,
    open: BTreeMap<u64, Pool>,
    told: BTreeSet<(String, u64)>,
    lent: BTreeMap<(String, Stream), Slot>,
    late: BTreeSet<(String, Stream)>,
}

impl Core {
    /// The name of the device that a connection gave this number.
    fn device_of(&self, connection: &str, number: u64) -> Option<String> {
        let units = self.units.values();
        units
            .filter(|unit| unit.plugin == connection)
            .flat_map(|unit| &unit.devices)
            .find(|device| device.number == number)
            .map(|device| device.name.clone())
    }

    pub(super) fn on_open_pool(&mut self, from: &str, offer: OpenPool, file: Option<OwnedFd>) {
        let Some(device) = self.device_of(from, offer.device_number) else {
            return;
        };
        let of = (device, offer.stream.clone());
        let last = self.pools.last.insert(from.to_owned(), offer.pool);
        let wrong = if offer.pool <= last.unwrap_or_default() {
            Some("a pool with a number that was used".to_owned())
        } else if offer.slots < READERS + SPARE_SLOTS {
            Some("a pool with too few slots".to_owned())
        } else {
            match &file {
                None => Some("a pool without its memory".to_owned()),
                Some(_) if self.faults.has("takes-any-memory") => None,
                Some(file) => check(file.as_fd(), offer.slots, offer.slot_bytes).err(),
            }
        };
        let (None, Some(file)) = (&wrong, file) else {
            return self.breaks(from, &wrong.unwrap_or_default());
        };
        let mut pools = self.pools.open.iter();
        let older = pools.find(|(_, pool)| pool.of == of).map(|(n, _)| *n);
        if let Some(older) = older {
            self.close_pool(older);
        }
        self.pools.given += 1;
        let pool = Pool {
            connection: from.to_owned(),
            number: offer.pool,
            of,
            slots: offer.slots,
            slot_bytes: offer.slot_bytes,
            file: Arc::new(file),
        };
        self.pools.open.insert(self.pools.given, pool);
    }

    fn pool_of(&self, connection: &str, number: u64) -> Option<(u64, &Pool)> {
        let mut pools = self.pools.open.iter();
        pools
            .find(|(_, pool)| pool.number == number && pool.connection == connection)
            .map(|(number, pool)| (*number, pool))
    }

    pub(super) fn on_close_pool(&mut self, from: &str, number: u64) {
        if let Some((pool, _)) = self.pool_of(from, number) {
            self.close_pool(pool);
        }
    }

    fn close_pool(&mut self, number: u64) {
        self.pools.open.remove(&number);
        self.latest
            .retain(|_, event| event.slot.is_none_or(|slot| slot.pool != number));
        let told = std::mem::take(&mut self.pools.told);
        let (closed, told) = told.into_iter().partition(|(_, of)| *of == number);
        self.pools.told = told;
        if self.faults.has("hides-the-end-of-a-pool") {
            return;
        }
        for (brain, pool) in closed {
            self.tell(&brain, ToPlugin::PoolClosed(PoolClosed { pool }));
        }
    }

    pub(super) fn close_pools_of(&mut self, device: &str) {
        let pools = self.pools.open.iter();
        let of_it: Vec<_> = pools
            .filter(|(_, pool)| pool.of.0 == device)
            .map(|(number, _)| *number)
            .collect();
        for number in of_it {
            self.close_pool(number);
        }
    }

    /// The slot of an event with the core's number of the pool, or how it breaks the contract.
    pub(super) fn slot_of(
        &self,
        from: &str,
        of: &Stream,
        event: &StreamEvent,
    ) -> Result<Option<Slot>, &'static str> {
        let Some(slot) = event.slot else {
            return Ok(None);
        };
        let Some((number, pool)) = self.pool_of(from, slot.pool).filter(|(_, p)| p.of == *of)
        else {
            return Err("an event in a pool that its stream does not have");
        };
        if slot.slot >= pool.slots || slot.length > pool.slot_bytes {
            return Err("an event that does not fit its pool");
        }
        let slot = Slot {
            pool: number,
            ..slot
        };
        if self.is_held(&slot) && !self.faults.has("takes-what-is-not-free") {
            return Err("an event in a slot that is not free");
        }
        Ok(Some(slot))
    }

    fn is_held(&self, slot: &Slot) -> bool {
        let newest = self.latest.values().filter_map(|event| event.slot);
        let mut held = newest.chain(self.pools.lent.values().copied());
        held.any(|held| (held.pool, held.slot) == (slot.pool, slot.slot))
    }

    /// Somebody let go of this slot.
    pub(super) fn look_free(&self, slot: Option<Slot>) {
        let Some(slot) = slot.filter(|slot| !self.is_held(slot)) else {
            return;
        };
        if let Some(pool) = self.pools.open.get(&slot.pool) {
            let free = SlotFree {
                pool: pool.number,
                slot: slot.slot,
            };
            self.tell(&pool.connection, ToPlugin::SlotFree(free));
        }
    }

    /// Gives a brain an event, or the newest later when it still holds one of the stream.
    pub(super) fn show(&mut self, brain: &str, of: &Stream, event: StreamEvent) {
        let reads = (brain.to_owned(), of.clone());
        if self.pools.lent.contains_key(&reads) && !self.faults.has("lends-every-picture") {
            self.pools.late.insert(reads);
            return;
        }
        // One that is not there is told of it when it starts.
        let started = self.start_of(brain).filter(|start| start.hello.is_some());
        let Some(link) = started.map(|start| start.link.clone()) else {
            return;
        };
        if let Some(slot) = event.slot
            && let Some(pool) = self.pools.open.get(&slot.pool)
        {
            self.pools.lent.insert(reads, slot);
            if self.pools.told.insert((brain.to_owned(), slot.pool)) {
                let opened = PoolOpened {
                    pool: slot.pool,
                    slots: pool.slots,
                    slot_bytes: pool.slot_bytes,
                };
                let file = Arc::clone(&pool.file);
                link.send_with(ToPlugin::PoolOpened(opened), Some(file));
            }
        }
        link.send(ToPlugin::StreamEvent(event));
    }

    pub(super) fn on_return(&mut self, brain: &str, pool: u64, slot: u32) {
        let mut lent = self.pools.lent.iter();
        let found =
            lent.find(|((by, _), held)| by == brain && (held.pool, held.slot) == (pool, slot));
        let Some((reads, _)) = found else {
            if !self.faults.has("takes-any-return") {
                self.breaks(brain, "a slot given back that it does not hold");
            }
            return;
        };
        let reads = reads.clone();
        let slot = self.pools.lent.remove(&reads);
        if self.pools.late.remove(&reads)
            && let Some(event) = self.latest.get(&reads.1).cloned()
            && self
                .devices_of(brain)
                .devices
                .iter()
                .any(|device| device.name == reads.1.0)
        {
            self.show(brain, &reads.1, event);
        }
        self.look_free(slot);
    }

    /// A start of a plugin is over.
    pub(super) fn slots_come_back(&mut self, plugin: &str) {
        self.pools.last.remove(plugin);
        self.pools.told.retain(|(brain, _)| brain != plugin);
        self.pools.late.retain(|(brain, _)| brain != plugin);
        let lent = std::mem::take(&mut self.pools.lent);
        let (its, lent): (BTreeMap<_, _>, _) = lent
            .into_iter()
            .partition(|((brain, _), _)| brain == plugin);
        self.pools.lent = lent;
        if self.faults.has("loses-what-a-dead-brain-held") {
            return;
        }
        for slot in its.into_values() {
            self.look_free(Some(slot));
        }
    }
}
