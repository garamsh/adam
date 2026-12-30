//! The wire form of the brain's provider, Anthropic's Messages API: what a request says of the
//! tasks, and the content of an answer. The texts it reads are those the brain writes
//! (`internal/brain`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{self, Call, Outcome, Reply};
use crate::script::{HELD_FROM, NO_FOLDER, REFUSED, RUN_WAIT_SECONDS, Task, WAIT_SECONDS};
use crate::tool_server::DONE;

const NEWEST: &str = "\nThe newest part, word for word:\n";
const TASK: &str = "\nThe task, word for word:\n";
const LATER: &str = "\nLater message, word for word:\n";
const STILL_RUNNING: &str = "\nStill running: ";
/// What can follow the newest part in a summary.
const AFTER_NEWEST: [&str; 6] = [
    TASK,
    LATER,
    "\nFiles changed so far: ",
    "\nActions of which nobody can tell what became: ",
    STILL_RUNNING,
    "\nGo on with the task.",
];
/// How each part of the conversation begins in the newest part, where it is plain text.
const PLAIN: [&str; 11] = [
    "You said: ",
    "You called ",
    "Result: ",
    "Message from ",
    "The task was stopped: ",
    "The command ",
    "The action ",
    "Of the action ",
    "The device ",
    "You have made ",
    "Summary of the conversation before this point:",
];

/// The name under which the brain gives the tool of the tool server (`tool_server`): that of the
/// server before that of the tool.
const TOOL_SERVER: &str = "lines_1__add_line";

/// One task that was not answered yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Open {
    number: u32,
    /// The handle of its command, while that runs.
    handle: Option<String>,
    /// How many calls, waits aside, a summary left out of `steps`.
    #[serde(default)]
    left_out: usize,
    steps: Vec<(Call, Outcome)>,
}

/// What a summary keeps of the tasks: the fake model is asked to write down what it needs.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Kept {
    /// Tasks whose work is done and that were not answered.
    finished: Vec<u32>,
    open: Vec<Open>,
}

/// What a request says came of a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    /// The call's id. What is told after a summary of a call before it comes without it.
    pub id: Option<String>,
    /// The call. A wait tells of the command it waited for.
    pub call: Call,
    pub outcome: Outcome,
}

/// What a request says.
#[derive(Debug, Default)]
pub struct Conversation {
    open: Vec<Open>,
    /// What came of each call, in order.
    pub told: Vec<Told>,
    /// What it says of actions that had ended uncertain.
    pub learned: Vec<String>,
    /// The call that began each command that was left running, by the command's handle.
    left: BTreeMap<String, Told>,
    /// Whether the request asks for a summary.
    pub asks_for_summary: bool,
    /// Whether the request gives the tool of the tool server.
    has_tool_server: bool,
}

/// What the model answers to a request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// One tool call.
    Call(Call, Value),
    /// Text alone.
    Text(String),
}

impl Conversation {
    /// Reads the body of a request to `/v1/messages`.
    pub fn read(request: &Value) -> Conversation {
        let tools = request["tools"].as_array().into_iter().flatten();
        let mut names = tools.map(|tool| &tool["name"]);
        let mut all = Conversation {
            has_tool_server: names.any(|name| name == TOOL_SERVER),
            ..Conversation::default()
        };
        let mut asked = Vec::new();
        for message in request["messages"].as_array().into_iter().flatten() {
            let whole;
            let blocks = match message["content"].as_str() {
                Some(text) => {
                    whole = [json!({"type": "text", "text": text})];
                    &whole[..]
                }
                None => message["content"].as_array().map_or(&[][..], Vec::as_slice),
            };
            if message["role"] == "assistant" {
                asked = blocks
                    .iter()
                    .filter(|block| block["type"] == "tool_use")
                    .cloned()
                    .collect();
                if asked.is_empty() {
                    blocks
                        .iter()
                        .filter_map(|block| block["text"].as_str())
                        .for_each(|text| all.answered(text));
                }
                continue;
            }
            for block in blocks {
                if block["type"] == "tool_result" {
                    let id = &block["tool_use_id"];
                    if let Some(call) = asked.iter().find(|call| call["id"] == *id) {
                        let name = call["name"].as_str().unwrap_or_default();
                        let id = id.as_str().map(str::to_owned);
                        all.result(id, name, &call["input"], &text_of(&block["content"]));
                    }
                } else if let Some(text) = block["text"].as_str() {
                    all.text(text);
                }
            }
        }
        all
    }

