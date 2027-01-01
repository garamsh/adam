//! Lends the slots of shared memory: what a connection and a brain say of pools, and the way of a state
//! to the brain that reads it.

use std::os::fd::OwnedFd;

use adam_contract::core::v1beta1::StreamEvent;
use adam_contract::kind::DeliveryClass;
use adam_contract::pool::v1alpha1::{ClosePool, OpenPool, PoolClosed, ReturnSlot};
use adam_contract::plugin::v1beta1::core_to_plugin;

use super::session::Outgoing;
use super::streams::{key, key_of};
use super::{Core, to_plugin};
use crate::pools::Free;
use crate::queue::Class;

impl Core {
    pub(super) fn open_pool(&mut self, connection: &str, offer: OpenPool, file: Option<OwnedFd>) {
        let of = self
            .registry
            .stream(connection, offer.device_number, &offer.stream)
            .map(|of| of.delivery);
        // As with an event: a device that is gone, or a stream that its kind does not name, has no
        // reader.
        let Some(delivery) = of else {
            return;
        };
        if delivery != DeliveryClass::State {
            self.give_up_on(connection, "it opened a pool for a stream that is no state");
            return;
        }
        let older = self.pools.of_stream(offer.device_number, &offer.stream);
        match self.pools.open(connection, offer, file) {
            Ok(()) => {
                if let Some(older) = older {
                    self.pool_over(older);
                }
            }
            Err(reason) => self.give_up_on(connection, &reason),
        }
    }

    pub(super) fn close_pool(&mut self, connection: &str, close: &ClosePool) {
        // One that ended with its device, or with a newer pool, is not there.
        if let Some(pool) = self.pools.of_connection(connection, close.pool) {
            self.pool_over(pool);
        }
    }

    /// Closes the pools whose device is gone.
    pub(super) fn close_pools_without_device(&mut self) {
        let registry = &self.registry;
        for pool in self
            .pools
            .without_device(|number| registry.has_number(number))
        {
            self.pool_over(pool);
        }
    }

    /// No later event is in this pool, and one in it that no brain was given is given to none.
    fn pool_over(&mut self, pool: u64) {
        let Some((device, stream)) = self.pools.stream_with(pool) else {
            return;
        };
        self.forget_latest_in(pool, device, &stream);
        let key = key(device, &stream);
        for brain in self.pools.close(pool) {
            let held = self.pools.held_by(&brain, &key);
            if held.is_some_and(|slot| slot.pool == pool)
                && let Some(session) = self.session_of(&brain)
                && session.take_back_state(&key)
            {
                // Nothing of a closed pool is told as free.
                let _ = self.pools.take_from(&brain, &key);
            }
            self.tell_brain(
                &brain,
                core_to_plugin::Message::PoolClosed(PoolClosed { pool }),
            );
        }
    }

    /// Gives a brain that has the device the newest event of a stream of states. One that waits is
    /// replaced. A brain that still reads one gets it when it has given that back.
    pub(super) fn show(
        &mut self,
        brain: &str,
        event: StreamEvent,
        class: impl Fn(String) -> Class,
    ) {
        let stream = key_of(&event);
        let slot = event.slot;
        let message = to_plugin(core_to_plugin::Message::StreamEvent(event));
        let Some(session) = self.caught_up_session(brain) else {
            return;
        };
        if self.pools.held_by(brain, &stream).is_some() {
            if !session.replace_state(&stream, message) {
                self.pools.set_late(brain, &stream);
                return;
            }
            // Of the same pool: what waits of one that is closed is taken back.
            let free = self.pools.take_from(brain, &stream);
            if let Some(slot) = slot {
                self.pools.lend(brain, &stream, slot);
            }
            self.tell_free(free);
            return;
        }
        let opened = slot.and_then(|slot| self.pools.lend(brain, &stream, slot));
        let Some(session) = self.caught_up_session(brain) else {
            return;
        };
        if let Some((opened, file)) = opened {
            let opened = to_plugin(core_to_plugin::Message::PoolOpened(opened));
            let before = match class(stream.clone()) {
                Class::State(key) => Class::AmongStates(key),
                class => class,
            };
            session.send(before, Outgoing::with(opened, file));
        }
        session.send(class(stream), message);
    }

    pub(super) fn return_slot(&mut self, brain: &str, returned: ReturnSlot) {
        let held = self.pools.stream_of(brain, returned.pool, returned.slot);
        let Some(stream) = held else {
            self.give_up_on(brain, "it gave a slot back that it does not hold");
            return;
        };
        let free = self.pools.take_from(brain, &stream);
        if self.pools.take_late(brain, &stream)
            && let Some(event) = self.latest_by_key(&stream)
            && self.brain_has(brain, event.device_number)
        {
            self.show(brain, event, Class::State);
        }
        self.tell_free(free);
    }

    /// The session of a plugin is over: what it held is given back for it.
    pub(super) fn slots_of_session_over(&mut self, plugin: &str) {
        let free = self.pools.session_over(plugin);
        self.tell_free(free);
    }

    /// Tells the connections which slots are theirs again.
    pub(super) fn tell_free(&self, free: impl IntoIterator<Item = Free>) {
        for Free { connection, slot } in free {
            self.tell_connection(&connection, core_to_plugin::Message::SlotFree(slot));
        }
    }
}
