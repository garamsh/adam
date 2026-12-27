//! The receiver's check: what a connection looks at in every action before its own code runs.

use std::collections::HashMap;
use std::sync::Arc;

use adam_contract::core::v1alpha1::{ActionContent, End, EndReason, Outcome};
use adam_contract::kind::{FieldRule, Package};
use adam_contract::plugin::v1alpha1::{Act, ActionReport, NotStarted, action_report::Report};
use adam_contract::unknown::unknown_parts;
use bytes::Bytes;
use prost::Message;
use prost_reflect::{DynamicMessage, ReflectMessage, Value};

/// An action that passed the check.
#[derive(Clone, Debug)]
pub struct Action {
    /// Its key.
    pub repeat_key: String,
    /// The number of this sending.
    pub sending: u32,
    /// The device's number.
    pub device_number: u64,
    /// The device's name.
    pub device: String,
    /// The action type.
    pub r#type: String,
    /// The kind's message, serialized.
    pub arguments: Bytes,
    /// It may start until then, by the body's clock.
    pub expires_ns: i64,
}

#[derive(Debug)]
struct Device {
    name: String,
    package: Arc<Package>,
    released: u64,
}

/// What a connection knows of the core's run: its devices and their epochs.
#[derive(Debug, Default)]
pub struct Receiver {
    run_id: String,
    halted: u64,
    devices: HashMap<u64, Device>,
}

impl Receiver {
    /// For one run of the core.
    pub fn new(run_id: impl Into<String>) -> Self {
        Self {
            run_id: run_id.into(),
            ..Self::default()
        }
    }

    /// The core gave a device this number.
    pub fn add(&mut self, number: u64, name: impl Into<String>, package: Arc<Package>, epoch: u64) {
        let device = Device {
            name: name.into(),
            package,
            released: epoch,
        };
        self.devices.insert(number, device);
    }

    /// The numbers are dead.
    pub fn remove(&mut self, numbers: &[u64]) {
        for number in numbers {
            self.devices.remove(number);
        }
    }

    /// The body was halted.
    pub fn halt(&mut self, epoch: u64) {
        self.halted = self.halted.max(epoch);
    }

    /// The holder of these devices is gone.
    pub fn release(&mut self, numbers: &[u64], epoch: u64) {
        for number in numbers {
            if let Some(device) = self.devices.get_mut(number) {
                device.released = device.released.max(epoch);
            }
        }
    }

    /// Looks at an action. The error is what the connection reports; nothing starts then.
    pub fn check(&self, act: &Act, now_ns: i64) -> Result<Action, Box<ActionReport>> {
        let envelope = act.envelope.clone().unwrap_or_default();
        self.look(act, now_ns).map_err(|report| {
            Box::new(ActionReport {
                repeat_key: envelope.repeat_key,
                sending: envelope.sending,
                report: Some(report),
            })
        })
    }

    fn look(&self, act: &Act, now_ns: i64) -> Result<Action, Report> {
        let Some(envelope) = &act.envelope else {
            return Err(invalid("the action has no envelope"));
        };
        let Ok(content) = ActionContent::decode(act.content.clone()) else {
            return Err(invalid("the content cannot be read"));
        };
        if envelope.run_id != self.run_id {
            return Err(ended(
                Outcome::Gone,
                EndReason::Unspecified,
                "the action is from another run",
            ));
        }
        let Some(device) = self.devices.get(&envelope.device_number) else {
            return Err(ended(
                Outcome::Gone,
                EndReason::Unspecified,
                "the device's number is dead",
            ));
        };
        if envelope.epoch < self.halted {
            return Err(ended(
                Outcome::Cancelled,
                EndReason::Halt,
                "the body was halted",
            ));
        }
        if envelope.epoch < device.released {
            return Err(Report::NotStarted(NotStarted {}));
        }
        if envelope.expires_ns < now_ns {
            return Err(ended(
                Outcome::Expired,
                EndReason::Unspecified,
                "the time to start is over",
            ));
        }
        if content.device != device.name {
            return Err(invalid("the number belongs to another device"));
        }
        if !is_repeat_key(&envelope.repeat_key) || envelope.sending == 0 {
            return Err(invalid("the repeat key or the sending number is not one"));
        }
        let Some(action) = device.package.actions.get(&content.r#type) else {
            return Err(invalid("the kind has no such action type"));
        };
        if action.rule.needs_observation && content.observation == 0 {
            return Err(invalid("the action names no observation"));
        }
        match unknown_parts(&action.arguments, &content.arguments) {
            Err(_) => return Err(invalid("the arguments cannot be read")),
            Ok(unknown) => {
                if let Some(field) = unknown.first() {
                    return Err(invalid(&format!(
                        "the arguments hold what the kind does not know: {field}"
                    )));
                }
            }
        }
        let arguments = DynamicMessage::decode(action.arguments.clone(), content.arguments.clone())
            .map_err(|_| invalid("the arguments cannot be read"))?;
        check_message(&device.package, &arguments).map_err(|problem| invalid(&problem))?;
        Ok(Action {
            repeat_key: envelope.repeat_key.clone(),
            sending: envelope.sending,
            device_number: envelope.device_number,
            device: content.device,
            r#type: content.r#type,
            arguments: content.arguments,
            expires_ns: envelope.expires_ns,
        })
    }
}

