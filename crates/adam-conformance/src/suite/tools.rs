//! The suite of the kind `tools`: the program under test is a connection to a tool server.
//!
//! The server behind it has to have these tools: `echo` gives back its arguments as text; `count`
//! adds a line to the file `counter` in the check's folder and answers with the number of lines;
//! `fail` answers with an error; `slow` answers after `ms` milliseconds.
//!
//! A server with tools of its own is told by one call that it answers. The checks that need the four
//! tools are left out then, and whether a refused call reached a tool is not seen.

use adam_contract::core::v1alpha1::{Device, End, EndReason, Outcome as Ended};
use adam_contract::plugin::v1alpha1::{
    CancelSending, Halt, core_to_plugin, halt_to_plugin, plugin_to_core,
};
use adam_contract::tools::v1alpha1::{
    Call, CallEnd, CallFailure, CallFailureReason, ToolList, part::What,
};
use prost::Message;

use crate::suite::bench::{Bench, Played};
use crate::suite::connection::{self, Trace};
use crate::suite::{Check, Failure, Outcome, Subject, ensure};

#[derive(Clone, Copy)]
struct Honest;

impl Trace for Honest {
    const KIND: &'static str = "tools";
    const ACTION: &'static str = "call";
    fn arguments(self, bench: &Bench, _: &Device, _: &str) -> Vec<u8> {
        given(bench)
            .unwrap_or_else(|| call("count", "{}"))
            .encode_to_vec()
    }
    // The one counter: only the honest call may have counted.
    fn is_there(self, bench: &Bench, name: &str) -> std::io::Result<bool> {
        if given(bench).is_some() {
            return Ok(name == "honest");
        }
        let counted = bench.work.read_text("counter")?.unwrap_or_default();
        Ok(counted.lines().count() > usize::from(name != "honest"))
    }
}

/// The checks.
pub fn checks() -> Vec<Check> {
    let mut checks = connection::checks(Honest);
    checks.extend([
        Check::new("it lists the tools of the server", lists),
        Check::new("a call gives the answer of the tool", answers),
        Check::new("a tool that fails is done, with an error", errors).for_fake_tools(),
        Check::new("a tool that is not there is a failure", no_tool),
        Check::new("arguments that are no JSON object are a failure", no_object),
        Check::new("a slow call does not hold up the next one", slow).for_fake_tools(),
        Check::new("a cancelled call does not end done", |s| stopped(s, false)).for_fake_tools(),
        Check::new("a halt ends the calls", |s| stopped(s, true)).for_fake_tools(),
    ]);
    checks
}

fn call(tool: &str, arguments: &str) -> Call {
    Call {
        tool: tool.to_owned(),
        arguments: arguments.to_owned(),
    }
}

/// The call that the server under test answers, when it has tools of its own.
fn given(bench: &Bench) -> Option<Call> {
    let (tool, arguments) = bench.subject().call.as_ref()?;
    Some(call(tool, arguments))
}

async fn open(subject: Subject) -> Result<(Bench, Played, Device), Failure> {
    let mut bench = Bench::new(subject).await?;
    let played = bench.connect(Vec::new()).await?;
    let device = played.device("tools")?;
    Ok((bench, played, device))
}

async fn lists(subject: Subject) -> Outcome {
    let (bench, played, device) = open(subject).await?;
    let list = played
        .mail
        .wait("the list of tools", |message| match &message.message {
            Some(plugin_to_core::Message::StreamPiece(piece)) => {
                let event = piece.event.as_ref()?;
                (event.device_number == device.number && event.stream == "tools")
                    .then(|| event.data.clone())
            }
            _ => None,
        })
        .await?;
    let list = ToolList::decode(list)?;
    let given = given(&bench).map(|call| call.tool);
    let wanted = match &given {
        Some(name) => vec![name.as_str()],
        None => vec!["echo", "count", "fail", "slow"],
    };
    for name in wanted {
        ensure(
            list.tools.iter().any(|tool| tool.name == name),
            format!("{name} is not in the list"),
        )?;
    }
    for tool in &list.tools {
        let schema = serde_json::from_str(&tool.arguments_schema);
        ensure(
            matches!(schema, Ok(serde_json::Value::Object(_))),
            format!("the schema of {} is no JSON object", tool.name),
        )?;
    }
    Ok(())
}

