//! Pools of slots in shared memory, in which what is too large to be copied stays: the side that writes
//! them, the side that reads them, and the look at the memory that the core takes for all readers
//! (ADR 0026).

use std::io;
use std::ops::Deref;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;
use std::sync::Arc;

use adam_contract::core::v1alpha1::Slot;
use adam_contract::plugin::v1alpha1::{OpenPool, PoolOpened, ReturnSlot};
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, ftruncate};
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use tokio::sync::mpsc;

/// Slots that a pool needs beside one for each reader: for the newest event, which the core holds, and
/// for the one that is written.
pub const SPARE_SLOTS: u32 = 2;
/// Most slots of a pool.
pub const MOST_SLOTS: u32 = 64;
/// Most bytes of a slot.
pub const MOST_SLOT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// What the memory of a pool has to be sealed against.
const SEALS: SealFlags = SealFlags::GROW
    .union(SealFlags::SHRINK)
    .union(SealFlags::FUTURE_WRITE)
    .union(SealFlags::SEAL);

/// Looks at the memory of a pool for those who will read it. One that could become shorter would end a
/// reader with a signal.
///
/// # Errors
///
/// Why it is not the memory of such a pool, in one sentence.
pub fn check(file: BorrowedFd<'_>, slots: u32, slot_bytes: u64) -> Result<(), String> {
    if !(1..=MOST_SLOTS).contains(&slots) || !(1..=MOST_SLOT_BYTES).contains(&slot_bytes) {
        return Err(format!(
            "a pool cannot have {slots} slots of {slot_bytes} bytes"
        ));
    }
    let seals = fcntl_get_seals(file).map_err(|_| "the memory of a pool cannot be sealed")?;
    if !seals.contains(SEALS) {
        return Err("the memory of a pool is not sealed".to_owned());
    }
    let length = fstat(file)
        .map_err(|error| format!("the memory of a pool cannot be looked at: {error}"))?
        .st_size;
    if u64::try_from(length).is_ok_and(|length| length >= u64::from(slots) * slot_bytes) {
        Ok(())
    } else {
        Err("the memory of a pool is shorter than its slots".to_owned())
    }
}

/// Shared memory that is mapped here.
#[derive(Debug)]
struct Memory {
    start: NonNull<u8>,
    length: usize,
}

// SAFETY: the memory belongs to this value alone in this process, and is unmapped when it is dropped.
#[expect(unsafe_code, reason = "the pointer is to memory of its own")]
unsafe impl Send for Memory {}
// SAFETY: through a shared reference it is only read.
#[expect(unsafe_code, reason = "the pointer is to memory of its own")]
unsafe impl Sync for Memory {}

impl Memory {
    fn map(file: BorrowedFd<'_>, length: usize, rights: ProtFlags) -> io::Result<Self> {
        // SAFETY: the kernel chooses a place where nothing is, so no memory of this process changes.
        #[expect(unsafe_code, reason = "no safe call maps a file")]
        let start = unsafe {
            mmap(
                std::ptr::null_mut(),
                length,
                rights,
                MapFlags::SHARED,
                file,
                0,
            )
        }?;
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::InvalidInput)?;
        Ok(Self { start, length })
    }

    fn slice(&self, from: usize, length: usize) -> &[u8] {
        assert!(from <= self.length && length <= self.length - from);
        // SAFETY: the range is inside the mapping, which lives as long as `self`, and the memory is sealed
        // against a shorter length. Nobody writes into a slot that is lent: the core tells the connection
        // when it is free.
        #[expect(unsafe_code, reason = "no safe call gives the bytes of a mapping")]
        unsafe {
            std::slice::from_raw_parts(self.start.as_ptr().add(from), length)
        }
    }

    fn slice_mut(&mut self, from: usize, length: usize) -> &mut [u8] {
        assert!(from <= self.length && length <= self.length - from);
        // SAFETY: as in `slice`; the mapping may be written, and nobody reads a slot that is free.
        #[expect(unsafe_code, reason = "no safe call gives the bytes of a mapping")]
        unsafe {
            std::slice::from_raw_parts_mut(self.start.as_ptr().add(from), length)
        }
    }
}

impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: what `map` mapped, and every borrow of it is over.
        #[expect(unsafe_code, reason = "no safe call unmaps")]
        let unmapped = unsafe { munmap(self.start.as_ptr().cast(), self.length) };
        debug_assert!(unmapped.is_ok(), "{unmapped:?}");
    }
}

