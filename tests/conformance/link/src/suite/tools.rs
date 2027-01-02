//! The checks of the kind `tools`, as a core that has a part's `tools` device. The tool server behind the part is
//! [the suite's own](crate::server): the part is told its address in the setting `url`, or in any setting whose
//! value holds `{server}`.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use adam_kinds::tools::{
    Call, CallEnd, CallFailure, CallFailureReason, KIND, ToolList, action, part::What as Content,
    stream,
};
use adam_link::{Ended, Outcome as Ends, Why};
use prost::Message as _;

use super::brain::Brain;
use crate::check::{Failure, Outcome, ensure};
use crate::part::Part;
use crate::server;

/// One rule of the kind.
pub type Check = crate::check::Check<Part>;

/// All of them.
pub const CHECKS: [Check; 13] = [
    Check {
        name: "it lists the tools of the server",
        run: lists,
    },
    Check {
        name: "a call gives the answer of the tool",
        run: answers,
    },
    Check {
        name: "a tool that fails is done, with an error",
        run: errors,
    },
    Check {
        name: "a tool that is not there is a failure",
        run: no_tool,
    },
    Check {
        name: "arguments that are no JSON object are a failure",
        run: no_object,
    },
    Check {
        name: "a slow call does not hold up the next one",
        run: slow,
    },
    Check {
        name: "a stopped call does not end done",
        run: stopped,
    },
    Check {
        name: "a halt ends the calls",
        run: halted,
    },
    Check {
        name: "the same sending twice calls once",
        run: twice,
    },
    Check {
        name: "a call is not made again after a lost session",
        run: lost,
    },
    Check {
        name: "an action that may not start calls nothing",
        run: refused,
    },
    Check {
        name: "the erasure of an unknown conversation is answered",
        run: erase_unknown,
    },
    Check {
        name: "the part ends when its core goes",
        run: core_goes,
    },
];

/// A brain with the `tools` device of a part.
struct Desk {
    brain: Brain,
    device: u32,
    number: u64,
    /// Where the server keeps what its tools leave.
    folder: PathBuf,
}

impl Desk {
    fn new(part: &Part, folder: &Path) -> Result<Self, Failure> {
        let address = server::serve()?;
        let url = format!("http://{address}{}", folder.display());
        let mut part = Part {
            program: part.program.clone(),
            arguments: part.arguments.clone(),
            settings: part.settings.clone(),
            folder_shell: part.folder_shell.clone(),
        };
        let mut told = false;
        for value in part.settings.values_mut() {
            told |= value.contains("{server}");
            *value = value.replace("{server}", &url);
        }
        if !told {
            part.settings.entry("url".to_owned()).or_insert(url);
        }
        let brain = Brain::meet(&part, folder)?;
        Ok(Self {
            device: brain.device(KIND.name)?,
            brain,
            number: 0,
            folder: folder.to_owned(),
        })
    }

    /// Sends the call of this number.
    fn send(&mut self, number: u64, tool: &str, arguments: &str) -> Outcome {
        let call = Call {
            tool: tool.to_owned(),
            arguments: arguments.to_owned(),
        };
        self.brain
            .act(number, 0, (self.device, action::CALL), call.encode_to_vec())
    }

    /// Calls a tool, and returns the end.
    fn call(&mut self, tool: &str, arguments: &str) -> Result<Ended, Failure> {
        self.number += 1;
        self.send(self.number, tool, arguments)?;
        self.brain.end(self.number)
    }

