//! Reads what a kind says of itself out of its package, and looks at messages by it. It knows no kind.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use adam_link::KIND_RULES;
use adam_link::kind::{ActionRule, DeliveryClass, KindRule, PieceDelivery, PieceRule, StreamRule};
use sha2::{Digest, Sha256};

use crate::shape::{MOST_ABOUT_A_FIELD, Said, SaidRule, ShapeId, Shapes, check_description};

/// Longest name of a kind, in bytes.
const MOST_NAME: usize = 64;
/// Longest description of a kind or an action, in bytes.
const MOST_ABOUT_A_KIND: usize = 1_024;

/// Why bytes are not the package of a kind, as one sentence about it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PackageError(String);

impl core::fmt::Display for PackageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "not the package of a kind: {}", self.0)
    }
}

impl core::error::Error for PackageError {}

impl From<String> for PackageError {
    fn from(problem: String) -> Self {
        Self(problem)
    }
}

/// An action type of a kind.
#[derive(Clone, Debug)]
pub struct Action {
    /// What the kind says of it.
    pub rule: ActionRule,
    /// The pieces that go to the device.
    pub takes: Option<Pieces>,
    /// The pieces that come from it.
    pub gives: Option<Pieces>,
    arguments: ShapeId,
}

/// Pieces of an action type.
#[derive(Clone, Debug)]
pub struct Pieces {
    /// What the kind says of them.
    pub rule: PieceRule,
    /// None: they are bytes of any kind.
    shape: Option<ShapeId>,
}

impl Pieces {
    /// Looks at one, and says what is wrong with it.
    pub fn check(&self, kind: &Kind, data: &[u8]) -> Result<(), String> {
        match self.shape {
            Some(shape) => kind.shapes.check(shape, data),
            None => Ok(()),
        }
    }
}

/// One version of a kind.
#[derive(Clone, Debug)]
pub struct Kind {
    /// `<owner's domain>/<kind>/<version>`.
    pub name: String,
    /// Raised with each compatible addition.
    pub minor: u32,
    /// The SHA-256 of the package.
    pub digest: [u8; 32],
    /// By number.
    pub actions: BTreeMap<u32, Action>,
    /// By number.
    pub streams: BTreeMap<u32, StreamRule>,
    values: Option<ShapeId>,
    shapes: Shapes,
}

impl Kind {
    /// Reads a package.
    pub fn parse(package: &[u8]) -> Result<Self, PackageError> {
        let (rules, _) = Shapes::parse(KIND_RULES, None)?;
        let (shapes, said) = Shapes::parse(package, Some(&rules))?;
        let mut kinds = Vec::new();
        let mut actions = BTreeMap::new();
        let mut streams = BTreeMap::new();
        for Said {
            by,
            shape,
            rule,
            bytes,
        } in said
        {
            let of = |problem: String| PackageError(format!("{by} {problem}"));
            match (rule, shape) {
                (SaidRule::Action, Some(arguments)) => {
                    let rule: ActionRule = rules
                        .read(".adam.kind.v1beta2.ActionRule", &bytes)
                        .map_err(of)?;
                    check_action(&shapes, &rule).map_err(of)?;
                    check_description(&rule.description, MOST_ABOUT_A_KIND).map_err(of)?;
                    let takes = pieces(&shapes, &rule.takes).map_err(of)?;
                    let gives = pieces(&shapes, &rule.gives).map_err(of)?;
                    let action = Action {
                        rule,
                        takes,
                        gives,
                        arguments,
                    };
                    let rule = &action.rule;
                    let number = rule.number;
                    if actions.values().any(|a: &Action| a.rule.name == rule.name)
                        || actions.insert(number, action).is_some()
                    {
                        return Err(of(
                            "has the name or the number of another action".to_string()
                        ));
                    }
                }
                (SaidRule::Stream, Some(_)) => {
                    let rule: StreamRule = rules
                        .read(".adam.kind.v1beta2.StreamRule", &bytes)
                        .map_err(of)?;
                    if rule.number == 0
                        || rule.name.is_empty()
                        || rule.delivery() == DeliveryClass::Unspecified
                    {
                        return Err(of(
                            "has a stream without a number, a name or a delivery".to_string()
                        ));
                    }
                    check_description(&rule.description, MOST_ABOUT_A_FIELD).map_err(of)?;
                    if streams.values().any(|s: &StreamRule| s.name == rule.name)
                        || streams.insert(rule.number, rule).is_some()
                    {
                        return Err(of(
                            "has the name or the number of another stream".to_string()
                        ));
                    }
                }
                _ => {
                    let rule: KindRule = rules
                        .read(".adam.kind.v1beta2.KindRule", &bytes)
                        .map_err(of)?;
                    check_description(&rule.description, MOST_ABOUT_A_KIND).map_err(of)?;
                    kinds.push(rule);
                }
            }
        }
        let [kind] = kinds.as_slice() else {
            return Err(PackageError(format!(
                "{} files carry the option `kind`, not one",
                kinds.len()
            )));
        };
        let parts: Vec<&str> = kind.name.split('/').collect();
        if parts.len() != 3
            || parts.iter().any(|part| part.is_empty())
            || kind.name.len() > MOST_NAME
        {
            return Err(PackageError(format!(
                "`{}` is not `<domain>/<kind>/<version>`",
                kind.name
            )));
        }
        Ok(Self {
            name: kind.name.clone(),
            minor: kind.minor,
            digest: Sha256::digest(package).into(),
            actions,
            streams,
            values: find(&shapes, &kind.values)?,
            shapes,
        })
    }

    /// How a registration names it.
    pub fn version(&self) -> adam_link::Kind {
        let [a, b, c, d, e, f, g, h, ..] = self.digest;
        adam_link::Kind {
            name: self.name.clone(),
            minor: self.minor,
            digest: u64::from_le_bytes([a, b, c, d, e, f, g, h]),
        }
    }

    /// Looks at the arguments of an action, and says what is wrong with them.
    pub fn check_arguments(&self, action: &Action, bytes: &[u8]) -> Result<(), String> {
        self.shapes.check(action.arguments, bytes)
    }

    /// Looks at the values that a device gives.
    pub fn check_values(&self, bytes: &[u8]) -> Result<(), String> {
        match self.values {
            Some(shape) => self.shapes.check(shape, bytes),
            None if bytes.is_empty() => Ok(()),
            None => Err("are there, and the kind has none".to_string()),
        }
    }
}

fn find(shapes: &Shapes, name: &str) -> Result<Option<ShapeId>, String> {
    match name {
        "" => Ok(None),
        name => match shapes.find(&format!(".{name}")) {
            Some(shape) => Ok(Some(shape)),
            None => Err(format!("names {name}, which is not there")),
        },
    }
}

fn check_action(shapes: &Shapes, rule: &ActionRule) -> Result<(), String> {
    if rule.number == 0 || rule.name.is_empty() {
        return Err("has an action without a number or a name".to_string());
    }
    for name in [&rule.running, &rule.end, &rule.failure] {
        find(shapes, name)?;
    }
    Ok(())
}

fn pieces(shapes: &Shapes, rule: &Option<PieceRule>) -> Result<Option<Pieces>, String> {
    let Some(rule) = rule else { return Ok(None) };
    if rule.unit.is_empty() || rule.delivery() == PieceDelivery::Unspecified {
        return Err("has pieces without a unit or a delivery".to_string());
    }
    Ok(Some(Pieces {
        shape: find(shapes, &rule.message)?,
        rule: rule.clone(),
    }))
}
