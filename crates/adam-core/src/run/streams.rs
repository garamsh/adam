//! The events of the streams of devices, on their way from a connection to the brain that holds
//! the device.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::core::v1alpha1::{StreamEvent, Trust};
use adam_contract::kind::DeliveryClass;
use adam_contract::plugin::v1alpha1::{StreamPiece, core_to_plugin};

use super::{Core, to_plugin};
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
    format!("event:{}/{}", event.device_number, event.stream)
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
        let named = format!("{}/{}", of.device, event.stream);
        event.trust = self.streams.trust(connection, &named).into();
        event.arrived_ns = self.now();
        let brain = of.brain.to_owned();
        let key = key_of(&event);
        let class = match of.delivery {
            DeliveryClass::State => {
                let registry = &self.registry;
                self.streams
                    .latest
                    .retain(|(number, _), _| registry.has_number(*number));
                let held = (event.device_number, event.stream.clone());
                let latest = Latest {
                    connection: connection.to_owned(),
                    named,
                    event: event.clone(),
                };
                self.streams.latest.insert(held, latest);
                Class::State(key)
            }
            DeliveryClass::Log => Class::Log,
            DeliveryClass::Stream | DeliveryClass::Unspecified => Class::Stream(key),
        };
        let number = event.device_number;
        if let Some(session) = self.caught_up_session(&brain)
            && self.brain_has(&brain, number)
        {
            let message = core_to_plugin::Message::StreamEvent(event);
            session.send(class, to_plugin(message));
        }
    }

    /// The last events of the state streams of these devices.
    pub(super) fn latest_of(&self, devices: &BTreeSet<u64>) -> Vec<StreamEvent> {
        self.streams
            .latest
            .iter()
            .filter(|((number, _), _)| devices.contains(number))
            .map(|(_, latest)| StreamEvent {
                // By the spec as it is now.
                trust: self.streams.trust(&latest.connection, &latest.named).into(),
                ..latest.event.clone()
            })
            .collect()
    }
}
