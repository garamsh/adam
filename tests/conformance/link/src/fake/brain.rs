//! A brain with no model: it does what is said to it, and says what came of it. It is for trying a
//! body, and no check runs it. The spec says `remembers: true` of it.
//!
//! - `run <script>` runs it on a computer
//! - `say <words>` says them
//! - `glow <level> <ms>` asks a lamp of `never.seen/lamp/v1` to glow
//!
//! A text of one line is answered with what came of it. The lines of a longer text are done in
//! turn, and `done` is then answered with one result for each line: `heard: <line>` for a line that
//! is none of the three. A cancel or a halt drops what has not ended.
//!
//! It writes down an action's name before it sends it, so after a new start it asks what became
//! of it and goes on, and no line is done twice.

use adam_sdk::brain::{Activity, Brain, Inputted, News, Request, Told, Write};
use adam_sdk::connection::Program;
use adam_sdk::device::{Device, Kind, State, Use};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::Key;
use adam_sdk::kinds::command::{self, How, Ran};
use adam_sdk::kinds::text;
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;
use bytes::Bytes;
use prost::Message;

use crate::kind::{self, Glow};

const HELP: &str = "I only do: run <command>, say <words>, glow <level> <ms>";
/// The most bytes of an output that is said back.
const SHOWN: usize = 4_000;

/// All that a record holds: each record stands for the ones before it.
#[derive(Clone, PartialEq, Message)]
struct Memory {
    #[prost(message, repeated, tag = "1")]
    tasks: Vec<Task>,
}

/// A text that was said, until it is answered.
#[derive(Clone, PartialEq, Message)]
struct Task {
    #[prost(uint64, tag = "1")]
    input: u64,
    #[prost(string, repeated, tag = "2")]
    lines: Vec<String>,
    /// One for each line that is over.
    #[prost(string, repeated, tag = "3")]
    results: Vec<String>,
    /// The name of the action at work, or empty.
    #[prost(string, tag = "4")]
    key: String,
}

impl Task {
    fn several(&self) -> bool {
        self.lines.len() > 1
    }

    /// The line at work. None when all are over and the answer is at work.
    fn line(&self) -> Option<&str> {
        self.lines.get(self.results.len()).map(String::as_str)
    }
}

/// What a line asks for.
enum Line {
    Act(&'static str, &'static str, Bytes),
    Unknown,
}

/// `several` says that an answer comes after the line.
fn read(line: &str, several: bool) -> Line {
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    match word {
        "run" if !rest.is_empty() => {
            let start = command::Start {
                script: rest.to_owned(),
                ..Default::default()
            };
            Line::Act(command::KIND, command::START, start.encode())
        }
        "say" if !rest.is_empty() => {
            let say = text::Say {
                text: rest.to_owned(),
                purpose: match several {
                    true => text::Purpose::Report,
                    false => text::Purpose::Answer,
                },
                ..Default::default()
            };
            Line::Act(text::KIND, text::SAY, say.encode())
        }
        "glow" => {
            let numbers: Vec<u32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
            let &[level, for_ms] = numbers.as_slice() else {
                return Line::Unknown;
            };
            let glow = Glow { level, for_ms }.encode_to_vec();
            Line::Act(kind::NAME, "glow", glow.into())
        }
        _ => Line::Unknown,
    }
}

struct Work {
    brain: Brain,
    devices: Vec<Device>,
    memory: Memory,
    /// The number of the next record, once the core has said it.
    next: Option<u64>,
    caught_up: bool,
    /// The memory has changed since the last write.
    changed: bool,
    /// The inputs and the settled keys that the next record names.
    held: Vec<u64>,
    settled: Vec<Key>,
    /// Those of the record that is on its way to the disk.
    writing: Option<(Vec<u64>, Vec<Key>)>,
    /// The action to send once its name is on the disk.
    send: Option<Request>,
    /// What the script at work has printed.
    output: Vec<u8>,
    /// The name of the action at work is from a process before this one, and nothing was heard of
    /// it yet.
    asked: bool,
    idle: Option<bool>,
}

