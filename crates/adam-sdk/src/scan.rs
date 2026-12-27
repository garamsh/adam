//! Looks at the bytes of an action's arguments before they are decoded, since a few bytes can stand
//! for a value that takes many times their size in memory.

use std::collections::HashMap;

use adam_contract::kind::Package;
use prost::encoding::{WireType, decode_key, decode_varint};
use prost_reflect::{FieldDescriptor, Kind, MessageDescriptor};

/// Most fields and entries of one action's arguments, at all depths together.
pub const MAX_PARTS: usize = 65_536;
/// Most messages inside each other in one action's arguments. Below what the decoders of both SDKs
/// take, so that both refuse the same.
pub const MAX_DEPTH: usize = 64;

/// Refuses bytes that hold too much, a field that the kind does not know, or one in another form
/// than the kind's.
pub fn scan(package: &Package, descriptor: &MessageDescriptor, bytes: &[u8]) -> Result<(), String> {
    Scan { package, parts: 0 }.message(descriptor, bytes, 0)
}

struct Scan<'a> {
    package: &'a Package,
    parts: usize,
}

impl Scan<'_> {
    fn message(
        &mut self,
        descriptor: &MessageDescriptor,
        mut bytes: &[u8],
        depth: usize,
    ) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err("the arguments are nested too deep".to_owned());
        }
        let mut entries = HashMap::new();
        while !bytes.is_empty() {
            let (number, wire) = decode_key(&mut bytes).map_err(|_| cut())?;
            let Some(field) = descriptor.get_field(number) else {
                return Err(format!(
                    "{} holds the unknown field {number}",
                    descriptor.name()
                ));
            };
            let count = self.value(&field, wire, &mut bytes, depth)?;
            self.parts += count;
            if self.parts > MAX_PARTS {
                return Err("the arguments hold too many fields and entries".to_owned());
            }
            let seen = entries.entry(number).or_insert(0);
            *seen += count;
            let most = self.package.fields.get(field.full_name());
            let most = most.map_or(0, |rule| usize::try_from(rule.max_items).unwrap_or(0));
            if most != 0 && *seen > most {
                return Err(format!("the field {} has too many entries", field.name()));
            }
        }
        Ok(())
    }

    /// Passes over one value and says how many entries it holds.
    fn value(
        &mut self,
        field: &FieldDescriptor,
        wire: WireType,
        bytes: &mut &[u8],
        depth: usize,
    ) -> Result<usize, String> {
        let kind = field.kind();
        let single = wire_type(&kind);
        let packed = wire == WireType::LengthDelimited && single != wire && field.is_list();
        if field.is_group() || (wire != single && !packed) {
            return Err(format!(
                "the field {} is not in the kind's form",
                field.name()
            ));
        }
        let length = match wire {
            WireType::Varint => {
                decode_varint(bytes).map_err(|_| cut())?;
                return Ok(1);
            }
            WireType::ThirtyTwoBit => 4,
            WireType::SixtyFourBit => 8,
            _ => usize::try_from(decode_varint(bytes).map_err(|_| cut())?).map_err(|_| cut())?,
        };
        let (value, rest) = bytes.split_at_checked(length).ok_or_else(cut)?;
        *bytes = rest;
        if packed {
            return Ok(match single {
                WireType::ThirtyTwoBit => value.len() / 4,
                WireType::SixtyFourBit => value.len() / 8,
                _ => value.iter().filter(|byte| **byte < 0x80).count(),
            });
        }
        match kind {
            Kind::Message(inner) => self.message(&inner, value, depth + 1)?,
            Kind::String if std::str::from_utf8(value).is_err() => {
                return Err(format!("the field {} is not text", field.name()));
            }
            _ => {}
        }
        Ok(1)
    }
}

fn cut() -> String {
    "the arguments cannot be read".to_owned()
}

fn wire_type(kind: &Kind) -> WireType {
    match kind {
        Kind::Double | Kind::Fixed64 | Kind::Sfixed64 => WireType::SixtyFourBit,
        Kind::Float | Kind::Fixed32 | Kind::Sfixed32 => WireType::ThirtyTwoBit,
        Kind::String | Kind::Bytes | Kind::Message(_) => WireType::LengthDelimited,
        Kind::Int32
        | Kind::Int64
        | Kind::Uint32
        | Kind::Uint64
        | Kind::Sint32
        | Kind::Sint64
        | Kind::Bool
        | Kind::Enum(_) => WireType::Varint,
    }
}