    /// The answer to the request.
    pub fn answer(&self) -> Answer {
        if self.asks_for_summary {
            return Answer::Text(self.summary());
        }
        for open in &self.open {
            let task = open.task();
            let Reply::Call(call) = model::reply(&task, &open.steps, self.has_tool_server) else {
                continue;
            };
            let input = match (&call, &open.handle) {
                (Call::Wait, Some(handle)) => {
                    json!({"handle": handle, "wait_seconds": WAIT_SECONDS})
                }
                (
                    Call::Run {
                        command,
                        wait_seconds,
                    },
                    _,
                ) if task == REFUSED => {
                    json!({"command": command, "wait_seconds": wait_seconds, "folder": NO_FOLDER})
                }
                (
                    Call::Run {
                        command,
                        wait_seconds,
                    },
                    _,
                ) => {
                    json!({"command": command, "wait_seconds": wait_seconds})
                }
                (Call::Edit { path, old, new }, _) => json!({"path": path, "old": old, "new": new}),
                (Call::ToolServer { .. }, _) => json!({"task": task.number}),
                // Nothing names the command, so its lock says whether it runs.
                (Call::Wait, None) => return Answer::look(&task),
            };
            return Answer::Call(call, input);
        }
        let answers: Vec<String> = self
            .open
            .iter()
            .map(|open| model::answer_of(&open.task()))
            .collect();
        if answers.is_empty() {
            return Answer::Text("nothing to do".to_owned());
        }
        Answer::Text(answers.join("\n"))
    }

    /// What a request asks, without what differs between two runs that met the same things: the task
    /// at work with the last thing that came of it. It is nothing when no task is at work, and when
    /// all it says is that a command still runs: a command that ends while the body is away was not
    /// waited for.
    pub fn gist(&self) -> Option<String> {
        if self.asks_for_summary {
            return None;
        }
        let open = self.open.iter().find(|open| !open.is_finished())?;
        let last = match open.steps.last().map(|(_, outcome)| outcome) {
            None => "nothing yet".to_owned(),
            Some(Outcome::StillRunning) => return None,
            Some(Outcome::Done(output)) => format!("done {:?}", output.trim()),
            Some(other) => format!("{other:?}"),
        };
        let steps = open
            .steps
            .iter()
            .filter(|(call, _)| *call != Call::Wait)
            .count();
        let calls = open.left_out + steps;
        Some(format!("task {}, call {calls}: {last}", open.number))
    }

    /// Whether the last call was to a tool whose server is away, which the brain says at once.
    pub fn tool_is_away(&self) -> bool {
        let open = self.open.iter().find(|open| !open.is_finished());
        let last = open.and_then(|open| open.steps.last());
        matches!(
            last,
            Some((Call::ToolServer { .. }, Outcome::Ended(text))) if text.ends_with(" is away")
        )
    }

    /// The number of the task at work.
    pub fn current(&self) -> Option<(u32, bool)> {
        let open = self.open.iter().find(|open| !open.is_finished())?;
        Some((open.number, open.steps.is_empty()))
    }

    fn summary(&self) -> String {
        let (finished, open): (Vec<&Open>, Vec<&Open>) =
            self.open.iter().partition(|open| open.is_finished());
        let kept = Kept {
            finished: finished.iter().map(|open| open.number).collect(),
            open: open.into_iter().map(Open::in_short).collect(),
        };
        serde_json::to_string(&kept).unwrap_or_default()
    }

