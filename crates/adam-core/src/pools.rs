//! Who holds which slot of the pools of shared memory (`docs/architecture/core.md`): the core holds the
//! newest event of a stream, and each brain at most one of a stream at a time. A slot goes back to its
//! connection when nobody holds it. What a slot holds is never looked at.

use std::collections::{BTreeMap, BTreeSet};
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;

use adam_contract::core::v1beta1::StreamEvent;
use adam_contract::pool::v1alpha1::Slot;
use adam_contract::pool::v1alpha1::{OpenPool, PoolOpened, SlotFree};
use adam_sdk::pool::{SPARE_SLOTS, check};

/// How many brains each hold a slot of one stream at the same time.
pub const SLOT_READERS: u32 = 1;

struct Pool {
    connection: String,
    /// The connection's number for it.
    number: u64,
    device: u64,
    stream: String,
    slots: u32,
    slot_bytes: u64,
    file: Arc<OwnedFd>,
    /// How many hold each slot that is held.
    held: BTreeMap<u32, usize>,
}

#[derive(Default)]
struct Reader {
    /// The pools that it was told of, and not yet that they are closed.
    told: BTreeSet<u64>,
    /// By the key of the stream: what it has not given back.
    holds: BTreeMap<String, Slot>,
    /// The streams that had a later event since.
    late: BTreeSet<String>,
}

/// A slot that is its connection's again.
#[derive(Debug, PartialEq, Eq)]
pub struct Free {
    /// Whose it is.
    pub connection: String,
    /// What the connection is told.
    pub slot: SlotFree,
}

/// All pools of a run.
#[derive(Default)]
pub struct Pools {
    open: BTreeMap<u64, Pool>,
    /// The number given out last.
    given: u64,
    /// The number that each connection gave out last.
    last: BTreeMap<String, u64>,
    readers: BTreeMap<String, Reader>,
}

impl Pools {
    /// Takes a pool of a connection.
    ///
    /// # Errors
    ///
    /// How it breaks the contract.
    pub fn open(
        &mut self,
        connection: &str,
        offer: OpenPool,
        file: Option<OwnedFd>,
    ) -> Result<(), String> {
        let last = self.last.entry(connection.to_owned()).or_default();
        if offer.pool <= *last {
            return Err(format!("it used the number {} of a pool again", offer.pool));
        }
        *last = offer.pool;
        let file = file.ok_or("it opened a pool without its memory")?;
        if offer.slots < SLOT_READERS + SPARE_SLOTS {
            return Err(format!("it opened a pool of only {} slots", offer.slots));
        }
        check(file.as_fd(), offer.slots, offer.slot_bytes)?;
        self.given += 1;
        let pool = Pool {
            connection: connection.to_owned(),
            number: offer.pool,
            device: offer.device_number,
            stream: offer.stream,
            slots: offer.slots,
            slot_bytes: offer.slot_bytes,
            file: Arc::new(file),
            held: BTreeMap::new(),
        };
        self.open.insert(self.given, pool);
        Ok(())
    }

    /// The pool that a stream has.
    pub fn of_stream(&self, device: u64, stream: &str) -> Option<u64> {
        let mut pools = self.open.iter();
        pools
            .find(|(_, pool)| pool.device == device && pool.stream == stream)
            .map(|(&number, _)| number)
    }

    /// The device and the stream that have this pool.
    pub fn stream_with(&self, pool: u64) -> Option<(u64, String)> {
        let pool = self.open.get(&pool)?;
        Some((pool.device, pool.stream.clone()))
    }

    /// The pool that a connection gave this number.
    pub fn of_connection(&self, connection: &str, number: u64) -> Option<u64> {
        let mut pools = self.open.iter();
        pools
            .find(|(_, pool)| pool.number == number && pool.connection == connection)
            .map(|(&number, _)| number)
    }

    /// The pools whose device is none of those that live.
    pub fn without_device(&self, lives: impl Fn(u64) -> bool) -> Vec<u64> {
        let pools = self.open.iter();
        pools
            .filter(|(_, pool)| !lives(pool.device))
            .map(|(&number, _)| number)
            .collect()
    }

