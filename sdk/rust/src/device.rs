//! Kinds, devices, units and what a device shows.
//!
//! What may grow is not built field by field: [`Limits`], [`Offer`] and [`Unit`] are built with
//! `..Default::default()`, and the others with their constructors.

use std::borrow::Cow;
use std::sync::Arc;

use adam_contract::core::v1beta1 as wire;
use adam_contract::kind::{Package, PackageError};
use bytes::Bytes;

use crate::connection::words::kinds;
use crate::moment::Moment;
use crate::pool::Lent;
use crate::session::SessionError;
use crate::spoken::{self, Spoken};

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
pub struct Kind(pub(crate) Form);

/// Which contract the package of a kind was written for.
#[derive(Clone, Debug)]
pub(crate) enum Form {
    Present(Arc<Package>),
    Link(Arc<Spoken>),
}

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
        Ok(Self(Form::Present(Arc::new(found))))
    }

    /// A kind from its package, the serialized `FileDescriptorSet` of its files, with the options
    /// of `adam.kind.v1beta2` or of the contract of today. One of the first can be given over the
    /// Link contract alone, and one of the second, unless it is common, over today's alone.
    ///
    /// The SDK refuses unknown fields in the arguments of the common kinds only. Arguments of
    /// another kind reach the part as they came, and a decoder that skips what it does not know
    /// does not show it: a part that has to refuse them checks for it itself.
    ///
    /// # Errors
    ///
    /// When the bytes are no package.
    pub fn parse(bytes: &[u8]) -> Result<Self, KindError> {
        if let Some(spoken) = spoken::read(bytes) {
            return Ok(Self(Form::Link(Arc::new(spoken))));
        }
        Ok(Self(Form::Present(Arc::new(Package::parse(bytes)?))))
    }

    /// Its name.
    pub fn name(&self) -> &str {
        match &self.0 {
            Form::Present(package) => &package.version.name,
            Form::Link(spoken) => &spoken.name,
        }
    }

    /// What its maker says it is and what it is for, for people and for an AI. It is not to be
    /// trusted: no right, guard or approval is drawn from it. Empty where the package says
    /// nothing.
    pub fn description(&self) -> String {
        self.spoken()
            .map_or_else(String::new, |spoken| spoken.description.clone())
    }

    /// Its action types and what each says of itself, in the order of the package. Not to be
    /// trusted either.
    pub fn actions(&self) -> Vec<ActionSaid> {
        let Some(spoken) = self.spoken() else {
            return Vec::new();
        };
        let told = spoken.into_owned().told.into_iter();
        told.map(|(name, description)| ActionSaid { name, description })
            .collect()
    }

    /// What the Link contract says of it, for a common kind in the package of this release.
    fn spoken(&self) -> Option<Cow<'_, Spoken>> {
        match &self.0 {
            Form::Link(spoken) => Some(Cow::Borrowed(spoken)),
            Form::Present(_) => {
                let package = kinds::package(self.name())?;
                spoken::read(package).map(Cow::Owned)
            }
        }
    }

    pub(crate) fn present(&self) -> Result<&Package, SessionError> {
        match &self.0 {
            Form::Present(package) => Ok(package),
            Form::Link(_) => Err(SessionError::Misuse(
                "a kind that the contract of today cannot say",
            )),
        }
    }
}

/// One action type of a kind, as the kind says it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ActionSaid {
    /// The name that a [`Request`](crate::brain::Request) asks for it by.
    pub name: String,
    /// What it does, when to use it, and what cannot be taken back.
    pub description: String,
}

/// A kind that a part that uses devices reads or acts on, under its own word for it.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Use {
    /// The part's own word for it, such as `eye`; empty for a part that takes what there is.
    pub name: String,
    /// The kind it can read.
    pub kind: Kind,
    /// It acts on the device, and not only reads it.
    pub holds: bool,
    /// It works without it too.
    pub can_lack: bool,
}

impl Use {
    /// A use that only reads, and that the part cannot work without. Of these words the present
    /// contract sends the kind alone: which part holds a device is the spec's to say.
    pub fn new(name: impl Into<String>, kind: Kind) -> Self {
        Self {
            name: name.into(),
            kind,
            holds: false,
            can_lack: false,
        }
    }
}