    fn open(&mut self, number: u32) -> &mut Open {
        let at = self.open.iter().position(|open| open.number == number);
        let at = at.unwrap_or_else(|| {
            self.open.push(Open {
                number,
                handle: None,
                left_out: 0,
                steps: Vec::new(),
            });
            self.open.len() - 1
        });
        &mut self.open[at]
    }

    /// A text of the model without a call: it answers the tasks it names.
    fn answered(&mut self, text: &str) {
        for line in text.lines() {
            self.open
                .retain(|open| line != model::answer_of(&open.task()));
        }
    }

    /// The input `message`, if it is one of the script.
    fn heard(&mut self, message: &str) {
        let number = message.lines().next().and_then(|line| {
            let number = line.strip_prefix("task ")?;
            number.parse().ok()
        });
        if let Some(number) = number {
            self.open(number);
        }
    }

    fn result(&mut self, id: Option<String>, name: &str, input: &Value, text: &str) {
        let field = |field: &str| input[field].as_str().unwrap_or_default().to_owned();
        let handle = field("handle");
        let (call, task) = match name {
            "run" => {
                let command = field("command");
                let task = Task::of(&command);
                let wait_seconds = input["wait_seconds"].as_u64().unwrap_or_default();
                let wait_seconds = u32::try_from(wait_seconds).unwrap_or_default();
                (
                    Call::Run {
                        command,
                        wait_seconds,
                    },
                    task,
                )
            }
            "edit" => {
                let new = field("new");
                let task = Task::of(&new);
                let (path, old) = (field("path"), field("old"));
                (Call::Edit { path, old, new }, task)
            }
            TOOL_SERVER => {
                let number = input["task"].as_u64().unwrap_or_default();
                let number = u32::try_from(number).unwrap_or_default();
                let task = Task { number };
                let arguments = task.arguments();
                (Call::ToolServer { arguments }, Some(task))
            }
            _ => {
                let of = |open: &&Open| open.handle.as_ref() == Some(&handle);
                (Call::Wait, self.open.iter().find(of).map(Open::task))
            }
        };
        let outcome = outcome_of(&call, text);
        if let Some(task) = task {
            let going_on = handle_in(text);
            let about = if call == Call::Wait {
                self.left.get(&handle).cloned()
            } else {
                Some(Told {
                    id,
                    call: call.clone(),
                    outcome: outcome.clone(),
                })
            };
            self.step(about, task.number, going_on, call, outcome);
        }
    }

    /// Adds what came of a call to the task it was for. `about` is the call that this tells of: that
    /// of the command which a wait waited for.
    fn step(
        &mut self,
        about: Option<Told>,
        number: u32,
        handle: Option<String>,
        call: Call,
        outcome: Outcome,
    ) {
        let open = self.open(number);
        if outcome != Outcome::StillRunning {
            open.handle = None;
        } else if handle.is_some() {
            open.handle.clone_from(&handle);
        }
        let mut calls = open.steps.iter().rev().map(|(call, _)| call);
        let about = about.or_else(|| {
            let call = calls.find(|call| **call != Call::Wait)?.clone();
            let outcome = outcome.clone();
            Some(Told {
                id: None,
                call,
                outcome,
            })
        });
        open.steps.push((call, outcome.clone()));
        if let Some(about) = about {
            let told = Told { outcome, ..about };
            if let Some(handle) = handle {
                self.left.insert(handle, told.clone());
            }
            self.told.push(told);
        }
    }

    /// A text of the brain that is no result.
    fn text(&mut self, text: &str) {
        if text.starts_with("The conversation so far is about to be replaced by a summary") {
            self.asks_for_summary = true;
        } else if let Some(rest) =
            text.strip_prefix("Summary of the conversation before this point:\n")
        {
            self.replaced(rest);
        } else if text.starts_with("Message from ") {
            self.heard(text.split_once('\n').map_or("", |(_, said)| said));
        } else if text.starts_with("The task was stopped: ") {
            // A row cancels and halts its held commands alone. What else was asked for stays asked.
            self.open.retain(|open| open.number < HELD_FROM);
        } else if text.starts_with("The command ") {
            self.command_ended(text);
        } else if text.starts_with("Of the action ") || text.starts_with("The action ") {
            self.learned.push(text.to_owned());
        }
    }

