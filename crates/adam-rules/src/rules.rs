//! The rules, as the spec has them in the settings of the plugin.

use std::collections::BTreeMap;

use adam_contract::kind::PackageError;
use adam_contract::plugin::v1alpha1::Judgement;
use adam_sdk::judge::{Checked, Kinds};
use prost_types::{Struct, Value as Setting, value::Kind as SettingKind};
use serde::Deserialize;
use serde_json::{Map, Number, Value};

use crate::arguments::{Condition, beyond};

/// Why the rules cannot be used. The plugin does not start then.
#[derive(Debug, thiserror::Error)]
pub enum RulesError {
    /// The settings as a whole.
    #[error("the rules cannot be read: {0}")]
    Settings(serde_json::Error),
    /// One rule.
    #[error("rule {number} cannot be used: {problem}")]
    Rule {
        /// Which one, from 1.
        number: usize,
        /// What is wrong with it.
        problem: String,
    },
    /// A kind that the spec brings.
    #[error("a kind cannot be read: {0}")]
    Kind(#[from] PackageError),
}

/// What a rule says.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Says {
    Allow,
    Deny,
    Ask,
}

/// The settings as they are written.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    default: Says,
    #[serde(default)]
    rules: Vec<WrittenRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenRule {
    verdict: Says,
    #[serde(default)]
    device: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    action: Option<String>,
    #[serde(default)]
    arguments: BTreeMap<String, String>,
    #[serde(default)]
    tainted: Option<bool>,
    #[serde(default)]
    reason: Option<String>,
}

/// Which devices a rule is about.
#[derive(Debug)]
enum Devices {
    /// The one of this name.
    Named(String),
    /// All whose names begin so.
    Of(String),
}

impl Devices {
    /// Reads `<connection>.<device>`, or `<connection>.*` for all of a connection.
    fn read(name: &str) -> Result<Self, String> {
        let (connection, device) = name.split_once('.').unwrap_or((name, ""));
        if connection.is_empty() || connection.contains('*') || device.is_empty() {
            return Err(format!(
                "`{name}` is no device: it is `<connection>.<device>` or `<connection>.*`"
            ));
        }
        match device {
            "*" => Ok(Self::Of(format!("{connection}."))),
            device if device.contains('*') => Err(format!(
                "`{name}` is no device: `*` stands for all of a connection's devices, by itself"
            )),
            _ => Ok(Self::Named(name.to_owned())),
        }
    }

    fn has(&self, device: &str) -> bool {
        match self {
            Self::Named(name) => device == name,
            Self::Of(beginning) => device.starts_with(beginning),
        }
    }
}

#[derive(Debug)]
struct Rule {
    says: Says,
    devices: Option<Devices>,
    kind: Option<String>,
    action: Option<String>,
    conditions: Vec<Condition>,
    tainted: Option<bool>,
    reason: String,
}

impl Rule {
    fn read(written: WrittenRule, kinds: &Kinds) -> Result<Self, String> {
        let kind = match &written.kind {
            None => None,
            Some(name) => Some(
                kinds
                    .get(name)
                    .ok_or_else(|| format!("there is no kind `{name}`"))?,
            ),
        };
        let mut conditions = Vec::new();
        if let Some(name) = &written.action {
            let kind = kind.ok_or("with `action` it has to name the `kind` too")?;
            let action = kind
                .actions
                .get(name)
                .ok_or_else(|| format!("the kind has no action `{name}`"))?;
            for (field, pattern) in &written.arguments {
                conditions.push(Condition::read(&action.arguments, field, pattern)?);
            }
        } else if !written.arguments.is_empty() {
            return Err("with `arguments` it has to name the `action` too".to_owned());
        }
        let usual = match written.verdict {
            Says::Allow => "",
            Says::Deny => "a rule does not allow it",
            Says::Ask => "a rule wants a person to say",
        };
        Ok(Self {
            says: written.verdict,
            devices: written.device.as_deref().map(Devices::read).transpose()?,
            kind: written.kind,
            action: written.action,
            conditions,
            tainted: written.tainted,
            reason: written.reason.unwrap_or_else(|| usual.to_owned()),
        })
    }