/// How many bytes the slots have together.
fn length_of(slots: u32, slot_bytes: u64) -> io::Result<usize> {
    u64::from(slots)
        .checked_mul(slot_bytes)
        .and_then(|length| usize::try_from(length).ok())
        .ok_or_else(|| io::ErrorKind::InvalidInput.into())
}

/// A pool on the side of the connection, which writes it.
#[derive(Debug)]
pub struct Pool {
    number: u64,
    file: OwnedFd,
    memory: Memory,
    slot_bytes: usize,
    /// Which slots are lent.
    lent: Vec<bool>,
}

impl Pool {
    /// A pool for this many readers (`UnitRegistered.slot_readers`), under a number that the connection
    /// has not used.
    pub fn new(number: u64, readers: u32, slot_bytes: usize) -> io::Result<Self> {
        let slots = readers.max(1).saturating_add(SPARE_SLOTS).min(MOST_SLOTS);
        let bytes = u64::try_from(slot_bytes).map_err(|_| io::ErrorKind::InvalidInput)?;
        let length = length_of(slots, bytes)?;
        let file =
            rustix::fs::memfd_create("adam-pool", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
        ftruncate(&file, length as u64)?;
        // Before the seal, which keeps only mappings out that come later.
        let memory = Memory::map(file.as_fd(), length, ProtFlags::READ | ProtFlags::WRITE)?;
        fcntl_add_seals(&file, SEALS)?;
        Ok(Self {
            number,
            file,
            memory,
            slot_bytes,
            lent: vec![false; slots as usize],
        })
    }

    /// The message and the open file that hand it over, for [`Outbox::open_pool`].
    ///
    /// [`Outbox::open_pool`]: crate::session::Outbox::open_pool
    pub fn offer(&self, device_number: u64, stream: &str) -> io::Result<(OpenPool, OwnedFd)> {
        let message = OpenPool {
            pool: self.number,
            device_number,
            stream: stream.to_owned(),
            slots: self.lent.len() as u32,
            slot_bytes: self.slot_bytes as u64,
        };
        Ok((message, self.file.try_clone()?))
    }

    /// The connection's number for it.
    pub fn number(&self) -> u64 {
        self.number
    }

    /// Has a free slot filled, and lends it with the event that names it. Returns nothing when none is
    /// free: the connection leaves this one out. `fill` says how many bytes it wrote.
    pub fn write(&mut self, fill: impl FnOnce(&mut [u8]) -> usize) -> Option<Slot> {
        let slot = self.lent.iter().position(|lent| !lent)?;
        let bytes = self
            .memory
            .slice_mut(slot * self.slot_bytes, self.slot_bytes);
        let length = fill(bytes).min(self.slot_bytes);
        self.lent[slot] = true;
        Some(Slot {
            pool: self.number,
            slot: slot as u32,
            length: length as u64,
        })
    }

    /// The bytes of a slot that it wrote.
    pub fn written(&self, slot: &Slot) -> &[u8] {
        self.memory.slice(
            slot.slot as usize * self.slot_bytes,
            (slot.length as usize).min(self.slot_bytes),
        )
    }

    /// The core says that nobody reads this slot any more (`SlotFree`).
    pub fn freed(&mut self, slot: u32) {
        if let Some(lent) = self.lent.get_mut(slot as usize) {
            *lent = false;
        }
    }
}

/// A pool on the side of the brain, which reads it.
#[derive(Debug)]
pub(crate) struct Opened {
    memory: Memory,
    slots: u32,
    slot_bytes: u64,
}

impl Opened {
    pub(crate) fn map(opened: &PoolOpened, file: &OwnedFd) -> io::Result<Self> {
        let length = length_of(opened.slots, opened.slot_bytes)?;
        Ok(Self {
            memory: Memory::map(file.as_fd(), length, ProtFlags::READ)?,
            slots: opened.slots,
            slot_bytes: opened.slot_bytes,
        })
    }