    /// A command that was left running has its end, which no wait told.
    fn command_ended(&mut self, text: &str) {
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let Some(task) = Task::of(first) else {
            return;
        };
        let end = if first.ends_with("has ended.") {
            outcome_of(&Call::Wait, rest)
        } else {
            Outcome::Ended("not started".to_owned())
        };
        let handle = first.split(' ').nth(2).unwrap_or_default();
        let about = self.left.get(handle).cloned();
        if self.open.iter().any(|open| open.number == task.number) {
            self.step(about, task.number, None, Call::Wait, end);
        } else if let Some(about) = about {
            // One that was answered or stopped needs no more work.
            self.told.push(Told {
                outcome: end,
                ..about
            });
        }
    }

    /// The text that stands for the conversation before a summary.
    fn replaced(&mut self, text: &str) {
        let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
        let kept: Kept = serde_json::from_str(first).unwrap_or_default();
        self.open = kept.open;
        for number in kept.finished {
            let edit = Call::edit(&Task { number });
            self.open(number)
                .steps
                .push((edit, Outcome::Done(String::new())));
        }
        self.open.sort_by_key(|open| open.number);
        if let Some((_, newest)) = rest.split_once(NEWEST) {
            let end = AFTER_NEWEST
                .iter()
                .filter_map(|mark| newest.find(mark))
                .min();
            self.plain(&newest[..end.unwrap_or(newest.len())]);
        }
        for mark in [TASK, LATER] {
            for message in rest.split(mark).skip(1) {
                self.heard(message);
            }
        }
        for command in rest.split(STILL_RUNNING).skip(1) {
            let line = command.lines().next().unwrap_or_default();
            let (Some(task), Some((script, handle))) =
                (Task::of(line), line.rsplit_once(", handle "))
            else {
                continue;
            };
            let open = self.open(task.number);
            open.handle = Some(handle.to_owned());
            if open.steps.is_empty() {
                let call = Call::Run {
                    command: script.to_owned(),
                    wait_seconds: RUN_WAIT_SECONDS,
                };
                open.steps.push((call, Outcome::StillRunning));
            }
        }
    }

    /// The newest part of the conversation, which a summary holds as plain text.
    fn plain(&mut self, text: &str) {
        let mut parts: Vec<String> = Vec::new();
        for line in text.lines() {
            match parts.last_mut() {
                Some(part) if !PLAIN.iter().any(|mark| line.starts_with(mark)) => {
                    part.push('\n');
                    part.push_str(line);
                }
                _ => parts.push(line.to_owned()),
            }
        }
        let mut called = std::collections::VecDeque::new();
        for part in &parts {
            if let Some(said) = part.strip_prefix("You said: ") {
                self.answered(said);
            } else if let Some(call) = part.strip_prefix("You called ") {
                called.extend(call.split_once(" with ").map(|(name, input)| {
                    let input: Value = serde_json::from_str(input).unwrap_or_default();
                    (name.to_owned(), input)
                }));
            } else if let Some(result) = part.strip_prefix("Result: ") {
                if let Some((name, input)) = called.pop_front() {
                    self.result(None, &name, &input, result);
                }
            } else {
                self.text(part);
            }
        }
    }
}

impl Open {
    fn task(&self) -> Task {
        Task {
            number: self.number,
        }
    }

    /// The same without the calls that no answer depends on: only the last one that is no wait counts,
    /// with what came of it. A summary that held them all would grow with each of them.
    fn in_short(&self) -> Open {
        let is_call = |step: &(Call, Outcome)| step.0 != Call::Wait;
        let last = self.steps.iter().rposition(is_call).unwrap_or(0);
        let (before, kept) = self.steps.split_at(last);
        Open {
            left_out: self.left_out + before.iter().filter(|step| is_call(step)).count(),
            steps: kept.to_vec(),
            ..self.clone()
        }
    }