fn text(end: &End) -> Result<(String, bool), Failure> {
    ensure(
        end.outcome() == Ended::Done,
        format!("the call ended {:?}: {}", end.outcome(), end.message),
    )?;
    let end = CallEnd::decode(end.detail.clone())?;
    let text = end.parts.into_iter().find_map(|part| match part.what {
        Some(What::Text(text)) => Some(text),
        _ => None,
    });
    Ok((text.unwrap_or_default(), end.is_error))
}

async fn answers(subject: Subject) -> Outcome {
    let (bench, played, device) = open(subject).await?;
    let (asked, word) = match given(&bench) {
        Some(call) => (call, ""),
        None => (call("echo", r#"{"word":"hello"}"#), "hello"),
    };
    let end = played.done(&device, "call", &asked, "a").await?;
    let (text, is_error) = text(&end)?;
    ensure(
        text.contains(word) && !is_error,
        format!("the answer is {text}"),
    )
}

async fn errors(subject: Subject) -> Outcome {
    let (_bench, played, device) = open(subject).await?;
    let end = played
        .done(&device, "call", &call("fail", "{}"), "a")
        .await?;
    let (_, is_error) = text(&end)?;
    ensure(is_error, "the answer is not marked as an error")
}

async fn no_tool(subject: Subject) -> Outcome {
    let (_bench, played, device) = open(subject).await?;
    let end = played
        .done(&device, "call", &call("nothing", "{}"), "a")
        .await?;
    fails(&end, CallFailureReason::NoTool)
}

async fn no_object(subject: Subject) -> Outcome {
    let (bench, played, device) = open(subject).await?;
    let tool = given(&bench).map_or_else(|| "echo".to_owned(), |call| call.tool);
    let end = played
        .done(&device, "call", &call(&tool, "[1]"), "a")
        .await?;
    fails(&end, CallFailureReason::Arguments)
}

fn fails(end: &End, wanted: CallFailureReason) -> Outcome {
    ensure(
        end.outcome() == Ended::Failed && end.reason() == EndReason::Kind,
        format!("it ended {:?}, {:?}", end.outcome(), end.reason()),
    )?;
    let reason = CallFailure::decode(end.detail.clone())?.reason();
    ensure(reason == wanted, format!("the reason is {reason:?}"))
}

async fn slow(subject: Subject) -> Outcome {
    let (_bench, played, device) = open(subject).await?;
    let slow = call("slow", r#"{"ms":1500}"#);
    played.act(played.action(&device, "call", &slow, "a", 1));
    played
        .done(&device, "call", &call("echo", "{}"), "b")
        .await?;
    let early = connection::reports(&played, "a");
    ensure(
        early.is_empty(),
        "the slow call was over before the fast one",
    )?;
    let end = played.end_of("a", 1).await?.unwrap_or_default();
    text(&end)?;
    Ok(())
}

async fn stopped(subject: Subject, halt: bool) -> Outcome {
    let (_bench, played, device) = open(subject).await?;
    let slow = call("slow", r#"{"ms":3000}"#);
    played.act(played.action(&device, "call", &slow, "a", 1));
    // It is at work when a later call has ended.
    played
        .done(&device, "call", &call("echo", "{}"), "b")
        .await?;
    if halt {
        played.tell_halt(halt_to_plugin::Message::Halt(Halt { epoch: 2 }));
        played.halt_done(2).await?;
    } else {
        played.tell(core_to_plugin::Message::CancelSending(CancelSending {
            unit: played.unit.unit.clone(),
            repeat_key: "a".to_owned(),
            sending: 1,
            halt: false,
        }));
    }
    let end = played.end_of("a", 1).await?.unwrap_or_default();
    ensure(
        matches!(end.outcome(), Ended::Uncertain | Ended::Cancelled),
        format!("it ended {:?}", end.outcome()),
    )
}