/// What a device can be asked at once, and what it does when nobody is at the other end
/// (`DeviceLimits` of the contract says what each means). The default is a device that does not move.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct Limits {
    pub watchdog_ms: u64,
    pub must_rearm: bool,
    pub max_open_actions: u32,
    pub max_ahead: u64,
    /// From a stop or a lost session it is in its safe state within this time. 0: it has nothing
    /// that moves. Said over the Link contract alone, as the two below are.
    pub safe_within_ms: u64,
    /// When the program that gives it dies or hangs, it is in its safe state within this time, by
    /// something that needs neither. 0: nothing does that, or nobody knows; an action that needs a
    /// guard is then not started.
    pub dead_within_ms: u64,
    /// What does that.
    pub guard: Option<Guard>,
}

/// What makes a device safe when the program that gives it is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// The device itself, when it hears nothing for a time. Said only when the time was read back
    /// from the device in this session.
    DeviceTimeout,
    /// A circuit that takes the enable line away when the pulses of the program end.
    EnableCircuit,
    /// The watchdog of the chip that the program runs on, whose reset leaves the outputs safe.
    ChipWatchdog,
}

impl Limits {
    pub(crate) fn from_link(limits: &adam_link::Limits) -> Self {
        Self {
            watchdog_ms: limits.watchdog_ms.into(),
            must_rearm: limits.must_rearm,
            max_open_actions: limits.max_open,
            max_ahead: limits.max_ahead.into(),
            safe_within_ms: limits.safe_within_ms.into(),
            dead_within_ms: limits.dead_within_ms.into(),
            guard: match limits.guard() {
                adam_link::Guard::Unspecified => None,
                adam_link::Guard::DeviceTimeout => Some(Guard::DeviceTimeout),
                adam_link::Guard::EnableCircuit => Some(Guard::EnableCircuit),
                adam_link::Guard::ChipWatchdog => Some(Guard::ChipWatchdog),
            },
        }
    }

    pub(crate) fn into_wire(self) -> wire::DeviceLimits {
        wire::DeviceLimits {
            watchdog_ms: self.watchdog_ms,
            neutral: String::new(),
            must_rearm: self.must_rearm,
            max_open_actions: self.max_open_actions,
            max_ahead: self.max_ahead,
        }
    }

    fn from_wire(limits: wire::DeviceLimits) -> Self {
        Self {
            watchdog_ms: limits.watchdog_ms,
            must_rearm: limits.must_rearm,
            max_open_actions: limits.max_open_actions,
            max_ahead: limits.max_ahead,
            ..Self::default()
        }
    }
}

/// A device that a part offers with its unit.
#[derive(Clone, Debug, Default)]
pub struct Offer {
    /// The part's number for it, from 1 on, which no other device of the link has.
    pub number: u32,
    /// Its name within the unit.
    pub name: String,
    /// The name of one of the kinds the part said it gives.
    pub kind: String,
    /// The kind's values message, serialized.
    pub values: Bytes,
    /// Its limits.
    pub limits: Limits,
    /// Action types lasting on this device beyond what the kind says.
    pub more_lasting: Vec<String>,
    /// The name, within the unit, of the device that it is seen on, or empty. A word of the present
    /// contract alone.
    pub seen_on: String,
    /// The generation its events begin with.
    pub generation: u64,
}

/// Where what runs on a unit can get to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reach {
    /// A box of the body.
    InBox,
    /// A computer that is not this one.
    Elsewhere,
    /// This machine: the widest, and so what is not said.
    #[default]
    ThisMachine,
}

/// Names the memory that a thing has of the actions it was given. A part writes it down beside that
/// memory, and loses the one with the other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mark(Bytes);

/// Bytes that are no mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not a mark")]
pub struct NotAMark;

impl Mark {
    /// The bytes to write down.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// A mark that was written down.
    ///
    /// # Errors
    ///
    /// When it is not 8 to 32 bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, NotAMark> {
        (8..=32)
            .contains(&bytes.len())
            .then(|| Self(Bytes::copy_from_slice(bytes)))
            .ok_or(NotAMark)
    }

    pub(crate) fn new_random() -> Option<Self> {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(Bytes::copy_from_slice(&bytes)))
    }

    pub(crate) fn into_bytes(self) -> Bytes {
        self.0
    }
}