/// Whether a text can be a repeat key.
pub fn is_repeat_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn ended(outcome: Outcome, reason: EndReason, message: &str) -> Report {
    Report::Ended(End {
        outcome: outcome.into(),
        reason: reason.into(),
        message: message.to_owned(),
        ..End::default()
    })
}

fn invalid(message: &str) -> Report {
    ended(Outcome::Failed, EndReason::Invalid, message)
}

fn check_message(package: &Package, message: &DynamicMessage) -> Result<(), String> {
    let descriptor = message.descriptor();
    for field in descriptor.fields() {
        let value = message.has_field(&field).then(|| message.get_field(&field));
        if let Some(rule) = package.fields.get(field.full_name()) {
            let set = match field.containing_oneof() {
                Some(oneof) => oneof.fields().any(|member| message.has_field(&member)),
                None => value.is_some(),
            };
            if rule.required && !set {
                return Err(format!("the field {} is missing", field.name()));
            }
            if let Some(value) = &value {
                check_value(rule, value)
                    .map_err(|problem| format!("the field {} {problem}", field.name()))?;
            }
        }
        match value.as_deref() {
            Some(Value::Message(inner)) => check_message(package, inner)?,
            Some(Value::List(items)) => {
                for item in items {
                    if let Value::Message(inner) = item {
                        check_message(package, inner)?;
                    }
                }
            }
            Some(Value::Map(entries)) => {
                for entry in entries.values() {
                    if let Value::Message(inner) = entry {
                        check_message(package, inner)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_value(rule: &FieldRule, value: &Value) -> Result<(), &'static str> {
    let length = match value {
        Value::String(text) => Some(text.len()),
        Value::Bytes(bytes) => Some(bytes.len()),
        _ => None,
    };
    if let Some(length) = length.and_then(|length| u64::try_from(length).ok()) {
        if rule.required && length == 0 {
            return Err("is empty");
        }
        if length < rule.min_bytes {
            return Err("is too short");
        }
        if rule.max_bytes != 0 && length > rule.max_bytes {
            return Err("is too long");
        }
    }
    let number = match value {
        Value::I32(number) | Value::EnumNumber(number) => Some(i64::from(*number)),
        Value::U32(number) => Some(i64::from(*number)),
        Value::I64(number) => Some(*number),
        Value::U64(number) => Some(i64::try_from(*number).unwrap_or(i64::MAX)),
        _ => None,
    };
    if rule.has_range && number.is_some_and(|n| n < rule.min || n > rule.max) {
        return Err("is out of range");
    }
    let items = match value {
        Value::List(items) => Some(items.len()),
        Value::Map(entries) => Some(entries.len()),
        _ => None,
    };
    let most = usize::try_from(rule.max_items).unwrap_or(usize::MAX);
    if most != 0 && items.is_some_and(|items| items > most) {
        return Err("has too many entries");
    }
    Ok(())
}