    fn is_finished(&self) -> bool {
        matches!(
            model::reply(&self.task(), &self.steps, false),
            Reply::Say(_)
        )
    }
}

impl Answer {
    fn look(task: &Task) -> Answer {
        let call = Call::Run {
            command: task.look(),
            wait_seconds: RUN_WAIT_SECONDS,
        };
        let input = json!({
            "command": task.look(),
            "wait_seconds": RUN_WAIT_SECONDS,
        });
        Answer::Call(call, input)
    }
}

/// The text of a result, which is a string or a list of blocks.
fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| block["text"].as_str())
            .collect(),
        _ => String::new(),
    }
}

fn handle_in(text: &str) -> Option<String> {
    let rest = text.strip_prefix("still running. handle: ")?;
    rest.lines().next().map(str::to_owned)
}

/// What the brain's text says of a call.
fn outcome_of(call: &Call, text: &str) -> Outcome {
    if text.starts_with("not run: ") {
        return Outcome::NotRun;
    }
    if text.starts_with("uncertain: ") {
        return Outcome::Uncertain;
    }
    if matches!(call, Call::Edit { .. }) {
        return if text.starts_with("changed ") {
            Outcome::Done(text.to_owned())
        } else {
            Outcome::Ended(text.to_owned())
        };
    }
    if matches!(call, Call::ToolServer { .. }) {
        return if text.trim() == DONE {
            Outcome::Done(text.to_owned())
        } else {
            Outcome::Ended(text.to_owned())
        };
    }
    if text.starts_with("still running") {
        return Outcome::StillRunning;
    }
    match text.strip_prefix("exit status 0") {
        Some(output) => Outcome::Done(output.trim_start_matches('\n').to_owned()),
        None => Outcome::Ended(text.to_owned()),
    }
}