/// Runs on this link until the core is lost.
///
/// # Errors
///
/// When the core is lost or broke the contract.
pub async fn run(link: Link) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let program = Program {
        name: "never.seen brain".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    let kinds = [
        Kind::common(command::KIND)?,
        Kind::common(text::KIND)?,
        Kind::parse(kind::PACKAGE)?,
    ];
    let uses = kinds.map(|kind| {
        let mut used = Use::new("", kind);
        used.holds = true;
        used.can_lack = true;
        used
    });
    let mut work = Work {
        brain: Brain::open(link, program, uses.into()).await?,
        devices: Vec::new(),
        memory: Memory::default(),
        next: None,
        caught_up: false,
        changed: false,
        held: Vec::new(),
        settled: Vec::new(),
        writing: None,
        send: None,
        output: Vec::new(),
        asked: false,
        idle: None,
    };
    loop {
        let told = work.brain.next().await?;
        work.hear(told).await?;
        work.go_on()?;
        work.write().await?;
        work.report().await?;
    }
}

impl Work {
    async fn hear(&mut self, told: Told) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        match told {
            Told::Record { data, .. } => self.memory = Memory::decode(data.as_slice())?,
            Told::Ready { next_record, .. } => self.next = Some(next_record),
            Told::CaughtUp => {
                self.caught_up = true;
                if let Some(key) = self.at_work() {
                    self.asked = true;
                    self.brain.ask(&key, 0).await?;
                }
            }
            Told::Devices(devices) => self.devices = devices,
            Told::Input(input) => {
                self.held.push(input.number);
                self.changed = true;
                match input.what {
                    Inputted::Said {
                        trusted: true,
                        text,
                        ..
                    } => {
                        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
                        let lines: Vec<String> = lines.map(str::to_owned).collect();
                        if !lines.is_empty() {
                            self.memory.tasks.push(Task {
                                input: input.number,
                                lines,
                                ..Task::default()
                            });
                        }
                    }
                    Inputted::Cancel { .. } | Inputted::Halted { .. } => {
                        if let Some(key) = self.at_work()
                            && self.send.take().is_none()
                        {
                            self.brain.cancel(&key).await?;
                        }
                        self.memory.tasks.clear();
                    }
                    _ => {}
                }
            }
            Told::Stored(Write::Record(_)) => {
                self.next = self.next.map(|number| number + 1);
                self.writing = None;
                if let Some(request) = self.send.take() {
                    self.brain.send(request).await?;
                }
            }
            Told::NotStored { .. } => {
                if let Some((held, settled)) = self.writing.take() {
                    self.held.splice(0..0, held);
                    self.settled.splice(0..0, settled);
                    self.changed = true;
                }
            }
            Told::Action { key, news } => self.news(key, news),
            _ => {}
        }
        Ok(())
    }

    /// The name of the action at work.
    fn at_work(&self) -> Option<Key> {
        self.memory.tasks.first()?.key.parse().ok()
    }

    fn news(&mut self, key: Key, news: News) {
        if self.at_work().as_ref() != Some(&key) {
            // One that was dropped.
            if matches!(news, News::Ended(_)) {
                self.settled.push(key);
                self.changed = true;
            }
            return;
        }
        let asked = std::mem::take(&mut self.asked);
        match news {
            News::Output { data, .. } => {
                if let Ok(piece) = command::read_output(&data) {
                    self.output.extend_from_slice(&piece);
                    self.output.truncate(SHOWN);
                }
            }
            News::Ended(end) => {
                self.settled.push(key);
                let line = self.memory.tasks.first().and_then(Task::line);
                let result = match line.map(|line| line.split(' ').next()) {
                    Some(Some("run")) => ran(&end, &self.output),
                    Some(Some("glow")) => match end.outcome {
                        Outcome::Done => "glow: done".to_owned(),
                        _ => format!("glow: {}", end.text),
                    },
                    _ => "done".to_owned(),
                };
                self.over(result);
            }
            News::NotStarted { why, text } => {
                // It never came to be sent, or its device was not there for now: it is sent again.
                if asked || matches!(why, Why::Away | Why::OldEpoch) {
                    if let Some(task) = self.memory.tasks.first_mut() {
                        task.key.clear();
                        self.changed = true;
                    }
                } else {
                    self.over(format!("did not start: {text}"));
                }
            }
            _ => {}
        }
    }

    /// Takes the result of the line at work, or ends the task whose answer was at work.
    fn over(&mut self, result: String) {
        let Some(task) = self.memory.tasks.first_mut() else {
            return;
        };
        self.changed = true;
        task.key.clear();
        if task.line().is_some() {
            task.results.push(result);
        } else {
            self.memory.tasks.remove(0);
        }
    }

    /// Begins the next thing, when all before it is on the disk.
    fn go_on(&mut self) -> Result<(), SessionError> {
        if !self.caught_up || self.changed || self.writing.is_some() {
            return Ok(());
        }
        let Some(task) = self.memory.tasks.first() else {
            return Ok(());
        };
        if !task.key.is_empty() {
            return Ok(());
        }
        let several = task.several();
        let (kind, action, arguments) = match task.line().map(|line| read(line, several)) {
            Some(Line::Act(kind, action, arguments)) => (kind, action, arguments),
            Some(Line::Unknown) => {
                let result = match task.several() {
                    true => format!("heard: {}", task.line().unwrap_or_default()),
                    false => HELP.to_owned(),
                };
                self.over(result);
                return Ok(());
            }
            None => {
                let said = !task.several() && task.lines[0].starts_with("say ");
                let say = match task.several() {
                    true => text::Say {
                        text: format!("done\n{}", task.results.join("\n"))
                            .trim_end()
                            .to_owned(),
                        answers: vec![task.input],
                        ..Default::default()
                    },
                    false => text::Say {
                        text: task.results.concat(),
                        ..Default::default()
                    },
                };
                // The one line has already said what it had to say.
                if said && task.results == ["done"] {
                    self.over(String::new());
                    return Ok(());
                }
                (text::KIND, text::SAY, say.encode())
            }
        };
        let Some(device) = self.devices.iter().find(|device| device.kind == kind) else {
            // With nothing to say it on, there is nothing left to do.
            match kind == text::KIND {
                true => self.over(String::new()),
                false => self.over(format!("there is no device of {kind}")),
            }
            return Ok(());
        };
        // Waited for: the devices come again when it is ready.
        if device.state != State::Ready {
            return Ok(());
        }
        let key = self.brain.key()?;
        self.send = Some(Request::new(key.clone(), device, action, arguments));
        self.output.clear();
        if let Some(task) = self.memory.tasks.first_mut() {
            task.key = key.to_string();
            self.changed = true;
        }
        Ok(())
    }

    async fn write(&mut self) -> Result<(), SessionError> {
        let (Some(number), None, true) = (self.next, &self.writing, self.changed) else {
            return Ok(());
        };
        let held = std::mem::take(&mut self.held);
        let settled = std::mem::take(&mut self.settled);
        self.brain
            .write_record(number, &self.memory.encode_to_vec(), &held, &settled)
            .await?;
        self.changed = false;
        self.writing = Some((held, settled));
        Ok(())
    }

    async fn report(&mut self) -> Result<(), SessionError> {
        let idle = self.memory.tasks.is_empty() && !self.changed && self.writing.is_none();
        if !self.caught_up || self.idle == Some(idle) {
            return Ok(());
        }
        self.idle = Some(idle);
        let activity = match idle {
            true => Activity::Idle,
            false => Activity::Working,
        };
        self.brain.report(activity, "", idle, None).await
    }
}

/// What is said of a script that is over.
fn ran(end: &End, output: &[u8]) -> String {
    let output = String::from_utf8_lossy(output);
    match Ran::decode(&end.detail).map(|ran| ran.how) {
        Ok(How::Exit(status)) => format!("exit {status}: {}", output.trim_end()),
        _ => format!("{}: {}", end.text, output.trim_end()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_script_printed_is_said_with_how_it_exited() {
        let mut end = End::new(Outcome::Done, Why::Unspecified, "");
        end.detail = Ran {
            how: How::Exit(0),
            ..Ran::default()
        }
        .encode();

        assert_eq!(ran(&end, b"hello.txt\n"), "exit 0: hello.txt");
    }
}
