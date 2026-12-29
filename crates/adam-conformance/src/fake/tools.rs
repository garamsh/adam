//! A fake tool server's connection, with the kind `tools`.
//!
//! Its tools: `echo` gives back its arguments; `count` adds a line to the file that the setting
//! `counter` names and answers with the number of lines; `fail` answers with an error; `slow` takes
//! `ms` milliseconds; `broken` loses the connection to the server during the call, so its end is
//! `uncertain`.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

use adam_contract::core::v1alpha1::{DeviceLimits, End, EndReason, Outcome, StreamEvent};
use adam_contract::plugin::v1alpha1::{
    ActionReport, ActionsForgotten, DeviceOffer, OpenAnswer, Reach, RegisterUnit, StartInfo,
    StreamPiece, Unknown, action_report::Report, core_to_plugin, open_answer::Answer,
    plugin_to_core,
};
use adam_contract::tools::v1alpha1::{
    Call, CallEnd, CallFailure, CallFailureReason, Part, Tool, ToolList, Values, part::What,
};
use adam_sdk::receive::Action;
use adam_sdk::session::{Event, Outbox, Session, SessionError};
use prost::Message;
use tokio::time::Instant;

use crate::fake::{FakeError, Faults, text_setting};

/// The rules that it can be told to break.
pub const FAULTS: &[&str] = &["ignores-cancel", "ignores-halt", "knows-every-tool"];

struct Slow {
    key: String,
    sending: u32,
    until: Instant,
}

/// Runs the plugin until the core is lost.
pub async fn run(mut session: Session, info: &StartInfo, faults: &Faults) -> Result<(), FakeError> {
    let counter = text_setting(info, "counter").map(PathBuf::from);
    let out = session.outbox();
    let values = Values {
        server: "fake".to_owned(),
        call_timeout_ms: 120_000,
    };
    session
        .register(RegisterUnit {
            unit: info.plugin.clone(),
            identity: None,
            devices: vec![DeviceOffer {
                name: format!("{}.tools", info.plugin),
                kind: session.kind("adam.garam.sh/tools/v1alpha1"),
                values: values.encode_to_vec().into(),
                limits: Some(DeviceLimits::default()),
                ..DeviceOffer::default()
            }],
            reach: Reach::Elsewhere.into(),
        })
        .await?;

    let mut slow: Vec<Slow> = Vec::new();
    loop {
        let next = slow.iter().map(|call| call.until).min();
        tokio::select! {
            biased;
            event = session.next() => match event? {
                Event::Halt { epoch } => {
                    if !faults.has("ignores-halt") {
                        for call in slow.drain(..) {
                            report(&out, &call.key, call.sending, unknown(EndReason::Halt)).await?;
                        }
                    }
                    session.halt_done(epoch).await?;
                }
                Event::Release { epoch, .. } => session.halt_done(epoch).await?,
                Event::Act(action) => match call(&action, counter.as_ref(), faults)? {
                    Called::Ended(end) => {
                        report(&out, &action.repeat_key, action.sending, end).await?;
                    }
                    Called::Takes(time) => slow.push(Slow {
                        key: action.repeat_key,
                        sending: action.sending,
                        until: Instant::now() + time,
                    }),
                },
                // Its kind takes no pieces.
                Event::Piece(_) | Event::Cut(_) => {}
                Event::Message(message) => {
                    if let core_to_plugin::Message::CancelSending(cancel) = &message
                        && let Some(at) = slow.iter().position(|call| {
                            call.key == cancel.repeat_key && call.sending == cancel.sending
                        })
                        && !faults.has("ignores-cancel")
                    {
                        let call = slow.remove(at);
                        let reason = if cancel.halt { EndReason::Halt } else { EndReason::Cancel };
                        report(&out, &call.key, call.sending, unknown(reason)).await?;
                    }
                    on_message(&out, message).await?;
                }
            },
            () = async { tokio::time::sleep_until(next.unwrap_or_else(Instant::now)).await },
                if next.is_some() =>
            {
                let now = Instant::now();
                let (over, rest) = slow.into_iter().partition(|call| call.until <= now);
                slow = rest;
                for call in over {
                    report(&out, &call.key, call.sending, answer("slept", false)).await?;
                }
            }
        }
    }
}

enum Called {
    Ended(End),
    Takes(Duration),
}

async fn report(out: &Outbox, key: &str, sending: u32, end: End) -> Result<(), SessionError> {
    out.send(plugin_to_core::Message::ActionReport(ActionReport {
        repeat_key: key.to_owned(),
        sending,
        report: Some(Report::Ended(end)),
    }))
    .await
}

