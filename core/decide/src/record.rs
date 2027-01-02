//! What has to be on the disk for the state to be the same after a restart.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ends::End;
use crate::erase::Erasure;
use crate::memory::{Input, Memory, State};

/// Names one action for good, as [`adam_link::Key`] does.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct ActionId {
    /// Random, made with the empty state of who sends the action.
    pub origin: u64,
    /// The sender's own.
    pub number: u64,
}

impl From<adam_link::Key> for ActionId {
    fn from(key: adam_link::Key) -> Self {
        Self {
            origin: key.origin,
            number: key.number,
        }
    }
}

impl From<ActionId> for adam_link::Key {
    fn from(id: ActionId) -> Self {
        Self {
            origin: id.origin,
            number: id.number,
        }
    }
}

/// One thing to write. The records in the order in which they were given make the state.
#[derive(Clone, PartialEq, Debug)]
pub enum Record {
    /// A unit as it is now. It takes the place of the one before with the same name.
    Unit {
        /// Its name in the body.
        unit: String,
        /// Names the memory that the thing has of this core's actions.
        mark: u64,
        /// Its devices, by name.
        devices: Vec<(String, adam_link::Kind)>,
    },
    /// This unit is forgotten, with its devices. It was away, and no action on it is open.
    Forgotten(String),
    /// An action is about to be sent that must not be done twice.
    Opened(Opened),
    /// The action has to stop.
    Stopped(ActionId),
    /// The action is over and nobody asks for it again. Nothing else of it has to be kept.
    Settled(ActionId),
    /// A part has this memory. What came before of its state and its inputs stays.
    Memory(Memory),
    /// A part has to take this in.
    Input(Input),
    /// A part has written something of its state. One with the same number takes the place of the one before.
    State(State),
    /// The sender of an action was told that nobody can tell what became of it. Only of a part that remembers.
    Unknown {
        /// Names it.
        id: ActionId,
        /// The state of the part holds that.
        is_settled: bool,
    },
    /// How an action of a part that remembers ended. It stays until a [`State`] settles it, or the action is opened
    /// again after an end that says that it never started. It takes the place of its `Opened`.
    Ended(End),
    /// The memory of a part is forgotten, and this one is in its place. Gone are its state, its ends and the inputs up
    /// to `memory.last_input`, and what is open of it has to stop.
    Forget {
        /// The one that begins.
        memory: Memory,
        /// Of the one before.
        erasure: Erasure,
    },
    /// These units still have to erase what they keep.
    Erase(Erasure),
    /// This unit keeps nothing any more of actions of this origin.
    Erased {
        /// Name of the unit.
        unit: String,
        /// `Key.origin` of the actions.
        origin: u64,
    },
    /// The body was halted, and with it every action that is open. Numbered from 1 on.
    Halted {
        number: u64,
        /// Who halted it: `host`, or the name of a part.
        by: String,
        /// Why, in one sentence. May be empty.
        reason: String,
    },
    /// This halt is over, and all before it.
    Resumed(u64),
}

/// An action that was on its way.
#[derive(Clone, PartialEq, Debug)]
pub struct Opened {
    /// Names it.
    pub id: ActionId,
    /// Name of the part that sent it.
    pub by: String,
    /// Name of its unit.
    pub unit: String,
    /// Name of its device in the unit.
    pub device: String,
    /// How often it was sent before.
    pub retry: u32,
    /// SHA-256 of what it asks for: the device, the type and the arguments. Under the same key nothing else is taken.
    pub digest: [u8; 32],
    /// It does not go on without the device that did it.
    pub ends_with_device: bool,
    /// The action that it serves. It does not go on without that one.
    pub under: Option<ActionId>,
    /// It takes pieces. They are kept in memory only, so it does not go on after a start of the core.
    pub takes_pieces: bool,
    /// The thing keeps something of it for its sender.
    pub keeps: bool,
}
