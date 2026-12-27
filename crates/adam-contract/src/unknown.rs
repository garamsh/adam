//! Finds what a message's definition does not know: fields, and values of enums. The generated types
//! drop the first silently and take the second for a number, and the contracts refuse both in the
//! arguments of an action and in a body's spec.

use prost_reflect::{DynamicMessage, Kind, MessageDescriptor, Value};

/// The bytes are not such a message.
#[derive(Debug, thiserror::Error)]
#[error("not a `{message}`: {problem}")]
pub struct NotAMessage {
    message: String,
    problem: String,
}

/// The unknown parts in `bytes`, at any depth: a field as `path.to.message#<field number>`, a value of
/// an enum as `path.to.field=<value>`.
pub fn unknown_parts(
    descriptor: &MessageDescriptor,
    bytes: &[u8],
) -> Result<Vec<String>, NotAMessage> {
    let message =
        DynamicMessage::decode(descriptor.clone(), bytes).map_err(|error| NotAMessage {
            message: descriptor.full_name().to_owned(),
            problem: error.to_string(),
        })?;
    Ok(unknown_in(&message))
}

/// The unknown parts of a message that is already decoded, as [`unknown_parts`] names them.
pub fn unknown_in(message: &DynamicMessage) -> Vec<String> {
    let mut found = Vec::new();
    in_message(message, "", &mut found);
    found
}

fn in_message(message: &DynamicMessage, path: &str, found: &mut Vec<String>) {
    for field in message.unknown_fields() {
        found.push(format!("{path}#{}", field.number()));
    }
    for (field, value) in message.fields() {
        let path = if path.is_empty() {
            field.name().to_owned()
        } else {
            format!("{path}.{}", field.name())
        };
        let kind = field.kind();
        let kind = match &kind {
            Kind::Message(entry) if field.is_map() => entry.map_entry_value_field().kind(),
            _ => kind,
        };
        in_value(value, &kind, &path, found);
    }
}

fn in_value(value: &Value, kind: &Kind, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Message(message) => in_message(message, path, found),
        Value::EnumNumber(number) => {
            if let Kind::Enum(values) = kind
                && values.get_value(*number).is_none()
            {
                found.push(format!("{path}={number}"));
            }
        }
        Value::List(values) => {
            for (index, value) in values.iter().enumerate() {
                in_value(value, kind, &format!("{path}[{index}]"), found);
            }
        }
        Value::Map(entries) => {
            for value in entries.values() {
                in_value(value, kind, path, found);
            }
        }
        Value::Bool(_)
        | Value::I32(_)
        | Value::I64(_)
        | Value::U32(_)
        | Value::U64(_)
        | Value::F32(_)
        | Value::F64(_)
        | Value::String(_)
        | Value::Bytes(_) => {}
    }
}