    /// A slow call that is at work: a later call has ended.
    fn at_work(&mut self) -> Result<u64, Failure> {
        self.number += 1;
        let slow = self.number;
        self.send(slow, "slow", r#"{"ms":3000}"#)?;
        self.call("echo", "{}")?;
        Ok(slow)
    }

    /// How often `count` was called.
    fn counted(&self) -> usize {
        let counter = fs::read_to_string(self.folder.join("counter"));
        counter.unwrap_or_default().lines().count()
    }
}

/// The first text of the answer, and whether the tool says that it failed.
fn text(ended: &Ended) -> Result<(String, bool), Failure> {
    ensure(
        ended.outcome() == Ends::Done,
        format!("the call ended {:?}: {}", ended.outcome(), ended.text),
    )?;
    let end = CallEnd::decode(ended.detail.as_slice())?;
    let text = end.parts.into_iter().find_map(|part| match part.what {
        Some(Content::Text(text)) => Some(text),
        _ => None,
    });
    Ok((text.unwrap_or_default(), end.is_error))
}

fn failed(ended: &Ended, wanted: CallFailureReason) -> Outcome {
    ensure(
        ended.outcome() == Ends::Failed && ended.why() == Why::Kind,
        format!("it ended {:?}, {:?}", ended.outcome(), ended.why()),
    )?;
    let reason = CallFailure::decode(ended.detail.as_slice())?.reason();
    ensure(reason == wanted, format!("the reason is {reason:?}"))
}

fn lists(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let of = (desk.device, stream::TOOLS);
    let list = desk.brain.until("the list of tools", |brain| {
        let said = brain.events.iter().find(|(event, _)| *event == of);
        said.map(|(_, data)| data.clone())
    })?;
    let list = ToolList::decode(list.as_slice())?;
    for name in ["echo", "count", "fail", "slow"] {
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

fn answers(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let (text, is_error) = text(&desk.call("echo", r#"{"word":"hello"}"#)?)?;
    ensure(
        text.contains("hello") && !is_error,
        format!("the answer is {text}"),
    )
}

fn errors(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let (_, is_error) = text(&desk.call("fail", "{}")?)?;
    ensure(is_error, "the answer is not marked as an error")
}

fn no_tool(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    failed(&desk.call("nothing", "{}")?, CallFailureReason::NoTool)
}

fn no_object(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    failed(&desk.call("echo", "[1]")?, CallFailureReason::Arguments)
}

fn slow(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let slow = desk.at_work()?;
    desk.brain.goes_on(slow)?;
    text(&desk.brain.end(slow)?)?;
    Ok(())
}

fn not_done(ended: &Ended) -> Outcome {
    ensure(
        matches!(ended.outcome(), Ends::Unspecified | Ends::Stopped),
        format!("it ended {:?}", ended.outcome()),
    )
}

fn stopped(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let slow = desk.at_work()?;
    desk.brain.stop(slow)?;
    not_done(&desk.brain.end(slow)?)
}

fn halted(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let slow = desk.at_work()?;
    desk.brain.halt()?;
    not_done(&desk.brain.end(slow)?)
}

fn twice(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.send(1, "count", "{}")?;
    desk.send(1, "count", "{}")?;
    desk.brain.end(1)?;
    desk.send(1, "count", "{}")?;
    desk.brain.listen(Duration::from_secs(1))?;
    ensure(
        desk.counted() == 1,
        format!("it was called {} times", desk.counted()),
    )
}

fn lost(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    desk.send(1, "count", "{}")?;
    desk.brain.lose()?;
    desk.brain.ask(1, desk.device, 0)?;
    desk.brain.until("an answer to the Ask", |brain| {
        brain
            .ended(1)
            .map(drop)
            .or_else(|| brain.refused(1).then_some(()))
    })?;
    desk.brain.listen(Duration::from_secs(1))?;
    ensure(
        desk.counted() <= 1,
        format!("it was called {} times", desk.counted()),
    )
}

fn refused(part: &Part, folder: &Path) -> Outcome {
    let mut desk = Desk::new(part, folder)?;
    let call = Call {
        tool: "count".to_owned(),
        arguments: "{}".to_owned(),
    };
    desk.brain
        .refuses((desk.device, action::CALL), call.encode_to_vec())?;
    ensure(
        desk.counted() == 0,
        format!("{} of them were called", desk.counted()),
    )
}

fn erase_unknown(part: &Part, folder: &Path) -> Outcome {
    Desk::new(part, folder)?.brain.erases_unknown()
}

fn core_goes(part: &Part, folder: &Path) -> Outcome {
    Desk::new(part, folder)?.brain.leaves()
}
