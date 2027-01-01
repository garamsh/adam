//! The receiver's check: what a connection looks at in every action, and in every piece of an output
//! that flows, before its own code runs.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use adam_contract::core::v1alpha1::{self as core, ActionContent, End, EndReason, Outcome};
use adam_contract::kind::{FieldRule, Package};
use adam_contract::plugin::v1alpha1::{
    Act, ActionReport, NotStarted, Release, TakePiece, action_report::Report,
};
use adam_contract::unknown::unknown_in;
use bytes::Bytes;
use prost::Message;
use prost_reflect::{DynamicMessage, MessageDescriptor, ReflectMessage, Value};

use crate::scan::scan;
use crate::unapplied::{MOST_UNAPPLIED, Unapplied, size_of};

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
    /// The sequence number of the event it was decided from. 0: it names none.
    pub observation: u64,
}

/// A piece of an output that flows that passed the check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Piece {
    /// The key of the action that opened the output.
    pub repeat_key: String,
    /// The number of its sending.
    pub sending: u32,
    /// Where it begins, counted from the start of the output in the kind's unit.
    pub position: u64,
    /// Where it ends.
    pub next_position: u64,
    /// The kind's message, serialized. Empty in a last piece that holds nothing.
    pub data: Bytes,
    /// No more pieces follow.
    pub last: bool,
}

/// An output that takes no more pieces and has to stop. The connection drops what it has taken and
/// not applied, fills in how much it applied, and reports the end.
#[derive(Clone, Debug, PartialEq)]
pub struct Cut {
    /// The key of the action that opened the output.
    pub repeat_key: String,
    /// The number of its sending.
    pub sending: u32,
    /// How it ends, without the position.
    pub end: End,
}

#[derive(Debug)]
struct Device {
    name: String,
    package: Arc<Package>,
    released: u64,
    /// The device whose events its actions are decided from.
    seen_on: u64,
}

/// An output that flows and has not ended.
#[derive(Debug)]
struct Output {
    device_number: u64,
    epoch: u64,
    package: Arc<Package>,
    piece: MessageDescriptor,
    /// Where the next piece begins.
    next: u64,
    /// The last piece has come.
    whole: bool,
    unapplied: Unapplied,
}

