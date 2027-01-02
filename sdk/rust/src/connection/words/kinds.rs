//! The common kinds in their forms of the Link contract, which name actions and streams by number.
//! A part names them as the SDK's modules of the kinds do, by the names of today's forms.

use adam_kinds::Common;
use adam_link::Message;

/// One common kind.
#[derive(Debug)]
pub(super) struct Family {
    /// The name in the Link contract.
    pub name: &'static str,
    /// The name as the SDK's types say it.
    present: &'static str,
    common: Common,
    actions: &'static [(&'static str, Whole)],
    streams: &'static [&'static str],
}

/// Whether bytes are a message with no field that is not known.
type Whole = fn(&[u8]) -> bool;

fn whole<M: Message + Default>(bytes: &[u8]) -> bool {
    M::decode(bytes).is_ok_and(|message| message.encoded_len() == bytes.len())
}

macro_rules! family {
    ($kind:ident, $present:literal, [$($action:literal: $message:ident),*], $streams:expr) => {
        Family {
            name: adam_kinds::$kind::KIND.name,
            present: $present,
            common: adam_kinds::$kind::KIND,
            actions: &[$(($action, whole::<adam_kinds::$kind::$message> as Whole)),*],
            streams: &$streams,
        }
    };
}

/// In the order of the numbers of the kind's package: the first action and stream are number 1.
static ALL: &[Family] = &[
    family!(command, "adam.garam.sh/command/v1beta1", ["start": Start, "signal": Signal], []),
    family!(files, "adam.garam.sh/files/v1beta1",
        ["read": Read, "write": Write, "remove": Remove, "list": List, "search": Search], []),
    family!(keyboard, "adam.garam.sh/keyboard/v1alpha1",
        ["press": Press, "release": Release, "type": Type], ["state"]),
    family!(
        microphone,
        "adam.garam.sh/microphone/v1alpha1",
        [],
        ["sound"]
    ),
    family!(monitor, "adam.garam.sh/monitor/v1alpha1", [], ["picture"]),
    family!(pointer, "adam.garam.sh/pointer/v1alpha1",
        ["move": Move, "press": Press, "release": Release, "click": Click, "scroll": Scroll],
        ["state"]),
    family!(speaker, "adam.garam.sh/speaker/v1alpha1", ["play": Play], []),
    family!(text, "adam.garam.sh/text/v1beta1", ["say": Say], []),
    family!(tools, "adam.garam.sh/tools/v1alpha1", ["call": Call], ["tools"]),
];

/// The kind of that name.
pub(super) fn family(name: &str) -> Option<&'static Family> {
    ALL.iter().find(|family| family.is(name))
}

/// The number of a name in a list that begins with 1.
fn numbered<'a>(mut names: impl Iterator<Item = &'a str>, name: &str) -> Option<u32> {
    let at = names.position(|other| other == name)?;
    u32::try_from(at + 1).ok()
}

impl Family {
    pub(super) fn is(&self, name: &str) -> bool {
        name == self.present || name == self.name
    }

    pub(super) fn version(&self) -> adam_link::Kind {
        adam_link::Kind {
            name: self.name.to_owned(),
            minor: self.common.minor,
            digest: self.common.digest,
        }
    }

    pub(super) fn action(&self, name: &str) -> Option<u32> {
        numbered(self.actions.iter().map(|(action, _)| *action), name)
    }

    fn at(&self, number: u32) -> Option<&(&'static str, Whole)> {
        self.actions
            .get(usize::try_from(number).ok()?.checked_sub(1)?)
    }

    pub(super) fn action_name(&self, number: u32) -> Option<&'static str> {
        self.at(number).map(|(name, _)| *name)
    }

    pub(super) fn whole(&self, number: u32, arguments: &[u8]) -> bool {
        self.at(number).is_some_and(|(_, whole)| whole(arguments))
    }

    pub(super) fn stream(&self, name: &str) -> Option<u32> {
        numbered(self.streams.iter().copied(), name)
    }
}
