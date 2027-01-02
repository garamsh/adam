//! What a person reads.

use std::fmt::Write as _;

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1beta1::event::Data;
use adam_contract::body::v1beta1::{Event, HaltState, Status};
use adam_contract::core::v1beta1::{BrainActivity, Outcome};
use adam_contract::plugin::v1beta1::input;
use adam_contract::text::v1beta1::Heard;
use jiff::Timestamp;
use jiff::tz::TimeZone;
use prost::Message as _;
use prost_reflect::{DescriptorPool, DynamicMessage, SerializeOptions};
use unicode_general_category::{GeneralCategory as Category, get_general_category};

use crate::Failure;

/// Keeps a text of a model or a program from driving the terminal it is shown on.
pub fn printable(text: &str) -> String {
    let shown = |c: char| {
        // The two joiners of letters and emoji drive nothing.
        matches!(c, '\n' | '\t' | '\u{200c}' | '\u{200d}')
            || !matches!(
                get_general_category(c),
                Category::Control
                    | Category::Format
                    | Category::LineSeparator
                    | Category::ParagraphSeparator
                    | Category::PrivateUse
                    | Category::Unassigned
                    | Category::Surrogate
            )
    };
    text.chars()
        .map(|c| {
            if shown(c) {
                c
            } else {
                char::REPLACEMENT_CHARACTER
            }
        })
        .collect()
}

/// The name of a value of an enum, as a person reads it.
fn words(name: &str, prefix: &str) -> String {
    let name = name.strip_prefix(prefix).unwrap_or(name);
    name.to_lowercase().replace('_', " ")
}

fn activity(value: i32) -> String {
    match BrainActivity::try_from(value) {
        Ok(activity) => words(activity.as_str_name(), "BRAIN_ACTIVITY_"),
        Err(_) => value.to_string(),
    }
}

fn outcome(value: i32) -> String {
    match Outcome::try_from(value) {
        Ok(outcome) => words(outcome.as_str_name(), "OUTCOME_"),
        Err(_) => value.to_string(),
    }
}

pub fn halt(halt: &HaltState) -> String {
    if !halt.halted {
        return "not halted".to_owned();
    }
    let mut text = format!("halted by {}, halt {}", halt.by, halt.number);
    if !halt.reason.is_empty() {
        text = format!("{text}: {}", halt.reason);
    }
    text
}

/// The time of day where the person is.
fn clock(event: &Event) -> String {
    let (seconds, nanos) = event.time.map_or((0, 0), |time| (time.seconds, time.nanos));
    let time = Timestamp::new(seconds, nanos).unwrap_or_default();
    let here = time.to_zoned_datetime(TimeZone::system());
    format!(
        "{:02}:{:02}:{:02}",
        here.hour(),
        here.minute(),
        here.second()
    )
}

/// One event as a line. Lines that follow the first are set in, so that no text looks like an event
/// of its own.
pub fn event(event: &Event) -> String {
    let line = format!(
        "{} {} {} {}",
        event.id,
        clock(event),
        event.source,
        said(event)
    );
    printable(&line).replace('\n', "\n    ")
}

