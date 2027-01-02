//! What the spec says for a part, as values. The thin program reads it with
//! [`Inherited`](crate::start::Inherited) and hands it to the part's library.

use std::collections::BTreeMap;
use std::io;

use adam_contract::plugin::v1beta1 as wire;
use adam_contract::start::v1alpha1 as start_wire;

use crate::link::Link;
use crate::start::{Inherited, Key};

/// A value of a plugin's settings, as the spec writes it.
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

/// A secret of the plugin's box: what is sent in its place, which is not secret.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Secret {
    /// Its name in the spec.
    pub name: String,
    /// The hosts it is sent to.
    pub hosts: Vec<String>,
    /// What programs send in its place.
    pub placeholder: String,
}

/// A model of a brain.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct Model {
    pub provider: String,
    pub name: String,
    pub window_tokens: u32,
    pub max_answer_tokens: u32,
    /// `None` where the spec names no price.
    pub price: Option<Price>,
}

/// What a model costs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct Price {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

/// The limits of one task of a brain.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct TaskLimits {
    pub max_steps: u32,
    pub max_cost_microusd: u64,
    pub max_time_ms: u64,
    pub max_command_ms: u64,
}

/// What a brain is given beside its settings.
#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(missing_docs, reason = "each is the contract's field of the same name")]
pub struct Brain {
    pub instructions: String,
    pub models: Vec<Model>,
    pub limits: TaskLimits,
    pub internet_limited: bool,
    pub results_folder: String,
}

/// What the spec says for a part.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Given {
    /// The plugin's name in the spec.
    pub plugin: String,
    /// Its settings.
    pub settings: BTreeMap<String, Value>,
    /// The paths of what it may reach, by name, such as `gateway`.
    pub endpoints: BTreeMap<String, String>,
    /// The secrets of its box.
    pub secrets: Vec<Secret>,
    /// For a brain.
    pub brain: Option<Brain>,
}

/// What the spec says for a part that is started with a `Start`. There is no role: what a brain is
/// told is in its settings.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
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

impl From<start_wire::Start> for Part {
    fn from(start: start_wire::Start) -> Self {
        let endpoints = start.endpoints.into_iter();
        let secrets = start.secrets.into_iter();
        Self {
            name: start.name,
            settings: start.settings.map(map).unwrap_or_default(),
            endpoints: endpoints.map(|e| (e.name, e.path)).collect(),
            secrets: secrets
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

impl From<wire::StartInfo> for Given {
    fn from(info: wire::StartInfo) -> Self {
        let brain = match info.role {
            Some(wire::start_info::Role::Brain(brain)) => Some(Brain {
                instructions: brain.instructions,
                models: brain.models.into_iter().map(model).collect(),
                limits: brain
                    .limits
                    .map_or_else(TaskLimits::default, |l| TaskLimits {
                        max_steps: l.max_steps,
                        max_cost_microusd: l.max_cost_microusd,
                        max_time_ms: l.max_time_ms,
                        max_command_ms: l.max_command_ms,
                    }),
                internet_limited: brain.internet_limited,
                results_folder: brain.results_folder,
            }),
            _ => None,
        };
        Self {
            plugin: info.plugin,
            settings: info.settings.map(map).unwrap_or_default(),
            endpoints: info
                .endpoints
                .into_iter()
                .map(|e| (e.name, e.path))
                .collect(),
            secrets: info
                .secrets
                .into_iter()
                .map(|s| Secret {
                    name: s.name,
                    hosts: s.hosts,
                    placeholder: s.placeholder,
                })
                .collect(),
            brain,
        }
    }
}

fn model(model: wire::Model) -> Model {
    Model {
        provider: model.provider,
        name: model.name,
        window_tokens: model.window_tokens,
        max_answer_tokens: model.max_answer_tokens,
        price: model.price.map(|p| Price {
            input: p.input,
            cache_write: p.cache_write,
            cache_read: p.cache_read,
            output: p.output,
        }),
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
        Ok((link, self.info.into(), self.key))
    }
}