/// What a connection knows of the core's run: its devices with their epochs, and the outputs that
/// flow to them.
#[derive(Debug, Default)]
pub struct Receiver {
    run_id: String,
    halted: u64,
    devices: HashMap<u64, Device>,
    /// Epochs of releases that came before the number they name, since the two sockets have no order
    /// between them.
    released: HashMap<u64, u64>,
    /// By key and sending.
    outputs: HashMap<(String, u32), Output>,
    /// Sendings that were cut off and are not open here. The action of one may still come, for the
    /// same reason.
    cut_early: HashSet<(String, u32)>,
    /// The sequence numbers of the events of each device that hold, from the first to the last.
    seen: HashMap<u64, (u64, u64)>,
    /// The devices that a person has.
    taken: HashSet<u64>,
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
            released: epoch.max(self.released.remove(&number).unwrap_or(0)),
            seen_on: number,
        };
        self.devices.insert(number, device);
    }

    /// The device is seen on this other one, whose events its actions are decided from.
    pub fn seen_on(&mut self, number: u64, on: u64) {
        if let Some(device) = self.devices.get_mut(&number) {
            device.seen_on = on;
        }
    }

    /// Of the events of this device those hold that the connection sent from `since` to `last`.
    pub fn holds(&mut self, number: u64, since: u64, last: u64) {
        if self.devices.contains_key(&number) {
            self.seen.insert(number, (since, last));
        }
    }

    /// A person has these devices and no others.
    pub fn taken(&mut self, numbers: &HashSet<u64>) {
        self.taken.clone_from(numbers);
    }

    /// The numbers are dead.
    pub fn remove(&mut self, numbers: &[u64]) {
        for number in numbers {
            self.devices.remove(number);
            self.seen.remove(number);
        }
        self.outputs
            .retain(|_, output| !numbers.contains(&output.device_number));
    }

    /// The body was halted. Returns the outputs from before, which have to stop.
    pub fn halt(&mut self, epoch: u64) -> Vec<Cut> {
        self.halted = self.halted.max(epoch);
        self.cut(EndReason::Halt, "the body was halted", |output| {
            output.epoch < epoch
        })
    }

    fn cut(&mut self, reason: EndReason, why: &str, which: impl Fn(&Output) -> bool) -> Vec<Cut> {
        self.outputs
            .extract_if(|_, output| which(output))
            .map(|(key, _)| cut_of(key, end(Outcome::Cancelled, reason, why.to_owned())))
            .collect()
    }

    /// The holder of these devices is gone or another. Returns its outputs that have to stop: all of them
    /// when another brain has the devices now, and else those whose last piece had not come.
    pub fn release(&mut self, release: &Release) -> Vec<Cut> {
        let epoch = release.epoch;
        for number in &release.device_numbers {
            let released = match self.devices.get_mut(number) {
                Some(device) => &mut device.released,
                None => self.released.entry(*number).or_default(),
            };
            *released = epoch.max(*released);
        }
        self.cut(EndReason::SenderGone, "who sent it is gone", |output| {
            (release.handed_over || !output.whole)
                && output.epoch < epoch
                && release.device_numbers.contains(&output.device_number)
        })
    }

    /// The output is cut off: it takes no more pieces. Returns nothing for one that is not open here.
    /// When its action comes after this, it does not pass.
    pub fn cut_off(&mut self, repeat_key: &str, sending: u32) -> Option<Cut> {
        let key = (repeat_key.to_owned(), sending);
        if self.outputs.remove(&key).is_none() {
            self.cut_early.insert(key);
            return None;
        }
        let end = end(Outcome::Cancelled, EndReason::Cancel, String::new());
        Some(cut_of(key, end))
    }

    /// The action is cancelled, on the socket that brought it: its output takes no more pieces, and
    /// the action does not come any more.
    pub fn cancelled(&mut self, repeat_key: &str, sending: u32) {
        let key = (repeat_key.to_owned(), sending);
        self.outputs.remove(&key);
        self.cut_early.remove(&key);
    }

    /// The core is done with these keys, for all their sendings.
    pub fn forget(&mut self, repeat_keys: &[String]) {
        self.cut_early.retain(|(key, _)| !repeat_keys.contains(key));
    }

    /// The conversation whose keys begin with this is forgotten. Returns its outputs, which have to
    /// stop, those whose last piece had come among them.
    pub fn erase(&mut self, key_prefix: &str) -> Vec<Cut> {
        self.cut_early
            .retain(|(key, _)| !key.starts_with(key_prefix));
        self.outputs
            .extract_if(|(key, _), _| key.starts_with(key_prefix))
            .map(|(key, _)| {
                let why = "its conversation is forgotten".to_owned();
                cut_of(key, end(Outcome::Cancelled, EndReason::SenderGone, why))
            })
            .collect()
    }

    /// The connection reported how much of an output is applied.
    pub fn reached(&mut self, repeat_key: &str, sending: u32, position: u64) {
        if let Some(output) = self.outputs.get_mut(&(repeat_key.to_owned(), sending)) {
            output.unapplied.applied(position);
        }
    }

    /// The connection reported the end of a sending, or that it was not started.
    pub fn ended(&mut self, repeat_key: &str, sending: u32) {
        self.outputs.remove(&(repeat_key.to_owned(), sending));
    }

    /// Looks at an action. The error is what the connection reports; nothing starts then.
    pub fn check(&mut self, act: &Act, now_ns: i64) -> Result<Action, Box<ActionReport>> {
        let envelope = act.envelope.clone().unwrap_or_default();
        let key = (envelope.repeat_key.clone(), envelope.sending);
        let looked = match self.look(act, now_ns) {
            Ok((_, Some(_))) if self.cut_early.contains(&key) => Err(ended(
                Outcome::Cancelled,
                EndReason::Cancel,
                "it was cut off before it came",
            )),
            looked => looked,
        };
        match looked {
            Ok((action, output)) => {
                if let Some(output) = output {
                    // The same sending once more is the same output.
                    self.outputs.entry(key).or_insert(output);
                }
                Ok(action)
            }
            Err(mut report) => {
                if let Report::Ended(end) = &mut report
                    && self.opens_an_output(act)
                {
                    end.position = Some(0);
                }
                Err(Box::new(ActionReport {
                    repeat_key: envelope.repeat_key,
                    sending: envelope.sending,
                    report: Some(report),
                }))
            }
        }
    }

    /// Whether the action is one that takes pieces, as far as the device is known.
    fn opens_an_output(&self, act: &Act) -> bool {
        let number = act.envelope.as_ref().map(|envelope| envelope.device_number);
        let device = number.and_then(|number| self.devices.get(&number));
        let content = ActionContent::decode(act.content.clone());
        device
            .zip(content.ok())
            .and_then(|(device, content)| device.package.actions.get(&content.r#type))
            .is_some_and(|action| action.piece.is_some())
    }

    /// Looks at a piece. Returns nothing for one of an output that is not open: its end is on the
    /// way. The error is an output that ends with this piece, which is not applied.
    pub fn check_piece(&mut self, take: &TakePiece) -> Option<Result<Piece, Cut>> {
        let key = (take.repeat_key.clone(), take.sending);
        let unapplied = self.unapplied();
        let output = self.outputs.get_mut(&key)?;
        match output.look(take.piece.as_ref(), unapplied) {
            Ok((position, next_position, data, last)) => {
                output.next = next_position;
                output.whole = last;
                if let Some(piece) = &take.piece {
                    output.unapplied.sent(piece);
                }
                Some(Ok(Piece {
                    repeat_key: key.0,
                    sending: key.1,
                    position,
                    next_position,
                    data,
                    last,
                }))
            }
            Err(problem) => {
                self.outputs.remove(&key);
                let end = end(Outcome::Failed, EndReason::Invalid, problem);
                Some(Err(cut_of(key, end)))
            }
        }
    }

    /// What this connection has to apply, over all its outputs.
    fn unapplied(&self) -> usize {
        let outputs = self.outputs.values();
        outputs.map(|output| output.unapplied.bytes()).sum()
    }

    fn look(&self, act: &Act, now_ns: i64) -> Result<(Action, Option<Output>), Report> {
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
        if self.taken.contains(&envelope.device_number) {
            return Err(ended(
                Outcome::Failed,
                EndReason::Taken,
                "a person has the device",
            ));
        }
        self.look_at_observation(device, content.observation, action.rule.needs_observation)?;
        check_kind_message(&device.package, &action.arguments, &content.arguments)
            .map_err(|problem| invalid(&problem))?;
        let output = action.piece.as_ref().map(|piece| Output {
            device_number: envelope.device_number,
            epoch: envelope.epoch,
            package: Arc::clone(&device.package),
            piece: piece.clone(),
            next: 0,
            whole: false,
            unapplied: Unapplied::default(),
        });
        let action = Action {
            repeat_key: envelope.repeat_key.clone(),
            sending: envelope.sending,
            device_number: envelope.device_number,
            device: content.device,
            r#type: content.r#type,
            arguments: content.arguments,
            expires_ns: envelope.expires_ns,
            observation: content.observation,
        };
        Ok((action, output))
    }
}

impl Receiver {
    /// An observation that the action needs, or names without need, has to hold. Of a device that shows
    /// nothing none is known, and only an action that needs one is refused for it.
    fn look_at_observation(
        &self,
        device: &Device,
        observation: u64,
        needed: bool,
    ) -> Result<(), Report> {
        match (observation, self.seen.get(&device.seen_on)) {
            (0, _) if needed => Err(invalid("the action names no observation")),
            (0, _) => Ok(()),
            (_, None) if !needed => Ok(()),
            (_, Some((since, last))) if observation <= *last => {
                if observation >= *since {
                    return Ok(());
                }
                Err(ended(
                    Outcome::Failed,
                    EndReason::Stale,
                    "what it was decided from no longer holds",
                ))
            }
            _ => Err(invalid("the action names an observation that there is not")),
        }
    }
}

impl Output {
    /// Where a piece begins and ends, its data, and whether it is the last. `unapplied` is what the
    /// connection has to apply already.
    fn look(
        &self,
        piece: Option<&core::Piece>,
        unapplied: usize,
    ) -> Result<(u64, u64, Bytes, bool), String> {
        let piece = piece.ok_or("the piece is not there")?;
        if self.whole {
            return Err("a piece came after the last".to_owned());
        }
        if piece.position != self.next {
            return Err("the piece does not begin where the one before it ended".to_owned());
        }
        if unapplied + size_of(piece) > MOST_UNAPPLIED {
            return Err("more was sent than the connection may have to apply".to_owned());
        }
        if piece.next_position > piece.position {
            check_kind_message(&self.package, &self.piece, &piece.data)?;
        } else if !piece.last || piece.next_position < piece.position || !piece.data.is_empty() {
            return Err("the piece ends where it begins".to_owned());
        }
        Ok((
            piece.position,
            piece.next_position,
            piece.data.clone(),
            piece.last,
        ))
    }
}

fn cut_of((repeat_key, sending): (String, u32), end: End) -> Cut {
    Cut {
        repeat_key,
        sending,
        end,
    }
}

/// Whether a text can be a repeat key.
pub fn is_repeat_key(key: &str) -> bool {
    (1..=64).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn end(outcome: Outcome, reason: EndReason, message: String) -> End {
    End {
        outcome: outcome.into(),
        reason: reason.into(),
        message,
        ..End::default()
    }
}

fn ended(outcome: Outcome, reason: EndReason, message: &str) -> Report {
    Report::Ended(end(outcome, reason, message.to_owned()))
}

fn invalid(message: &str) -> Report {
    ended(Outcome::Failed, EndReason::Invalid, message)
}

/// Looks at a message of the kind as it came: its form, its unknown parts and its limits.
fn check_kind_message(
    package: &Package,
    descriptor: &MessageDescriptor,
    bytes: &Bytes,
) -> Result<(), String> {
    scan(package, descriptor, bytes)?;
    let message = DynamicMessage::decode(descriptor.clone(), bytes.clone())
        .map_err(|_| "the kind's message cannot be read")?;
    if let Some(part) = unknown_in(&message).first() {
        return Err(format!(
            "the kind's message holds what the kind does not know: {part}"
        ));
    }
    check_message(package, &message)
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
            // A number that nobody sent and that cannot say so is 0 for the connection.
            let zero = value.is_none() && rule.has_range && !field.supports_presence();
            if value.is_some() || zero {
                check_value(rule, &message.get_field(&field))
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
    let most = usize::try_from(rule.max_items).unwrap_or(usize::MAX);
    let too_many = |entries: usize| most != 0 && entries > most;
    match value {
        Value::List(items) if too_many(items.len()) => Err("has too many entries"),
        Value::Map(entries) if too_many(entries.len()) => Err("has too many entries"),
        Value::List(items) => items.iter().try_for_each(|item| check_one(rule, item)),
        Value::String(text) if rule.required && text.is_empty() => Err("is empty"),
        Value::Bytes(bytes) if rule.required && bytes.is_empty() => Err("is empty"),
        _ => check_one(rule, value),
    }
}

fn check_one(rule: &FieldRule, value: &Value) -> Result<(), &'static str> {
    let in_range = match value {
        Value::String(text) => return check_length(rule, text.len()),
        Value::Bytes(bytes) => return check_length(rule, bytes.len()),
        Value::I32(number) => holds(rule, (*number).into()),
        Value::U32(number) => holds(rule, (*number).into()),
        Value::I64(number) => holds(rule, (*number).into()),
        Value::U64(number) => holds(rule, (*number).into()),
        Value::F32(number) => holds_float(rule, (*number).into()),
        Value::F64(number) => holds_float(rule, *number),
        // No range is on these: the package would have been refused.
        Value::Bool(_)
        | Value::EnumNumber(_)
        | Value::Message(_)
        | Value::List(_)
        | Value::Map(_) => true,
    };
    if rule.has_range && !in_range {
        return Err("is out of range");
    }
    Ok(())
}

fn holds(rule: &FieldRule, number: i128) -> bool {
    (i128::from(rule.min)..=i128::from(rule.max)).contains(&number)
}

/// False for NaN. The bounds are exact, since a package with others is refused.
fn holds_float(rule: &FieldRule, number: f64) -> bool {
    (rule.min as f64..=rule.max as f64).contains(&number)
}

fn check_length(rule: &FieldRule, length: usize) -> Result<(), &'static str> {
    let length = u64::try_from(length).unwrap_or(u64::MAX);
    if length < rule.min_bytes {
        return Err("is too short");
    }
    if rule.max_bytes != 0 && length > rule.max_bytes {
        return Err("is too long");
    }
    Ok(())
}