fn said(event: &Event) -> String {
    match &event.data {
        Some(Data::Input(data)) => {
            let input = data.input.clone().unwrap_or_default();
            let heard = match input.what {
                Some(input::What::Said(said)) => said.heard.unwrap_or_default(),
                _ => Heard::default(),
            };
            format!("input {} to {}: {}", input.number, data.brain, heard.text)
        }
        Some(Data::Said(data)) => {
            let say = data.say.clone().unwrap_or_default();
            format!("said: {}", say.text)
        }
        Some(Data::ActionSent(data)) => {
            let content = data.content.clone().unwrap_or_default();
            format!(
                "action {}: {} on {}",
                data.repeat_key, content.r#type, content.device
            )
        }
        Some(Data::ActionOutput(data)) => {
            let piece = data.piece.clone().unwrap_or_default();
            format!(
                "output of {}: {} bytes of {}",
                data.repeat_key,
                piece.data.len(),
                piece.stream
            )
        }
        Some(Data::ActionEnded(data)) => {
            let end = data.end.clone().unwrap_or_default();
            format!(
                "end of {}: {} {}",
                data.repeat_key,
                outcome(end.outcome),
                end.message
            )
        }
        Some(Data::ActionLearned(data)) => {
            let answer = data.answer.clone().unwrap_or_default();
            format!("more is known of {}", answer.repeat_key)
        }
        Some(Data::Brain(data)) => format!(
            "{} is {} {}",
            data.brain,
            activity(data.activity),
            data.message
        ),
        Some(Data::Plugin(data)) => {
            let state = if data.running { "runs" } else { "ended" };
            format!("plugin {} {state} {}", data.plugin, data.reason)
        }
        Some(Data::Unit(data)) => {
            let state = if data.registered {
                "is there"
            } else {
                "is away"
            };
            format!("unit {} {state} {}", data.unit, data.reason)
        }
        Some(Data::Halt(data)) => halt(data),
        Some(Data::Erased(_)) => "part of a conversation that is forgotten".to_owned(),
        Some(Data::Forgotten(data)) => {
            format!("the conversation of {} is forgotten", data.brain)
        }
        Some(Data::Spec(data)) => {
            format!("revision {} of the spec is in force", data.revision)
        }
        _ => event.r#type.clone(),
    }
}

/// One event in protobuf's JSON form, with the names of the `.proto`, on one line.
pub fn event_json(event: &Event) -> Result<String, Failure> {
    let failed = |why: String| Failure::new(format!("encode an event: {why}"));
    let pool = DescriptorPool::decode(DESCRIPTORS).map_err(|why| failed(why.to_string()))?;
    let descriptor = pool
        .get_message_by_name("adam.body.v1beta1.Event")
        .ok_or_else(|| failed("no description of an event".to_owned()))?;
    let dynamic = DynamicMessage::decode(descriptor, event.encode_to_vec().as_slice())
        .map_err(|why| failed(why.to_string()))?;
    let mut line = Vec::new();
    let mut serializer = serde_json::Serializer::new(&mut line);
    let options = SerializeOptions::new().use_proto_field_name(true);
    dynamic
        .serialize_with_options(&mut serializer, &options)
        .map_err(|why| failed(why.to_string()))?;
    let line = String::from_utf8(line).map_err(|why| failed(why.to_string()))?;
    Ok(escape_controls(&line))
}

/// Writes the control characters that JSON leaves as they are, DEL and U+0080 to U+009F, in its
/// escaped form. They stand only in strings, so the line says the same.
fn escape_controls(line: &str) -> String {
    let mut escaped = String::with_capacity(line.len());
    for c in line.chars() {
        if ('\u{7f}'..='\u{9f}').contains(&c) {
            // Writing to a `String` does not fail.
            let _ = write!(escaped, "\\u{:04x}", u32::from(c));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

pub fn status(name: &str, status: &Status) -> String {
    let mut lines = vec![
        format!("{name}: {}", halt(&status.halt.clone().unwrap_or_default())),
        format!(
            "spec revision {}, last event {}",
            status.revision, status.last_event
        ),
    ];
    // A body with no spec has no work, but it is not ready for any either.
    if status.revision == 0 {
        lines.push("starting: it has no spec yet".to_owned());
    } else if status.idle {
        lines.push("idle".to_owned());
    }
    if status.disk_full {
        lines.push("the disk is full: nothing new is taken".to_owned());
    }
    if !status.launcher_answers {
        lines.push("the launcher does not answer".to_owned());
    }
    for brain in &status.brains {
        if brain.activity != i32::from(BrainActivity::Unspecified) {
            lines.push(format!(
                "brain {}: {} {}",
                brain.brain,
                activity(brain.activity),
                brain.message
            ));
        }
    }
    for plugin in &status.plugins {
        let state = if plugin.running {
            "running"
        } else {
            "not running"
        };
        lines.push(format!(
            "plugin {}: {state} {}",
            plugin.plugin, plugin.reason
        ));
    }
    for unit in &status.units {
        let state = if unit.registered {
            "registered"
        } else {
            "away"
        };
        lines.push(format!("unit {}: {state} {}", unit.unit, unit.reason));
    }
    for key in &status.open_actions {
        lines.push(format!("open action {key}"));
    }
    lines.push(String::new());
    printable(&lines.join("\n"))
}
