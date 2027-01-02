//! The kinds as the Link contract has them, which names actions and streams by number. A part names
//! a common kind by the name that the SDK's module of it says.

use adam_kinds::Common;
use adam_link::Message;

use crate::device::{Form, Kind};
use crate::spoken::{self, Spoken};

/// Whether bytes are a message with no field that is not known.
type Whole = fn(&[u8]) -> bool;

fn whole<M: Message + Default>(bytes: &[u8]) -> bool {
    M::decode(bytes).is_ok_and(|message| message.encoded_len() == bytes.len())
}

#[derive(Debug)]
struct Act {
    number: u32,
    name: String,
    /// `None` of a kind that the SDK has no types of: the core and the part look.
    whole: Option<Whole>,
}

/// One kind that a part gives.
#[derive(Debug)]
pub(crate) struct Family {
    /// The name in the Link contract.
    pub name: String,
    /// The name as the SDK's types say it.
    pub(crate) module: Option<&'static str>,
    minor: u32,
    digest: u64,
    actions: Vec<Act>,
    streams: Vec<(u32, String)>,
    every: Vec<u32>,
}

/// A common kind, with its actions and streams in the order of the numbers of its package.
struct Row {
    common: Common,
    actions: &'static [(&'static str, Whole)],
    streams: &'static [&'static str],
}

macro_rules! row {
    ($kind:ident, [$($action:literal: $message:ident),*], $streams:expr) => {
        Row {
            common: adam_kinds::$kind::KIND,
            actions: &[$(($action, whole::<adam_kinds::$kind::$message> as Whole)),*],
            streams: &$streams,
        }
    };
}

static COMMON: &[Row] = &[
    row!(command, ["start": Start, "signal": Signal], []),
    row!(files, ["read": Read, "write": Write, "remove": Remove, "list": List, "search": Search], []),
    row!(keyboard, ["press": Press, "release": Release, "type": Type], ["state"]),
    row!(microphone, [], ["sound"]),
    row!(monitor, [], ["picture"]),
    row!(pointer, ["move": Move, "press": Press, "release": Release, "click": Click, "scroll": Scroll],
        ["state"]),
    row!(speaker, ["play": Play], []),
    row!(text, ["say": Say], []),
    row!(tools, ["call": Call], ["tools"]),
];

fn numbers() -> impl Iterator<Item = u32> {
    1..
}

impl Row {
    fn family(&self) -> Family {
        let actions = numbers().zip(self.actions);
        Family {
            name: self.common.name.to_owned(),
            module: Some(self.common.name),
            minor: self.common.minor,
            digest: self.common.digest,
            actions: actions
                .map(|(number, (name, whole))| Act {
                    number,
                    name: (*name).to_owned(),
                    whole: Some(*whole),
                })
                .collect(),
            streams: numbers()
                .zip(self.streams.iter().map(|name| (*name).to_owned()))
                .collect(),
            every: spoken::read(self.common.package).map_or_else(Vec::new, |spoken| spoken.every),
        }
    }
}

impl From<&Spoken> for Family {
    fn from(spoken: &Spoken) -> Self {
        let actions = spoken.actions.iter();
        Self {
            name: spoken.name.clone(),
            module: None,
            minor: spoken.minor,
            digest: spoken.digest,
            actions: actions
                .map(|(number, name)| Act {
                    number: *number,
                    name: name.clone(),
                    whole: None,
                })
                .collect(),
            streams: spoken.streams.clone(),
            every: spoken.every.clone(),
        }
    }
}

/// The name of a common kind as the SDK's modules say it.
pub(crate) fn common(name: &str) -> Option<&'static str> {
    let mut rows = COMMON.iter();
    rows.find_map(|row| (row.common.name == name).then_some(row.common.name))
}

/// The package of the common kind that the SDK's modules name so.
pub(crate) fn package(name: &str) -> Option<&'static [u8]> {
    let mut rows = COMMON.iter();
    rows.find_map(|row| (row.common.name == name).then_some(row.common.package))
}

/// What the Link contract says of a kind that a part named.
pub(crate) fn family(kind: &Kind) -> Option<Family> {
    match &kind.0 {
        Form::Package(spoken) => Some(Family::from(spoken.as_ref())),
        Form::Common(name) => {
            let mut rows = COMMON.iter();
            rows.find(|row| row.common.name == *name).map(Row::family)
        }
    }
}

impl Family {
    pub(super) fn is(&self, name: &str) -> bool {
        self.module == Some(name) || name == self.name
    }

    pub(super) fn version(&self) -> adam_link::Kind {
        adam_link::Kind {
            name: self.name.clone(),
            minor: self.minor,
            digest: self.digest,
        }
    }

    pub(crate) fn action(&self, name: &str) -> Option<u32> {
        let mut actions = self.actions.iter();
        actions.find_map(|action| (action.name == name).then_some(action.number))
    }

    fn at(&self, number: u32) -> Option<&Act> {
        self.actions.iter().find(|action| action.number == number)
    }

    pub(crate) fn action_name(&self, number: u32) -> Option<&str> {
        self.at(number).map(|action| action.name.as_str())
    }

    /// Whether the output of the action has to arrive whole.
    pub(super) fn every(&self, action: &str) -> bool {
        self.action(action)
            .is_some_and(|number| self.every.contains(&number))
    }

    pub(super) fn whole(&self, number: u32, arguments: &[u8]) -> bool {
        self.at(number)
            .is_some_and(|action| action.whole.is_none_or(|whole| whole(arguments)))
    }

    pub(crate) fn stream_name(&self, number: u32) -> Option<&str> {
        let mut streams = self.streams.iter();
        streams.find_map(|(other, name)| (*other == number).then_some(name.as_str()))
    }

    pub(super) fn stream(&self, name: &str) -> Option<u32> {
        let mut streams = self.streams.iter();
        streams.find_map(|(number, stream)| (stream == name).then_some(*number))
    }
}
