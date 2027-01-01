//! The events of the streams of devices, on their way from a connection to the brain that holds
//! the device.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::core::v1alpha1::{StreamEvent, Trust};
use adam_contract::kind::DeliveryClass;
use adam_contract::plugin::v1alpha1::{StreamPiece, core_to_plugin};

use super::{Core, to_plugin};
use crate::pools::Free;
use crate::queue::Class;

/// Most bytes of the data of one event.
const MOST_DATA: usize = 9 * 1024 * 1024;

/// What the core holds of the streams. None of it is on the disk.
pub(super) struct Streams {
    /// The streams of each connection, `<device>/<stream>`, whose content may be an instruction.
    pub trusted: BTreeMap<String, BTreeSet<String>>,
    /// The last event of each stream of the class state, for a brain that starts.
    latest: BTreeMap<(u64, String), Latest>,
}

struct Latest {
    connection: String,
    /// `<device>/<stream>`.
    named: String,
    event: StreamEvent,
}

impl Streams {
    pub fn new(trusted: BTreeMap<String, BTreeSet<String>>) -> Self {
        Self {
            trusted,
            latest: BTreeMap::new(),
        }
    }

    /// Whether the spec says that this stream may be an instruction. What a command prints never
    /// is, whatever the spec names.
    fn trust(&self, connection: &str, named: &str) -> Trust {
        let trusted = self
            .trusted
            .get(connection)
            .is_some_and(|trusted| trusted.contains(named));
        if trusted && !named.ends_with("/output") {
            Trust::Trusted
        } else {
            Trust::Untrusted
        }
    }
}

/// The key under which the events of one stream of a device wait for a brain.
pub(super) fn key_of(event: &StreamEvent) -> String {
    key(event.device_number, &event.stream)
}

pub(super) fn key(device: u64, stream: &str) -> String {
    format!("event:{device}/{stream}")
}

impl Core {
    pub(super) fn stream_piece(&mut self, connection: &str, piece: StreamPiece) {
        let Some(mut event) = piece.event else {
            return;
        };
        if event.data.len() > MOST_DATA {
            self.give_up_on(connection, "it sent an event of more than 9 MiB");
            return;
        }
        // A device that is gone, or a stream that its kind does not name, has no reader.
        let Some(of) = self
            .registry
            .stream(connection, event.device_number, &event.stream)
        else {
            return;
        };
        let (brain, delivery) = (of.brain.to_owned(), of.delivery);
        let named = format!("{}/{}", of.device, event.stream);
        event.trust = self.streams.trust(connection, &named).into();
        event.arrived_ns = self.now();
        event.slot = match self.pools.slot_of(connection, &event) {
            Ok(slot) => slot,
            Err(reason) => return self.give_up_on(connection, &reason),
        };
        let reads = self.brain_has(&brain, event.device_number);
        let class = match delivery {
            DeliveryClass::State => {
                let before = self.keep_latest(connection, named, &event);
                if reads {
                    self.show(&brain, event, Class::State);
                }
                self.tell_free(before);
                return;
            }
            DeliveryClass::Log => Class::Log,
            DeliveryClass::Stream | DeliveryClass::Unspecified => Class::Stream(key_of(&event)),
        };
        if reads && let Some(session) = self.caught_up_session(&brain) {
            let message = core_to_plugin::Message::StreamEvent(event);
            session.send(class, to_plugin(message));
        }
    }

    /// Keeps the last event of a stream of states. Returns the slot of the one before when that is free.
    fn keep_latest(
        &mut self,
        connection: &str,
        named: String,
        event: &StreamEvent,
    ) -> Option<Free> {
        let registry = &self.registry;
        self.streams
            .latest
            .retain(|(number, _), _| registry.has_number(*number));
        if let Some(slot) = event.slot {
            self.pools.hold(slot);
        }
        let held = (event.device_number, event.stream.clone());
        let latest = Latest {
            connection: connection.to_owned(),
            named,
            event: event.clone(),
        };
        let before = self.streams.latest.insert(held, latest)?;
        self.pools.release(before.event.slot?)
    }

    /// Forgets the last event of a stream when it is in this pool.
    pub(super) fn forget_latest_in(&mut self, pool: u64, device: u64, stream: &str) {
        let held = (device, stream.to_owned());
        let latest = self.streams.latest.get(&held);
        if latest
            .and_then(|latest| latest.event.slot)
            .is_some_and(|slot| slot.pool == pool)
        {
            self.streams.latest.remove(&held);
        }
    }

    /// The last event of the stream of states with this key.
    pub(super) fn latest_by_key(&self, key: &str) -> Option<StreamEvent> {
        let mut latest = self.streams.latest.values();
        let latest = latest.find(|latest| key_of(&latest.event) == key)?;
        Some(self.told_again(latest))
    }

    /// An event that is sent after the time it came, trusted by the spec as it is now.
    fn told_again(&self, latest: &Latest) -> StreamEvent {
        StreamEvent {
            trust: self.streams.trust(&latest.connection, &latest.named).into(),
            ..latest.event.clone()
        }
    }

    /// The last events of the state streams of these devices.
    pub(super) fn latest_of(&self, devices: &BTreeSet<u64>) -> Vec<StreamEvent> {
        self.streams
            .latest
            .iter()
            .filter(|((number, _), _)| devices.contains(number))
            .map(|(_, latest)| self.told_again(latest))
            .collect()
    }
}