    /// The slot that an event names, or nothing when the pool has no such slot.
    pub(crate) fn lend(self: &Arc<Self>, slot: &Slot, returns: &Returns) -> Option<Lent> {
        let fits = slot.slot < self.slots && slot.length <= self.slot_bytes;
        fits.then(|| {
            Lent(Arc::new(Held {
                pool: Arc::clone(self),
                from: (u64::from(slot.slot) * self.slot_bytes) as usize,
                length: slot.length as usize,
                slot: ReturnSlot {
                    pool: slot.pool,
                    slot: slot.slot,
                },
                returns: returns.clone(),
            }))
        })
    }
}

/// Where the slots that were read go.
pub(crate) type Returns = mpsc::UnboundedSender<ReturnSlot>;

/// The bytes of a slot that the core lent with an event, where the connection wrote them. The slot goes
/// back when the last clone of this is dropped, and only then the next event of the stream comes.
#[derive(Clone, Debug)]
pub struct Lent(Arc<Held>);

#[derive(Debug)]
struct Held {
    pool: Arc<Opened>,
    from: usize,
    length: usize,
    slot: ReturnSlot,
    returns: Returns,
}

impl Deref for Lent {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.0.pool.memory.slice(self.0.from, self.0.length)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // Without a session there is nobody to give it back to.
        let _ = self.returns.send(self.slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(pool: &Pool) -> Arc<Opened> {
        let (offer, file) = pool.offer(1, "picture").unwrap();
        check(file.as_fd(), offer.slots, offer.slot_bytes).unwrap();
        let opened = PoolOpened {
            pool: 7,
            slots: offer.slots,
            slot_bytes: offer.slot_bytes,
        };
        Arc::new(Opened::map(&opened, &file).unwrap())
    }

    #[test]
    fn a_reader_sees_what_is_written_where_it_was_written() {
        let mut pool = Pool::new(1, 1, 10_000).unwrap();
        let opened = opened(&pool);
        let (returns, mut returned) = mpsc::unbounded_channel();

        pool.write(|bytes| bytes.len()).unwrap();
        let slot = pool.write(|bytes| {
            bytes[..3].copy_from_slice(b"two");
            3
        });
        let slot = Slot {
            pool: 7,
            ..slot.unwrap()
        };
        let lent = opened.lend(&slot, &returns).unwrap();
        assert_eq!(&*lent, b"two");

        let other = lent.clone();
        drop(lent);
        assert!(returned.try_recv().is_err(), "it is still read");
        drop(other);
        assert_eq!(
            returned.try_recv().unwrap(),
            ReturnSlot { pool: 7, slot: 1 }
        );
    }

    #[test]
    fn a_slot_is_written_again_only_when_it_is_free() {
        let mut pool = Pool::new(1, 1, 8).unwrap();
        let slots: Vec<_> = (0..4)
            .map(|number| {
                pool.write(|bytes| {
                    bytes[0] = number;
                    1
                })
            })
            .collect();
        assert!(slots[..3].iter().all(Option::is_some));
        assert_eq!(slots[3], None);

        pool.freed(1);
        let again = pool.write(|_| 1).unwrap();
        assert_eq!(again.slot, 1);
        assert_eq!(pool.written(slots[2].as_ref().unwrap()), [2]);
    }

    #[test]
    fn a_slot_that_the_pool_does_not_have_is_not_lent() {
        let opened = opened(&Pool::new(1, 1, 8).unwrap());
        let (returns, _returned) = mpsc::unbounded_channel();
        let slot = |slot, length| Slot {
            pool: 7,
            slot,
            length,
        };
        assert!(opened.lend(&slot(3, 1), &returns).is_none());
        assert!(opened.lend(&slot(0, 9), &returns).is_none());
        assert!(opened.lend(&slot(2, 8), &returns).is_some());
    }

    #[test]
    fn memory_that_could_change_under_a_reader_is_no_pool() {
        let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
        let memory = |length, seals| {
            let file = rustix::fs::memfd_create("test", flags).unwrap();
            ftruncate(&file, length).unwrap();
            fcntl_add_seals(&file, seals).unwrap();
            file
        };
        let sealed = memory(30, SEALS);
        assert_eq!(check(sealed.as_fd(), 3, 10), Ok(()));
        for (file, slots, slot_bytes) in [
            (memory(29, SEALS), 3, 10),
            (memory(30, SEALS.difference(SealFlags::SHRINK)), 3, 10),
            (memory(30, SEALS.difference(SealFlags::FUTURE_WRITE)), 3, 10),
            (memory(30, SEALS), 0, 10),
            (memory(30, SEALS), 3, 0),
            (memory(30, SEALS), 3, u64::MAX),
            (memory(30, SEALS), MOST_SLOTS + 1, 0),
        ] {
            assert!(check(file.as_fd(), slots, slot_bytes).is_err());
        }
        let ordinary = std::fs::File::open("/proc/self/exe").unwrap();
        assert!(check(ordinary.as_fd(), 1, 1).is_err());
    }

    #[test]
    fn a_reader_cannot_write_into_a_pool() {
        let pool = Pool::new(1, 1, 8).unwrap();
        let rights = ProtFlags::READ | ProtFlags::WRITE;
        assert!(Memory::map(pool.file.as_fd(), 8, rights).is_err());
    }
}