    /// The slot that an event of a connection names, with the core's number of the pool.
    ///
    /// # Errors
    ///
    /// How it breaks the contract.
    pub fn slot_of(&self, connection: &str, event: &StreamEvent) -> Result<Option<Slot>, String> {
        let Some(slot) = event.slot else {
            return Ok(None);
        };
        let of = self.of_connection(connection, slot.pool);
        let (number, pool) = of
            .and_then(|number| Some((number, self.open.get(&number)?)))
            .filter(|(_, pool)| pool.device == event.device_number && pool.stream == event.stream)
            .ok_or("it sent an event in a pool that the stream does not have")?;
        if slot.slot >= pool.slots || slot.length > pool.slot_bytes {
            return Err("it sent an event that does not fit the slots of its pool".to_owned());
        }
        if pool.held.contains_key(&slot.slot) {
            return Err("it wrote into a slot that was not free".to_owned());
        }
        Ok(Some(Slot {
            pool: number,
            ..slot
        }))
    }

    /// Somebody more holds the slot.
    pub fn hold(&mut self, slot: Slot) {
        if let Some(pool) = self.open.get_mut(&slot.pool) {
            *pool.held.entry(slot.slot).or_default() += 1;
        }
    }

    /// Somebody holds the slot no more. Returns it when that was the last one. Nothing is written into
    /// a closed pool any more, so nothing of it is free.
    #[must_use]
    pub fn release(&mut self, slot: Slot) -> Option<Free> {
        let pool = self.open.get_mut(&slot.pool)?;
        let held = pool.held.get_mut(&slot.slot)?;
        *held -= 1;
        if *held > 0 {
            return None;
        }
        pool.held.remove(&slot.slot);
        Some(Free {
            connection: pool.connection.clone(),
            slot: SlotFree {
                pool: pool.number,
                slot: slot.slot,
            },
        })
    }

    /// What a brain holds of a stream.
    pub fn held_by(&self, brain: &str, stream: &str) -> Option<Slot> {
        self.readers.get(brain)?.holds.get(stream).copied()
    }

    /// Lends a slot to a brain, which holds none of the stream. Returns the pool that it has to be told of
    /// before.
    pub fn lend(
        &mut self,
        brain: &str,
        stream: &str,
        slot: Slot,
    ) -> Option<(PoolOpened, Arc<OwnedFd>)> {
        self.hold(slot);
        let reader = self.readers.entry(brain.to_owned()).or_default();
        reader.holds.insert(stream.to_owned(), slot);
        let pool = self.open.get(&slot.pool)?;
        reader.told.insert(slot.pool).then(|| {
            let opened = PoolOpened {
                pool: slot.pool,
                slots: pool.slots,
                slot_bytes: pool.slot_bytes,
            };
            (opened, Arc::clone(&pool.file))
        })
    }

    /// A brain holds a stream's slot no more.
    #[must_use]
    pub fn take_from(&mut self, brain: &str, stream: &str) -> Option<Free> {
        let slot = self.readers.get_mut(brain)?.holds.remove(stream)?;
        self.release(slot)
    }

    /// The stream that a brain holds this slot of.
    pub fn stream_of(&self, brain: &str, pool: u64, slot: u32) -> Option<String> {
        let mut holds = self.readers.get(brain)?.holds.iter();
        holds
            .find(|(_, held)| held.pool == pool && held.slot == slot)
            .map(|(stream, _)| stream.clone())
    }

    /// A stream has an event that the brain, which still holds one, was not given.
    pub fn set_late(&mut self, brain: &str, stream: &str) {
        if let Some(reader) = self.readers.get_mut(brain) {
            reader.late.insert(stream.to_owned());
        }
    }

    /// Whether the stream had one since the brain was given what it held, which it is asked for once.
    pub fn take_late(&mut self, brain: &str, stream: &str) -> bool {
        self.readers
            .get_mut(brain)
            .is_some_and(|reader| reader.late.remove(stream))
    }

    /// Closes a pool, and returns the brains that were told of it. What they hold of it stays theirs.
    pub fn close(&mut self, number: u64) -> Vec<String> {
        self.open.remove(&number);
        let readers = self.readers.iter_mut();
        readers
            .filter_map(|(name, reader)| reader.told.remove(&number).then(|| name.clone()))
            .collect()
    }

    /// The session of a plugin is over, and with it all that it holds as a brain.
    #[must_use]
    pub fn session_over(&mut self, plugin: &str) -> Vec<Free> {
        self.last.remove(plugin);
        let reader = self.readers.remove(plugin).unwrap_or_default();
        let holds = reader.holds.into_values();
        holds.filter_map(|slot| self.release(slot)).collect()
    }
}

#[cfg(test)]
mod tests {
    use adam_sdk::pool::Pool as Memory;

