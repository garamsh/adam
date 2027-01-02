//! Kinds, devices, units and what a device shows.

use std::sync::Arc;

use adam_contract::core::v1beta1 as wire;
use adam_contract::kind::{Package, PackageError};
use bytes::Bytes;

use crate::pool::Lent;

/// Why a kind cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum KindError {
    /// Its package cannot be read.
    #[error(transparent)]
    Package(#[from] PackageError),
    /// This release has no common kind of that name.
    #[error("no common kind `{0}`")]
    NotCommon(String),
}

/// One version of a kind that a part speaks.
#[derive(Clone, Debug)]
pub struct Kind(pub(crate) Arc<Package>);

impl Kind {
    /// A common kind, by its name.
    ///
    /// # Errors
    ///
    /// When this release has none of that name.
    pub fn common(name: &str) -> Result<Self, KindError> {
        let mut all = Package::common()?.into_iter();
        let found = all.find(|package| package.version.name == name);
        let found = found.ok_or_else(|| KindError::NotCommon(name.to_owned()))?;
        Ok(Self(Arc::new(found)))
    }

    /// A kind of one's own, from the bytes of its package.
    ///
    /// # Errors
    ///
    /// When they are no package.
    pub fn parse(bytes: &[u8]) -> Result<Self, KindError> {
        Ok(Self(Arc::new(Package::parse(bytes)?)))
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.0.version.name
    }
}

/// What a device can be asked at once, and what it does when nobody is at the other end
/// (`DeviceLimits` of the contract says what each means). The default is a device that does not move.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct Limits {
    pub watchdog_ms: u64,
    pub neutral: String,
    pub must_rearm: bool,
    pub max_open_actions: u32,
    pub max_ahead: u64,
}

impl Limits {
    pub(crate) fn into_wire(self) -> wire::DeviceLimits {
        wire::DeviceLimits {
            watchdog_ms: self.watchdog_ms,
            neutral: self.neutral,
            must_rearm: self.must_rearm,
            max_open_actions: self.max_open_actions,
            max_ahead: self.max_ahead,
        }
    }

    fn from_wire(limits: wire::DeviceLimits) -> Self {
        Self {
            watchdog_ms: limits.watchdog_ms,
            neutral: limits.neutral,
            must_rearm: limits.must_rearm,
            max_open_actions: limits.max_open_actions,
            max_ahead: limits.max_ahead,
        }
    }
}

/// A device that a connection offers with its unit.
#[derive(Clone, Debug, Default)]
pub struct Offer {
    /// `<unit>.<device>`: the name of the unit, a dot, and its own within the unit.
    pub name: String,
    /// The name of one of the kinds the connection said it speaks.
    pub kind: String,
    /// The kind's values message, serialized.
    pub values: Bytes,
    /// Its limits.
    pub limits: Limits,
    /// Action types lasting on this device beyond what the kind says.
    pub more_lasting: Vec<String>,
    /// The `name` of the device that it is seen on, or empty.
    pub seen_on: String,
    /// The generation its events begin with.
    pub generation: u64,
}

/// Where what runs on a unit can get to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// A box of the body.
    InBox,
    /// A computer that is not this one.
    Elsewhere,
    /// This machine.
    ThisMachine,
}

/// One thing, with its devices.
#[derive(Clone, Debug)]
pub struct Unit {
    /// Its name within the connection.
    pub name: String,
    /// The thing's own identity, or empty where it has none.
    pub own: String,
    /// At least 16 random bytes kept where the thing keeps its memory of past actions, or empty.
    pub mark: Bytes,
    /// Where what runs on it can get to.
    pub reach: Reach,
    /// Its devices.
    pub devices: Vec<Offer>,
}

/// One device as a brain sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Lives for one run of the core.
    pub number: u64,
    /// `<connection>.<device>` or `<connection>.<unit>.<device>`.
    pub name: String,
    /// The unit it belongs to.
    pub unit: String,
    /// The name of its kind.
    pub kind: String,
    /// The kind's values message, serialized.
    pub values: Bytes,
    /// Its limits.
    pub limits: Limits,
    /// Action types lasting on this device beyond what the kind says.
    pub more_lasting: Vec<String>,
    /// Name of the device it is seen on, or empty.
    pub seen_on: String,
    /// The present epoch.
    pub epoch: u64,
    /// Whether the core takes new actions for it now.
    pub reachable: bool,
}

impl Device {
    pub(crate) fn from_wire(device: wire::Device) -> Self {
        Self {
            number: device.number,
            name: device.name,
            unit: device.unit,
            kind: device.kind.unwrap_or_default().name,
            values: device.values,
            limits: Limits::from_wire(device.limits.unwrap_or_default()),
            more_lasting: device.more_lasting,
            seen_on: device.seen_on,
            epoch: device.epoch,
            reachable: device.reachable,
        }
    }
}

/// One event of a stream of a device.
#[derive(Debug, Default)]
pub struct Observation {
    /// Number of the device.
    pub device_number: u64,
    /// The kind's name for the stream.
    pub stream: String,
    /// One more with each event of this stream.
    pub sequence: u64,
    /// When it happened.
    pub happened_ns: i64,
    /// Name of the clock `happened_ns` is on. Empty: the body's.
    pub clock: String,
    /// Raised when what was seen before no longer holds.
    pub generation: u64,
    /// The actions and inputs that led to it.
    pub causes: Vec<String>,
    /// Whether what it brings may be an instruction. The core says it; a connection's word is
    /// dropped.
    pub trusted: bool,
    /// The kind's message for the stream, serialized.
    pub data: Bytes,
    /// What is too large to be copied, such as the pixels of a picture. Given back when dropped.
    pub lent: Option<Lent>,
}

impl Observation {
    pub(crate) fn from_wire(event: wire::StreamEvent, lent: Option<Lent>) -> Self {
        let trusted = event.trust() == wire::Trust::Trusted;
        Self {
            device_number: event.device_number,
            stream: event.stream,
            sequence: event.sequence,
            happened_ns: event.happened_ns,
            clock: event.clock,
            generation: event.generation,
            causes: event.causes,
            trusted,
            data: event.data,
            lent,
        }
    }

    pub(crate) fn into_wire(self) -> wire::StreamEvent {
        wire::StreamEvent {
            device_number: self.device_number,
            stream: self.stream,
            sequence: self.sequence,
            happened_ns: self.happened_ns,
            clock: self.clock,
            generation: self.generation,
            causes: self.causes,
            data: self.data,
            ..wire::StreamEvent::default()
        }
    }
}