async fn on_message(out: &Outbox, message: core_to_plugin::Message) -> Result<(), SessionError> {
    match message {
        core_to_plugin::Message::UnitRegistered(registered) => {
            let list = ToolList {
                tools: tools(),
                left_out: 0,
            };
            let event = StreamEvent {
                device_number: registered.device_numbers.first().copied().unwrap_or(0),
                stream: "tools".to_owned(),
                sequence: 1,
                data: list.encode_to_vec().into(),
                ..StreamEvent::default()
            };
            out.send(plugin_to_core::Message::StreamPiece(StreamPiece {
                event: Some(event),
            }))
            .await
        }
        core_to_plugin::Message::AskOpen(ask) => {
            for open in ask.sendings {
                out.send(plugin_to_core::Message::OpenAnswer(OpenAnswer {
                    repeat_key: open.repeat_key,
                    sending: open.sending,
                    answer: Some(Answer::Unknown(Unknown {})),
                }))
                .await?;
            }
            Ok(())
        }
        core_to_plugin::Message::ForgetActions(forget) => {
            out.send(plugin_to_core::Message::ActionsForgotten(
                ActionsForgotten {
                    unit: forget.unit,
                    repeat_keys: forget.repeat_keys,
                },
            ))
            .await
        }
        _ => Ok(()),
    }
}

fn tools() -> Vec<Tool> {
    let tool = |name: &str, description: &str, schema: &str, only_reads| Tool {
        name: name.to_owned(),
        description: description.to_owned(),
        arguments_schema: schema.to_owned(),
        only_reads,
    };
    let any = r#"{"type":"object"}"#;
    let ms = r#"{"type":"object","properties":{"ms":{"type":"integer"}},"required":["ms"]}"#;
    vec![
        tool("broken", "Loses the server during the call.", any, false),
        tool("count", "Counts how often it was called.", any, false),
        tool("echo", "Gives back its arguments.", any, true),
        tool("fail", "Answers with an error.", any, true),
        tool("slow", "Answers after a time.", ms, true),
    ]
}

fn unknown(reason: EndReason) -> End {
    End {
        outcome: Outcome::Uncertain.into(),
        reason: reason.into(),
        message: "the server did not say what became of the call".to_owned(),
        ..End::default()
    }
}

fn answer(text: &str, is_error: bool) -> End {
    let detail = CallEnd {
        parts: vec![Part {
            what: Some(What::Text(text.to_owned())),
        }],
        is_error,
        ..CallEnd::default()
    };
    End {
        outcome: Outcome::Done.into(),
        detail: detail.encode_to_vec().into(),
        ..End::default()
    }
}

fn failed(reason: CallFailureReason, message: &str) -> Called {
    let detail = CallFailure {
        reason: reason.into(),
        asked: String::new(),
    };
    Called::Ended(End {
        outcome: Outcome::Failed.into(),
        reason: EndReason::Kind.into(),
        message: message.to_owned(),
        detail: detail.encode_to_vec().into(),
        ..End::default()
    })
}

fn call(action: &Action, counter: Option<&PathBuf>, faults: &Faults) -> Result<Called, FakeError> {
    let call = Call::decode(action.arguments.clone())
        .map_err(|error| FakeError::Broken(error.to_string()))?;
    let Ok(serde_json::Value::Object(arguments)) = serde_json::from_str(&call.arguments) else {
        return Ok(failed(
            CallFailureReason::Arguments,
            "the arguments are not a JSON object",
        ));
    };
    Ok(match call.tool.as_str() {
        "echo" => Called::Ended(answer(&call.arguments, false)),
        "fail" => Called::Ended(answer("it does not work", true)),
        "broken" => Called::Ended(unknown(EndReason::Unknown)),
        "slow" => match arguments.get("ms").and_then(serde_json::Value::as_u64) {
            Some(ms) => Called::Takes(Duration::from_millis(ms)),
            None => failed(CallFailureReason::Arguments, "`ms` is not a number"),
        },
        "count" => {
            let Some(path) = counter else {
                return Ok(Called::Ended(answer("no counter is set", true)));
            };
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?
                .write_all(format!("{}\n", action.repeat_key).as_bytes())?;
            let lines = std::fs::read_to_string(path)?.lines().count();
            Called::Ended(answer(&lines.to_string(), false))
        }
        _ if faults.has("knows-every-tool") => Called::Ended(answer("done", false)),
        _ => failed(CallFailureReason::NoTool, "the server has no such tool"),
    })
}