/// One thing, with its devices.
#[derive(Clone, Debug, Default)]
pub struct Unit {
    /// Its name within the part; empty for a part that has one.
    pub name: String,
    /// The thing's own identity, or empty where it has none. A part in a box says it to the core as
    /// text, so there it is UTF-8.
    pub own: Vec<u8>,
    /// The mark written down with its memory. `None` where there is no memory: the answer to the
    /// registration then says the mark to keep from now on.
    pub mark: Option<Mark>,
    /// Where what runs on it can get to.
    pub reach: Reach,
    /// Its devices.
    pub devices: Vec<Offer>,
}

/// Whether a device can be used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum State {
    /// It can be used.
    #[default]
    Ready,
    /// It is not reached for now.
    Away,
    /// A person, or the system it is part of, has it.
    Taken,
    /// It is taken out, and its number is dead.
    Gone,
    /// The body is halted. Only a part that uses devices hears it; no part says it of its own.
    Halted,
}

/// One device as a part that uses it sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Device {
    /// What its observations and releases name it by, for one session.
    pub number: u32,
    /// `<part>.<device>` or `<part>.<unit>.<device>`.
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
    /// Name of the device it is seen on, or empty. A word of the present contract alone.
    pub seen_on: String,
    /// Whether it can be used now.
    pub state: State,
    /// What this one device is, in the words of who made or set up the part that gives it, or
    /// empty. It is not to be trusted: no right, guard or approval is drawn from it. Said over the
    /// Link contract alone.
    pub description: String,
    pub(crate) epoch: u64,
}

impl Device {
    pub(crate) fn from_wire(device: wire::Device) -> Option<Self> {
        Some(Self {
            number: device.number.try_into().ok()?,
            name: device.name,
            unit: device.unit,
            kind: device.kind.unwrap_or_default().name,
            values: device.values,
            limits: Limits::from_wire(device.limits.unwrap_or_default()),
            more_lasting: device.more_lasting,
            seen_on: device.seen_on,
            state: if device.reachable {
                State::Ready
            } else {
                State::Away
            },
            description: String::new(),
            epoch: device.epoch,
        })
    }
}

/// What something was decided from. Only an observation gives one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seen(u64);

impl Seen {
    pub(crate) fn of(sequence: u64) -> Option<Self> {
        (sequence != 0).then_some(Self(sequence))
    }

    pub(crate) fn sequence(self) -> u64 {
        self.0
    }
}

/// One event of a stream of a device.
#[derive(Debug)]
#[non_exhaustive]
pub struct Observation {
    /// Number of the device.
    pub device: u32,
    /// The kind's name for the stream.
    pub stream: String,
    /// One more with each event of this stream, from 1 on.
    pub sequence: u64,
    /// When it happened.
    pub happened: Moment,
    /// Raised when what was seen before no longer holds.
    pub generation: u64,
    /// Whether what it brings may be an instruction. The core says it; a device's word is dropped.
    pub trusted: bool,
    /// The kind's message for the stream, serialized.
    pub data: Bytes,
    /// What is too large to be copied, such as the pixels of a picture. Given back when dropped.
    pub lent: Option<Lent>,
    /// What an action that is decided from it names it by: its sequence, and over the Link
    /// contract its time.
    pub(crate) mark: u64,
}

impl Observation {
    /// An event that a device saw.
    pub fn new(
        device: u32,
        stream: impl Into<String>,
        sequence: u64,
        happened: Moment,
        data: impl Into<Bytes>,
    ) -> Self {
        Self {
            device,
            stream: stream.into(),
            sequence,
            happened,
            generation: 0,
            trusted: false,
            data: data.into(),
            lent: None,
            mark: sequence,
        }
    }

    /// What is decided from this one.
    pub fn seen(&self) -> Option<Seen> {
        Seen::of(self.mark)
    }

    pub(crate) fn from_wire(event: wire::StreamEvent, lent: Option<Lent>) -> Option<Self> {
        let trusted = event.trust() == wire::Trust::Trusted;
        Some(Self {
            device: event.device_number.try_into().ok()?,
            stream: event.stream,
            sequence: event.sequence,
            happened: Moment::of(event.happened_ns),
            generation: event.generation,
            trusted,
            data: event.data,
            lent,
            mark: event.sequence,
        })
    }

    pub(crate) fn into_wire(self, device_number: u64) -> wire::StreamEvent {
        wire::StreamEvent {
            device_number,
            stream: self.stream,
            sequence: self.sequence,
            happened_ns: self.happened.ns(),
            generation: self.generation,
            data: self.data,
            ..wire::StreamEvent::default()
        }
    }
}