/// The events of a whole answer, as the API streams them. `id` is that of the call or the message.
pub fn events(model: &Value, id: &str, answer: &Answer, input_tokens: usize) -> Vec<Value> {
    let (block, delta, stop) = match answer {
        Answer::Call(call, input) => {
            let name = match call {
                Call::Run { .. } => "run",
                Call::Wait => "wait",
                Call::Edit { .. } => "edit",
                Call::ToolServer { .. } => TOOL_SERVER,
            };
            (
                json!({"type": "tool_use", "id": id, "name": name, "input": {}}),
                json!({"type": "input_json_delta", "partial_json": input.to_string()}),
                "tool_use",
            )
        }
        Answer::Text(text) => (
            json!({"type": "text", "text": ""}),
            json!({"type": "text_delta", "text": text}),
            "end_turn",
        ),
    };
    let output_tokens = delta.to_string().len() / 4;
    let message = json!({
        "id": id, "type": "message", "role": "assistant", "model": model, "content": [],
        "usage": {"input_tokens": input_tokens, "output_tokens": 1},
    });
    vec![
        json!({"type": "message_start", "message": message}),
        json!({"type": "content_block_start", "index": 0, "content_block": block}),
        json!({"type": "content_block_delta", "index": 0, "delta": delta}),
        json!({"type": "content_block_stop", "index": 0}),
        json!({
            "type": "message_delta",
            "delta": {"stop_reason": stop, "stop_sequence": null},
            "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
        }),
        json!({"type": "message_stop"}),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::LEFT;

    /// A conversation as the brain writes it.
    #[derive(Default)]
    struct Written(Vec<Value>);

    impl Written {
        fn user(mut self, texts: &[&str]) -> Written {
            let blocks: Vec<Value> = texts
                .iter()
                .map(|text| json!({"type": "text", "text": text}))
                .collect();
            self.0.push(json!({"role": "user", "content": blocks}));
            self
        }

        fn said(mut self, text: &str) -> Written {
            let content = json!([{"type": "text", "text": text}]);
            self.0
                .push(json!({"role": "assistant", "content": content}));
            self
        }

        /// The model's next answer, which is a call, and its result with what came meanwhile.
        fn result(mut self, text: &str, meanwhile: &[&str]) -> Written {
            let id = format!("call-{}", self.0.len());
            let Answer::Call(call, input) = self.read().answer() else {
                panic!("the model asks for no call");
            };
            let name =
                events(&json!("m"), &id, &Answer::Call(call, input.clone()), 1)[1]["content_block"]
                    ["name"]
                    .clone();
            self.0.push(json!({"role": "assistant", "content": [
                {"type": "tool_use", "id": id, "name": name, "input": input},
            ]}));
            let mut blocks = vec![json!({"type": "tool_result", "tool_use_id": id,
                "content": [{"type": "text", "text": text}]})];
            blocks.extend(
                meanwhile
                    .iter()
                    .map(|text| json!({"type": "text", "text": text})),
            );
            self.0.push(json!({"role": "user", "content": blocks}));
            self
        }

        fn read(&self) -> Conversation {
            Conversation::read(&json!({"messages": self.0}))
        }

        fn answer(&self) -> Answer {
            self.read().answer()
        }
    }

    fn input(number: u32) -> String {
        format!("Message from person:\ntask {number}")
    }

    fn command(answer: &Answer) -> &str {
        match answer {
            Answer::Call(Call::Run { command, .. }, _) => command,
            other => panic!("not a command: {other:?}"),
        }
    }

    const EXITED: &str = "exit status 0\n";
    const CHANGED: &str = "changed edited at line 1\n-line 01: open\n+line 01: done\n";

    #[test]
    fn inputs_that_came_together_are_worked_through_and_answered_together() {
        let (one, two) = (Task { number: 1 }, Task { number: 2 });
        let talk = Written::default().user(&[&input(1), &input(2)]);
        assert_eq!(command(&talk.answer()), one.command());

        let talk = talk.result(EXITED, &[]).result(CHANGED, &[]);
        assert_eq!(command(&talk.answer()), two.command());

        let talk = talk.result(EXITED, &[]).result(CHANGED, &[]);
        assert_eq!(talk.answer(), Answer::Text("done 1\ndone 2".to_owned()));
    }

    #[test]
    fn a_model_with_the_tool_server_leaves_the_command_to_it() {
        let one = Task { number: 1 };
        let mut messages = Written::default().user(&[&input(1)]).0;
        let tools = json!([{"name": "run"}, {"name": TOOL_SERVER}]);
        let answer = |messages: &[Value]| {
            Conversation::read(&json!({"tools": tools, "messages": messages})).answer()
        };

        let Answer::Call(call, input) = answer(&messages) else {
            panic!("the model asks for no call");
        };
        assert_eq!(input.to_string(), one.arguments());
        let events = events(&json!("m"), "c", &Answer::Call(call, input.clone()), 1);
        assert_eq!(events[1]["content_block"]["name"], TOOL_SERVER);

        messages.push(json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": "c", "name": TOOL_SERVER, "input": input},
        ]}));
        let after = |text: &str| {
            let mut messages = messages.clone();
            messages.push(json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "c", "content": text},
            ]}));
            answer(&messages)
        };
        let done = after(&format!("{DONE}\n"));
        assert!(matches!(done, Answer::Call(Call::Edit { .. }, _)));
        assert_eq!(
            command(&after("uncertain: look before you repeat it. ")),
            one.look()
        );
        let away = "the tool lines_1__add_line is away";
        assert_eq!(command(&after(away)), one.look());
        messages.push(json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "c", "content": away},
        ]}));
        let talk = |messages: &[Value]| {
            Conversation::read(&json!({"messages": messages, "tools": [{"name": TOOL_SERVER}]}))
        };
        assert!(talk(&messages).tool_is_away());
        assert!(!talk(&messages[..1]).tool_is_away());
    }

    #[test]
    fn an_input_that_an_answer_did_not_name_is_still_open() {
        let talk = Written::default()
            .user(&[&input(1)])
            .result(EXITED, &[])
            .result(CHANGED, &[&input(2)])
            .said("done 1")
            .user(&["Message from person:\nwait"]);

        assert_eq!(command(&talk.answer()), Task { number: 2 }.command());
    }

    #[test]
    fn a_command_that_goes_on_is_waited_for_by_its_handle() {
        let talk = Written::default()
            .user(&[&input(10)])
            .result("still running. handle: b7-0-0\noutput so far:\n", &[]);
        let Answer::Call(Call::Wait, waits) = talk.answer() else {
            panic!("it does not wait");
        };
        assert_eq!(waits["handle"], "b7-0-0");

        let talk = talk.result(EXITED, &[]);
        assert!(matches!(talk.answer(), Answer::Call(Call::Edit { .. }, _)));
        let told = talk.read().told;
        assert_eq!(told.len(), 2);
        assert_eq!((&told[1].id, &told[1].call), (&told[0].id, &told[0].call));
        assert_eq!(told[1].outcome, Outcome::Done(String::new()));
    }

    #[test]
    fn a_command_that_was_waited_for_asks_the_same_as_one_that_was_not() {
        let ended = Written::default().user(&[&input(10)]).result(EXITED, &[]);
        let running = Written::default()
            .user(&[&input(10)])
            .result("still running. handle: b7-0-0\noutput so far:\n", &[]);

        assert_eq!(running.read().gist(), None);
        let waited = running.result(EXITED, &[]);
        assert_eq!(waited.read().gist(), ended.read().gist());
        assert!(ended.read().gist().is_some());
    }

    #[test]
    fn the_end_of_a_command_that_no_wait_told_is_taken() {
        let task = Task { number: 10 };
        let note = format!(
            "The command b7-0-0 ({}) has ended.\nuncertain: gone",
            task.command()
        );
        let talk = Written::default()
            .user(&[&input(10)])
            .result("still running. handle: b7-0-0\noutput so far:\n", &[&note]);

        assert_eq!(command(&talk.answer()), task.look());
        assert_eq!(talk.read().told[1].outcome, Outcome::Uncertain);
    }

    #[test]
    fn what_comes_of_a_command_is_told_of_its_own_call_when_it_is_asked_for_again() {
        let task = Task { number: 10 };
        let note = format!(
            "The command b7-0-0 ({}) that was called still running was not started after all.",
            task.command()
        );
        let talk = Written::default()
            .user(&[&input(10)])
            .result("still running. handle: b7-0-0\noutput so far:\n", &[&note])
            .result("exit status 0\nabsent\n", &[])
            .result("still running. handle: b9-0-0\noutput so far:\n", &[]);

        let told = talk.read().told;
        assert_eq!(told[0].call, told[3].call);
        assert_ne!(told[0].id, told[3].id);
        assert_eq!(told[1].id, told[0].id);
        assert_eq!(told[1].outcome, Outcome::Ended("not started".to_owned()));
    }

    #[test]
    fn a_command_that_is_left_running_is_answered_at_once_and_its_end_is_taken() {
        let note = format!(
            "The command b7-0-0 ({}) has ended.\n{EXITED}",
            LEFT.command()
        );
        let talk = Written::default()
            .user(&[&input(LEFT.number)])
            .result("still running. handle: b7-0-0\noutput so far:\n", &[]);
        let Answer::Text(answer) = talk.answer() else {
            panic!("it waits");
        };
        assert_eq!(answer, model::answer_of(&LEFT));

        let told = talk.said(&answer).user(&[&note]).read().told;
        assert_eq!(told[1].id, told[0].id);
        assert_eq!(told[1].outcome, Outcome::Done(String::new()));
    }

    #[test]
    fn a_stop_drops_the_held_commands_alone() {
        let held = input(HELD_FROM);
        let talk = Written::default().user(&[
            &held,
            &input(3),
            "The task was stopped: cancelled by the host.",
            "Message from person:\nwait",
        ]);

        assert_eq!(command(&talk.answer()), Task { number: 3 }.command());
    }

    #[test]
    fn a_summary_keeps_what_is_done_and_what_is_open() {
        let before = Written::default()
            .user(&[&input(1), &input(2), &input(3)])
            .result(EXITED, &[])
            .result(CHANGED, &[]);
        let mut asked = before.0.clone();
        asked.push(
            json!({"role": "user", "content": "The conversation so far is about to be \
            replaced by a summary that you write now. Do not call a tool."}),
        );
        let read = Conversation::read(&json!({"messages": asked}));
        assert!(read.asks_for_summary);
        let Answer::Text(summary) = read.answer() else {
            panic!("a summary is text");
        };

        let two = Task { number: 2 };
        let called = json!({"command": two.command(), "wait_seconds": 2});
        let text = format!(
            "Summary of the conversation before this point:\n{summary}\n{NEWEST}\
             You called run with {called}\nResult: exit status 0\n\nMessage from person:\ntask 4\n\
             {TASK}task 1\n{LATER}task 2\n{LATER}task 3\n{LATER}task 4\n\
             \nFiles changed so far: {}\n\nGo on with the task.",
            Task { number: 1 }.edited_file()
        );
        let after = Written::default().user(&[&text]);
        let Answer::Call(Call::Edit { new, .. }, _) = after.answer() else {
            panic!("the command of the newest part is done");
        };
        assert_eq!(new, two.edit().1);

        let after = after.result(CHANGED, &[]);
        assert_eq!(command(&after.answer()), Task { number: 3 }.command());
        let after = after.result(EXITED, &[]).result(CHANGED, &[]);
        assert_eq!(command(&after.answer()), Task { number: 4 }.command());
        let after = after.result(EXITED, &[]).result(CHANGED, &[]);
        assert_eq!(
            after.answer(),
            Answer::Text("done 1\ndone 2\ndone 3\ndone 4".to_owned())
        );
    }

    #[test]
    fn a_summary_does_not_grow_with_the_tries_of_a_tool_that_is_away() {
        let one = Task { number: 1 };
        let summary_after = |tries: usize| {
            let mut steps = Vec::new();
            for _ in 0..tries {
                let arguments = one.arguments();
                let away = Outcome::Ended("the tool lines_1__add_line is away".to_owned());
                steps.push((Call::ToolServer { arguments }, away));
                let look = Call::Run {
                    command: one.look(),
                    wait_seconds: RUN_WAIT_SECONDS,
                };
                steps.push((look, Outcome::Done("absent\n".to_owned())));
            }
            let open = Open {
                number: 1,
                handle: None,
                left_out: 0,
                steps,
            };
            Conversation {
                open: vec![open],
                has_tool_server: true,
                ..Conversation::default()
            }
        };

        let (few, many) = (summary_after(2), summary_after(90));
        assert_eq!(few.summary().len(), many.summary().len() - 2);
        let kept: Kept = serde_json::from_str(&many.summary()).unwrap();
        let after = Conversation {
            open: kept.open,
            has_tool_server: true,
            ..Conversation::default()
        };
        assert_eq!(after.answer(), many.answer());
        assert_eq!(after.gist(), many.gist());
    }

    #[test]
    fn a_command_that_ran_at_a_summary_is_waited_for_after_it() {
        let ten = Task { number: 10 };
        let text = format!(
            "Summary of the conversation before this point:\n{{\"finished\":[],\"open\":[]}}\n\
             {TASK}task 10\n{STILL_RUNNING}{}, handle b9-0-0\n\nGo on with the task.",
            ten.command()
        );

        let Answer::Call(Call::Wait, waits) = Written::default().user(&[&text]).answer() else {
            panic!("it does not wait");
        };
        assert_eq!(waits["handle"], "b9-0-0");
    }
}
