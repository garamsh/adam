//! Finds fields that a message's definition does not know. The generated types drop them silently,
//! and the contracts refuse them in the arguments of an action and in a body's spec.

use prost_reflect::{DynamicMessage, MessageDescriptor, Value};

/// The bytes are not such a message.
#[derive(Debug, thiserror::Error)]
#[error("not a `{message}`: {problem}")]
pub struct NotAMessage {
    message: String,
    problem: String,
}

/// The unknown fields in `bytes`, at any depth, as `path.to.message#<field number>`.
pub fn unknown_fields(
    descriptor: &MessageDescriptor,
    bytes: &[u8],
) -> Result<Vec<String>, NotAMessage> {
    let message =
        DynamicMessage::decode(descriptor.clone(), bytes).map_err(|error| NotAMessage {
            message: descriptor.full_name().to_owned(),
            problem: error.to_string(),
        })?;
    let mut found = Vec::new();
    in_message(&message, "", &mut found);
    Ok(found)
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
        in_value(value, &path, found);
    }
}

fn in_value(value: &Value, path: &str, found: &mut Vec<String>) {
    match value {
        Value::Message(message) => in_message(message, path, found),
        Value::List(values) => {
            for (index, value) in values.iter().enumerate() {
                in_value(value, &format!("{path}[{index}]"), found);
            }
        }
        Value::Map(entries) => {
            for value in entries.values() {
                in_value(value, path, found);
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
        | Value::Bytes(_)
        | Value::EnumNumber(_) => {}
    }
}