    /// Whether the rule is about such an action, whatever its arguments are.
    fn is_about(&self, checked: &Checked<'_>) -> bool {
        self.devices
            .as_ref()
            .is_none_or(|devices| devices.has(&checked.device))
            && self.kind.as_ref().is_none_or(|kind| kind == checked.kind)
            && self
                .action
                .as_ref()
                .is_none_or(|action| *action == checked.action.rule.r#type)
            && self
                .tainted
                .is_none_or(|tainted| tainted == checked.tainted)
    }
}

/// The rules of one checker.
#[derive(Debug)]
pub struct Rules {
    default: Says,
    rules: Vec<Rule>,
}

impl Rules {
    /// Reads them from the settings.
    ///
    /// # Errors
    ///
    /// When one of them cannot be used, with its number.
    pub fn read(settings: Struct, kinds: &Kinds) -> Result<Self, RulesError> {
        let written: Written = serde_json::from_value(Value::Object(object(settings)))
            .map_err(RulesError::Settings)?;
        let rules = written.rules.into_iter().enumerate();
        let rules = rules.map(|(at, rule)| {
            Rule::read(rule, kinds).map_err(|problem| RulesError::Rule {
                number: at + 1,
                problem,
            })
        });
        Ok(Self {
            default: written.default,
            rules: rules.collect::<Result<_, _>>()?,
        })
    }

    /// What they say of an action. Of several rules the strictest counts, and the default only when
    /// there is none.
    pub fn judge(&self, checked: &Checked<'_>) -> (Judgement, String) {
        let mut asks = None;
        let mut allowed = false;
        let mut not_looked_at = None;
        for rule in self.rules.iter().filter(|rule| rule.is_about(checked)) {
            let arguments = &checked.arguments;
            if rule.says == Says::Allow {
                if !rule.conditions.iter().all(|one| one.fits_all(arguments)) {
                    continue;
                }
                // Without conditions it allows the action whatever it holds.
                let more = (!rule.conditions.is_empty())
                    .then(|| beyond(arguments, &rule.conditions))
                    .flatten();
                match more {
                    Some(field) => not_looked_at = Some(field),
                    None => allowed = true,
                }
            } else if rule.conditions.iter().all(|one| one.fits_one(arguments)) {
                if rule.says == Says::Deny {
                    return (Judgement::Deny, rule.reason.clone());
                }
                asks.get_or_insert(&rule.reason);
            }
        }
        if let Some(reason) = asks {
            return (Judgement::Ask, reason.clone());
        }
        if allowed {
            return (Judgement::Allow, String::new());
        }
        let because = match not_looked_at {
            Some(field) => format!("no rule allows it with the field `{field}`"),
            None => "no rule allows it".to_owned(),
        };
        match self.default {
            Says::Allow => (Judgement::Allow, String::new()),
            Says::Deny => (Judgement::Deny, because),
            Says::Ask => (Judgement::Ask, because),
        }
    }
}

fn object(settings: Struct) -> Map<String, Value> {
    let fields = settings.fields.into_iter();
    fields.map(|(name, value)| (name, json(value))).collect()
}

fn json(setting: Setting) -> Value {
    match setting.kind {
        None | Some(SettingKind::NullValue(_)) => Value::Null,
        Some(SettingKind::BoolValue(value)) => Value::Bool(value),
        Some(SettingKind::NumberValue(number)) => {
            Number::from_f64(number).map_or(Value::Null, Value::Number)
        }
        Some(SettingKind::StringValue(text)) => Value::String(text),
        Some(SettingKind::ListValue(list)) => {
            Value::Array(list.values.into_iter().map(json).collect())
        }
        Some(SettingKind::StructValue(fields)) => Value::Object(object(fields)),
    }
}
