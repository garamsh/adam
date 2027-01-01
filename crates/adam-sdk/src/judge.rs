//! What a checker reads in a `Check`, and the verdict it gives back. What no checker can judge is denied
//! here: a version of a kind, an action type or a field that it does not know.

use std::collections::HashMap;
use std::ops::RangeInclusive;

use adam_contract::core::v1alpha1::{ActionContent, KindVersion};
use adam_contract::kind::{Action, Package, PackageError};
use adam_contract::plugin::v1alpha1::{Check, CheckerSettings, Judgement, Verdict};
use bytes::Bytes;
use prost::Message;
use prost::encoding::{DecodeContext, decode_key, skip_field};
use prost_reflect::DynamicMessage;

use crate::receive::read_kind_message;

/// Most bytes of the reason of a verdict.
const MOST_REASON: usize = 1024;
/// The fields of an `ActionContent`.
const CONTENT: RangeInclusive<u32> = 1..=4;

/// The kinds that a checker knows, by their names.
#[derive(Debug)]
pub struct Kinds(HashMap<String, Package>);

impl Kinds {
    /// The common kinds and those that the spec brings.
    ///
    /// # Errors
    ///
    /// When one of the packages does not hold.
    pub fn new(settings: &CheckerSettings) -> Result<Self, PackageError> {
        let mut kinds = Package::common()?;
        for package in &settings.more_kinds {
            kinds.push(Package::parse(package)?);
        }
        let by_name = kinds
            .into_iter()
            .map(|package| (package.version.name.clone(), package));
        Ok(Self(by_name.collect()))
    }

    /// The package of a kind.
    pub fn get(&self, name: &str) -> Option<&Package> {
        self.0.get(name)
    }

    /// The package that says what a device of this version takes: that very one, or a later minor.
    fn for_version(&self, version: &KindVersion) -> Result<&Package, String> {
        let known = self.get(&version.name);
        known
            .filter(|package| {
                let known = &package.version;
                version.minor < known.minor
                    || (version.minor == known.minor && version.digest == known.digest)
            })
            .ok_or_else(|| {
                let (name, minor) = (&version.name, version.minor);
                format!("the checker does not know version {minor} of the kind {name}")
            })
    }

    /// Reads a check.
    ///
    /// # Errors
    ///
    /// Why it cannot be judged, in words for the brain. The checker denies it.
    pub fn read(&self, check: &Check) -> Result<Checked<'_>, String> {
        let version = check.kind.clone().unwrap_or_default();
        let kind = self.for_version(&version)?;
        let content = read_content(&check.content)?;
        let Some(action) = kind.actions.get(&content.r#type) else {
            return Err(format!("the device has no action {}", content.r#type));
        };
        let arguments = read_kind_message(kind, &action.arguments, &content.arguments)?;
        if let Some(piece) = &check.piece {
            let form = action.piece.as_ref().ok_or("the action takes no pieces")?;
            if !piece.data.is_empty() {
                read_kind_message(kind, form, &piece.data)?;
            }
        }
        Ok(Checked {
            device: content.device,
            kind: &kind.version.name,
            action,
            arguments,
            tainted: check.tainted,
        })
    }
}

/// Reads the content. One with a field of a later release is not read: the checker would allow what it
/// has not seen.
fn read_content(bytes: &Bytes) -> Result<ActionContent, String> {
    let cut = |_| "the content cannot be read".to_owned();
    let mut left = bytes.as_ref();
    while !left.is_empty() {
        let (number, wire) = decode_key(&mut left).map_err(cut)?;
        if !CONTENT.contains(&number) {
            return Err(format!("the content holds the unknown field {number}"));
        }
        skip_field(wire, number, &mut left, DecodeContext::default()).map_err(cut)?;
    }
    ActionContent::decode(bytes.clone()).map_err(cut)
}

/// An action, or the piece of an output that one opened, that a checker can judge.
#[derive(Debug)]
pub struct Checked<'a> {
    /// The device's name.
    pub device: String,
    /// The name of its kind.
    pub kind: &'a str,
    /// What the kind says of the action type.
    pub action: &'a Action,
    /// The arguments. Of a piece: those of the action that opened the output.
    pub arguments: DynamicMessage,
    /// The brain may have read something untrusted.
    pub tainted: bool,
}

/// The verdict on a check, with a reason that the contract takes.
pub fn verdict(number: u64, judgement: Judgement, reason: impl Into<String>) -> Verdict {
    let mut reason = reason.into();
    reason.truncate(reason.floor_char_boundary(MOST_REASON));
    Verdict {
        number,
        judgement: judgement.into(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use adam_contract::core::v1alpha1::Piece;
    use adam_contract::files::v1alpha1::Read;

    use super::*;

    const FILES: &str = "adam.garam.sh/files/v1alpha1";

    fn kinds() -> Kinds {
        Kinds::new(&CheckerSettings::default()).unwrap()
    }

    fn content(action: &str) -> Vec<u8> {
        let arguments = Read {
            path: "notes".to_owned(),
            ..Read::default()
        };
        ActionContent {
            device: "pc.files".to_owned(),
            r#type: action.to_owned(),
            arguments: arguments.encode_to_vec().into(),
            observation: 0,
        }
        .encode_to_vec()
    }

    fn check(kinds: &Kinds) -> Check {
        Check {
            content: content("read").into(),
            kind: Some(kinds.get(FILES).unwrap().version.clone()),
            ..Check::default()
        }
    }

    fn problem(kinds: &Kinds, check: &Check) -> String {
        kinds.read(check).map(|_| ()).unwrap_err()
    }

    #[test]
    fn an_action_of_a_known_kind_is_read() {
        let kinds = kinds();
        let check = check(&kinds);
        let read = kinds.read(&check).unwrap();
        assert_eq!((read.device.as_str(), read.kind), ("pc.files", FILES));
        assert_eq!(read.action.rule.r#type, "read");
    }

    #[test]
    fn what_cannot_be_judged_is_not_read() {
        let kinds = kinds();
        let good = check(&kinds);
        assert!(kinds.read(&good).is_ok());

        let version = |change: fn(&mut KindVersion)| {
            let mut bad = good.clone();
            change(bad.kind.as_mut().unwrap());
            problem(&kinds, &bad)
        };
        assert!(version(|kind| kind.minor += 1).contains("does not know version"));
        assert!(version(|kind| kind.digest = vec![0; 32].into()).contains("does not know version"));
        assert!(version(|kind| kind.name = "other/files/v1".to_owned()).contains("other/files/v1"));

        let with = |content: Vec<u8>| Check {
            content: content.into(),
            ..good.clone()
        };
        assert!(problem(&kinds, &with(content("burn"))).contains("no action burn"));
        // Field 15, a number.
        let mut later = content("read");
        later.extend([0x78, 1]);
        assert!(problem(&kinds, &with(later)).contains("unknown field 15"));
        let mut cut = content("read");
        cut.pop();
        assert!(problem(&kinds, &with(cut)).contains("cannot be read"));
        let pieces = Check {
            piece: Some(Piece::default()),
            ..good.clone()
        };
        assert!(problem(&kinds, &pieces).contains("takes no pieces"));
    }

    #[test]
    fn a_long_reason_is_cut_between_two_characters() {
        let said = verdict(7, Judgement::Deny, "\u{d55c}".repeat(1000));
        assert_eq!((said.number, said.reason.len()), (7, 1023));
    }
}