    use super::*;

    fn offer(number: u64) -> (OpenPool, Option<OwnedFd>) {
        let memory = Memory::new(number, SLOT_READERS, 100).unwrap();
        let (offer, file) = memory.offer(7, "picture").unwrap();
        (offer, Some(file))
    }

    fn opened() -> Pools {
        let mut pools = Pools::default();
        let (offer, file) = offer(5);
        pools.open("screen", offer, file).unwrap();
        pools
    }

    fn event(pool: u64, slot: u32, length: u64) -> StreamEvent {
        StreamEvent {
            device_number: 7,
            stream: "picture".to_owned(),
            slot: Some(Slot { pool, slot, length }),
            ..StreamEvent::default()
        }
    }

    fn free(slot: u32) -> Option<Free> {
        Some(Free {
            connection: "screen".to_owned(),
            slot: SlotFree { pool: 5, slot },
        })
    }

    #[test]
    fn a_slot_is_free_when_the_last_one_who_held_it_gives_it_back() {
        let mut pools = opened();
        let slot = pools.slot_of("screen", &event(5, 2, 100)).unwrap().unwrap();
        pools.hold(slot);
        assert!(pools.lend("brain", "s", slot).is_some());
        assert!(pools.slot_of("screen", &event(5, 2, 1)).is_err());
        assert_eq!(pools.release(slot), None);
        assert_eq!(pools.take_from("brain", "s"), free(2));
        assert_eq!(pools.take_from("brain", "s"), None);
        assert!(pools.slot_of("screen", &event(5, 2, 1)).is_ok());
    }

    #[test]
    fn a_brain_is_told_of_a_pool_once() {
        let mut pools = opened();
        let slot = pools.slot_of("screen", &event(5, 0, 1)).unwrap().unwrap();
        let (told, _) = pools.lend("brain", "s", slot).unwrap();
        assert_eq!(
            (told.pool, told.slots, told.slot_bytes),
            (slot.pool, 3, 100)
        );
        assert_eq!(pools.take_from("brain", "s"), free(0));
        assert!(pools.lend("brain", "s", slot).is_none());
        assert!(pools.lend("next", "s", slot).is_some());
        assert_eq!(pools.close(slot.pool), ["brain", "next"]);
    }

    #[test]
    fn what_a_brain_held_comes_back_with_its_end() {
        let mut pools = opened();
        let slot = pools.slot_of("screen", &event(5, 1, 1)).unwrap().unwrap();
        let _ = pools.lend("brain", "s", slot);
        assert_eq!(pools.session_over("brain"), Vec::from_iter(free(1)));
        assert_eq!(pools.stream_of("brain", slot.pool, 1), None);
    }

    #[test]
    fn nothing_of_a_closed_pool_is_free_and_its_reader_keeps_what_it_holds() {
        let mut pools = opened();
        let slot = pools.slot_of("screen", &event(5, 1, 1)).unwrap().unwrap();
        let _ = pools.lend("brain", "s", slot);
        assert_eq!(pools.close(slot.pool), ["brain"]);
        assert_eq!(pools.stream_of("brain", slot.pool, 1).unwrap(), "s");
        assert_eq!(pools.take_from("brain", "s"), None);
        assert!(pools.slot_of("screen", &event(5, 0, 1)).is_err());
    }

    #[test]
    fn what_breaks_the_contract_is_named() {
        let mut pools = opened();
        for (wrong, event) in [
            ("no such pool", event(4, 0, 1)),
            ("no such slot", event(5, 3, 1)),
            ("too long", event(5, 0, 101)),
            (
                "another device",
                StreamEvent {
                    device_number: 8,
                    ..event(5, 0, 1)
                },
            ),
            (
                "another stream",
                StreamEvent {
                    stream: "state".to_owned(),
                    ..event(5, 0, 1)
                },
            ),
        ] {
            assert!(pools.slot_of("screen", &event).is_err(), "{wrong}");
        }
        assert!(pools.slot_of("other", &event(5, 0, 1)).is_err());

        let (again, file) = offer(5);
        assert!(pools.open("screen", again.clone(), file).is_err());
        assert!(pools.open("host", again, None).is_err());
        let (mut few, file) = offer(6);
        few.slots = 2;
        assert!(pools.open("screen", few, file).is_err());
        let (mut long, file) = offer(7);
        long.slot_bytes = 2000;
        assert!(pools.open("screen", long, file).is_err());
    }
}
