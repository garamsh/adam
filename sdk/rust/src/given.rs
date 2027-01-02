//! What the spec says for a part, as values. The thin program reads it with
//! [`Inherited`](crate::start::Inherited) and hands it to the part's library.

use std::collections::BTreeMap;
use std::io;

use adam_contract::start::v1alpha1 as wire;

use crate::link::Link;
use crate::start::{Inherited, Key};

/// A value of a part's settings, as the spec writes it.
#[derive(Clone, Debug, PartialEq)]
#[expect(missing_docs, reason = "the shapes of JSON")]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Text(String),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}

/// A secret of the part's box: what is sent in its place, which is not secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    /// Its name in the spec.
    pub name: String,
    /// The hosts it is sent to.
    pub hosts: Vec<String>,
    /// What programs send in its place.
    pub placeholder: String,
}

/// What the spec says for a part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Given {
    /// The part's name in the spec.
    pub name: String,
    /// Its settings, in the part's own shape.
    pub settings: BTreeMap<String, Value>,
    /// The paths of what it may reach, by name, such as `gateway`.
    pub endpoints: BTreeMap<String, String>,
    /// The secrets of its box.
    pub secrets: Vec<Secret>,
    /// While true, no tool that runs at a model's provider is turned on.
    pub internet_limited: bool,
}

fn value(value: prost_types::Value) -> Value {
    use prost_types::value::Kind;
    match value.kind {
        None | Some(Kind::NullValue(_)) => Value::Null,
        Some(Kind::BoolValue(b)) => Value::Bool(b),
        Some(Kind::NumberValue(n)) => Value::Number(n),
        Some(Kind::StringValue(text)) => Value::Text(text),
        Some(Kind::ListValue(list)) => {
            Value::List(list.values.into_iter().map(self::value).collect())
        }
        Some(Kind::StructValue(fields)) => Value::Map(map(fields)),
    }
}

fn map(fields: prost_types::Struct) -> BTreeMap<String, Value> {
    let fields = fields.fields.into_iter();
    fields.map(|(name, v)| (name, value(v))).collect()
}

impl From<wire::Start> for Given {
    fn from(start: wire::Start) -> Self {
        Self {
            name: start.name,
            settings: start.settings.map(map).unwrap_or_default(),
            endpoints: start
                .endpoints
                .into_iter()
                .map(|e| (e.name, e.path))
                .collect(),
            secrets: start
                .secrets
                .into_iter()
                .map(|s| Secret {
                    name: s.name,
                    hosts: s.hosts,
                    placeholder: s.placeholder,
                })
                .collect(),
            internet_limited: start.internet_limited,
        }
    }
}

impl Inherited {
    /// The link, the spec's word and the key of a model's API, for the entry of a part's library.
    /// Called inside a runtime.
    ///
    /// # Errors
    ///
    /// When a socket cannot be used.
    pub fn into_part(self) -> io::Result<(Link, Given, Option<Key>)> {
        let link = Link::unix(self.main, self.halt)?;
        Ok((link, self.start.into(), self.key))
    }
}
