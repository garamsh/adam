//! A brain with no model: it does each line that is said to it, and says what came of it. It is for trying a
//! body, and no check runs it. The spec says `remembers: true` of it.
//!
//! - `run <script>` runs it on a computer
//! - `say <words>` says them
//! - `glow <level> <ms>` asks a lamp of `never.seen/lamp/v1` to glow
//!
//! It writes a line down before it does it, so a line is done once at most.

use std::collections::{BTreeMap, VecDeque};

use adam_sdk::brain::{Activity, Brain, Inputted, News, Request, Told, Write};
use adam_sdk::connection::Program;
use adam_sdk::device::{Device, Kind, Use};
use adam_sdk::end::{End, Outcome};
use adam_sdk::key::Key;
use adam_sdk::kinds::command::{self, How, Ran};
use adam_sdk::kinds::text;
use adam_sdk::link::Link;
use adam_sdk::session::SessionError;
use prost::Message as _;

use crate::kind::{self, Glow};

const HELP: &str = "I only do: run <command>, say <words>, glow <level> <ms>";
/// The most bytes of an output that is said back.
const SHOWN: usize = 4_000;

/// What waits to be written down.
#[derive(Default)]
struct Record {
    /// The input that the record takes in, and what it says.
    line: Option<(u64, String)>,
    /// An action that is over.
    settled: Vec<Key>,
}

/// What an action of this session is for.
enum Doing {
    Run(Vec<u8>),
    Glow,
    Say,
}

struct Work {
    brain: Brain,
    devices: Vec<Device>,
    /// The number of the next record, once the core has said it.
    next: Option<u64>,
    waiting: VecDeque<Record>,
    /// The record that is on its way to the disk.
    writing: Option<Record>,
    open: BTreeMap<Key, Doing>,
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
        next: None,
        waiting: VecDeque::new(),
        writing: None,
        open: BTreeMap::new(),
        idle: None,
    };
    loop {
        let told = work.brain.next().await?;
        work.hear(told).await?;
        work.write().await?;
        work.report().await?;
    }
}

impl Work {
    async fn hear(&mut self, told: Told) -> Result<(), SessionError> {
        match told {
            Told::Ready { next_record, .. } => self.next = Some(next_record),
            Told::Devices(devices) => self.devices = devices,
            Told::Input(input) => {
                let line = match input.what {
                    Inputted::Said {
                        trusted: true,
                        text,
                        ..
                    } => text,
                    _ => String::new(),
                };
                self.waiting.push_back(Record {
                    line: Some((input.number, line)),
                    ..Record::default()
                });
            }
            Told::Stored(Write::Record(_)) => {
                self.next = self.next.map(|number| number + 1);
                if let Some((_, line)) = self.writing.take().and_then(|record| record.line) {
                    self.does(line.trim()).await?;
                }
            }
            Told::NotStored { .. } => {
                if let Some(record) = self.writing.take() {
                    self.waiting.push_front(record);
                }
            }
            Told::Action { key, news } => self.news(key, news).await?,
            _ => {}
        }
        Ok(())
    }

    async fn write(&mut self) -> Result<(), SessionError> {
        let (Some(number), None) = (self.next, &self.writing) else {
            return Ok(());
        };
        let Some(record) = self.waiting.pop_front() else {
            return Ok(());
        };
        let held: Vec<u64> = record.line.iter().map(|(input, _)| *input).collect();
        self.brain
            .write_record(number, &[], &held, &record.settled)
            .await?;
        self.writing = Some(record);
        Ok(())
    }

    async fn report(&mut self) -> Result<(), SessionError> {
        let idle = self.open.is_empty() && self.waiting.is_empty() && self.writing.is_none();
        if self.next.is_none() || self.idle == Some(idle) {
            return Ok(());
        }
        self.idle = Some(idle);
        let activity = match idle {
            true => Activity::Idle,
            false => Activity::Working,
        };
        self.brain.report(activity, "", idle, None).await
    }

    async fn does(&mut self, line: &str) -> Result<(), SessionError> {
        if line.is_empty() {
            return Ok(());
        }
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "run" if !rest.is_empty() => {
                let start = command::Start {
                    script: rest.to_owned(),
                    ..Default::default()
                };
                let doing = Doing::Run(Vec::new());
                self.act(command::KIND, command::START, start.encode(), doing)
                    .await
            }
            "say" if !rest.is_empty() => self.say(rest).await,
            "glow" => {
                let numbers: Vec<u32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
                let &[level, for_ms] = numbers.as_slice() else {
                    return self.say(HELP).await;
                };
                let glow = Glow { level, for_ms }.encode_to_vec();
                self.act(kind::NAME, "glow", glow.into(), Doing::Glow).await
            }
            _ => self.say(HELP).await,
        }
    }

    /// Asks for an action of the first device of the kind.
    async fn act(
        &mut self,
        kind: &str,
        action: &str,
        arguments: bytes::Bytes,
        doing: Doing,
    ) -> Result<(), SessionError> {
        let Some(device) = self.devices.iter().find(|device| device.kind == kind) else {
            // With nothing to say it on, there is nothing left to do.
            return match kind == text::KIND {
                true => Ok(()),
                false => Box::pin(self.say(&format!("there is no device of {kind}"))).await,
            };
        };
        let key = self.brain.key()?;
        let request = Request::new(key.clone(), device, action, arguments);
        self.open.insert(key, doing);
        self.brain.send(request).await
    }

    async fn say(&mut self, words: &str) -> Result<(), SessionError> {
        let say = text::Say {
            text: words.to_owned(),
            ..Default::default()
        };
        self.act(text::KIND, text::SAY, say.encode(), Doing::Say)
            .await
    }

    async fn news(&mut self, key: Key, news: News) -> Result<(), SessionError> {
        match news {
            News::Output { data, .. } => {
                if let Some(Doing::Run(output)) = self.open.get_mut(&key)
                    && let Ok(piece) = command::read_output(&data)
                {
                    output.extend_from_slice(&piece);
                    output.truncate(SHOWN);
                }
            }
            News::Ended(end) => {
                let Some(doing) = self.open.remove(&key) else {
                    return Ok(());
                };
                self.waiting.push_back(Record {
                    settled: vec![key],
                    ..Record::default()
                });
                match doing {
                    Doing::Run(output) => self.say(&ran(&end, &output)).await?,
                    Doing::Glow => {
                        let how = match end.outcome {
                            Outcome::Done => "glow: done".to_owned(),
                            _ => format!("glow: {}", end.text),
                        };
                        self.say(&how).await?;
                    }
                    Doing::Say => {}
                }
            }
            News::NotStarted { text, .. } => {
                // What could not be said is not said again.
                if !matches!(self.open.remove(&key), None | Some(Doing::Say)) {
                    self.say(&format!("did not start: {text}")).await?;
                }
            }
            _ => {}
        }
        Ok(())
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
    use adam_sdk::end::Why;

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
