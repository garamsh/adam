//! A condition on one field of an action's arguments: where the field is, and the pattern that its value
//! has to fit.

use prost_reflect::{DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor, Value};
use regex::bytes::{Regex, RegexBuilder};

/// A field and its pattern.
#[derive(Debug)]
pub(crate) struct Condition {
    /// The fields on the way to it, and it.
    path: Vec<FieldDescriptor>,
    pattern: Regex,
}

impl Condition {
    /// Reads `<field>`, or `<field>.<field>` for one in a message, and the pattern.
    pub(crate) fn read(
        arguments: &MessageDescriptor,
        name: &str,
        pattern: &str,
    ) -> Result<Self, String> {
        let mut path: Vec<FieldDescriptor> = Vec::new();
        for part in name.split('.') {
            let message = match path.last() {
                None => arguments.clone(),
                Some(field) => match kind_of(field) {
                    Kind::Message(message) => message,
                    _ => return Err(format!("the field `{}` holds no others", field.name())),
                },
            };
            let field = message
                .get_field_by_name(part)
                .ok_or_else(|| format!("`{}` has no field `{part}`", message.name()))?;
            path.push(field);
        }
        let leaf = path.last().map(kind_of);
        if matches!(leaf, Some(Kind::Message(_))) {
            return Err(format!("`{name}` holds other fields: name one of them"));
        }
        let bytes = matches!(leaf, Some(Kind::Bytes));
        let pattern = whole(pattern, bytes)
            .map_err(|error| format!("the pattern of `{name}` cannot be read: {error}"))?;
        Ok(Self { path, pattern })
    }

    /// Whether all values of the field fit. A list or a map without an entry has none that does not.
    pub(crate) fn fits_all(&self, arguments: &DynamicMessage) -> bool {
        let mut all = true;
        each(arguments, &self.path, &mut |value| {
            all = all && self.pattern.is_match(value);
        });
        all
    }

    /// Whether one value of the field fits.
    pub(crate) fn fits_one(&self, arguments: &DynamicMessage) -> bool {
        let mut one = false;
        each(arguments, &self.path, &mut |value| {
            one = one || self.pattern.is_match(value);
        });
        one
    }
}

/// The kind of a field's values: of a map, of its entries' values.
fn kind_of(field: &FieldDescriptor) -> Kind {
    match field.kind() {
        Kind::Message(entry) if field.is_map() => entry.map_entry_value_field().kind(),
        kind => kind,
    }
}

/// A pattern that has to fit a whole value, line breaks included.
fn whole(pattern: &str, bytes: bool) -> Result<Regex, regex::Error> {
    let build = |text: &str| {
        RegexBuilder::new(text)
            .dot_matches_new_line(true)
            // In a file's content `.` is any byte, or one that is no text would pass a pattern.
            .unicode(!bytes)
            .build()
    };
    // By itself first: with a bracket too many it would leave the frame around it.
    build(pattern)?;
    build(&format!(r"\A(?:{pattern})\z"))
}

/// Gives each value of a field as a text. One that was not sent is what the receiver takes it for.
fn each(message: &DynamicMessage, path: &[FieldDescriptor], see: &mut impl FnMut(&[u8])) {
    let Some((field, rest)) = path.split_first() else {
        return;
    };
    let value = message.get_field(field);
    let kind = kind_of(field);
    let mut one = |value: &Value, key: Option<&MapKey>| match value {
        Value::Message(inner) => each(inner, rest, see),
        value => see_text(value, &kind, key, see),
    };
    match value.as_ref() {
        Value::List(items) => items.iter().for_each(|item| one(item, None)),
        Value::Map(entries) => entries.iter().for_each(|(key, item)| one(item, Some(key))),
        value => one(value, None),
    }
}

/// A value as a text: a number in digits, a value of an enum by its name, an entry of a map as
/// `<name>=<value>`.
fn see_text(value: &Value, kind: &Kind, key: Option<&MapKey>, see: &mut impl FnMut(&[u8])) {
    let text = match value {
        Value::String(text) if key.is_none() => return see(text.as_bytes()),
        Value::Bytes(bytes) if key.is_none() => return see(bytes),
        Value::String(text) => text.as_bytes().to_vec(),
        Value::Bytes(bytes) => bytes.to_vec(),
        Value::Bool(value) => value.to_string().into(),
        Value::I32(number) => number.to_string().into(),
        Value::I64(number) => number.to_string().into(),
        Value::U32(number) => number.to_string().into(),
        Value::U64(number) => number.to_string().into(),
        Value::F32(number) => number.to_string().into(),
        Value::F64(number) => number.to_string().into(),
        Value::EnumNumber(number) => match kind {
            Kind::Enum(values) => values.get_value(*number).map_or_else(
                || number.to_string().into(),
                |value| value.name().to_owned().into(),
            ),
            _ => number.to_string().into(),
        },
        // `Condition::read` takes no path that ends at one.
        Value::Message(_) | Value::List(_) | Value::Map(_) => return,
    };
    let Some(key) = key else {
        return see(&text);
    };
    let mut entry = match key {
        MapKey::Bool(key) => key.to_string(),
        MapKey::I32(key) => key.to_string(),
        MapKey::I64(key) => key.to_string(),
        MapKey::U32(key) => key.to_string(),
        MapKey::U64(key) => key.to_string(),
        MapKey::String(key) => key.clone(),
    }
    .into_bytes();
    entry.push(b'=');
    entry.extend(text);
    see(&entry);
}

/// The first field that was sent and that none of the conditions looks at.
pub(crate) fn beyond(arguments: &DynamicMessage, conditions: &[Condition]) -> Option<String> {
    let paths: Vec<&[FieldDescriptor]> = conditions
        .iter()
        .map(|condition| condition.path.as_slice())
        .collect();
    beyond_paths(arguments, &paths)
}

fn beyond_paths(message: &DynamicMessage, paths: &[&[FieldDescriptor]]) -> Option<String> {
    for (field, value) in message.fields() {
        let within: Vec<&[FieldDescriptor]> = paths
            .iter()
            .filter(|path| path.first() == Some(&field))
            .map(|path| &path[1..])
            .collect();
        if within.is_empty() {
            return Some(field.name().to_owned());
        }
        let inside = |value: &Value| match value {
            Value::Message(inner) => beyond_paths(inner, &within),
            _ => None,
        };
        let found = match value {
            Value::List(items) => items.iter().find_map(inside),
            Value::Map(entries) => entries.values().find_map(inside),
            value => inside(value),
        };
        if let Some(name) = found {
            return Some(format!("{}.{name}", field.name()));
        }
    }
    None
}
