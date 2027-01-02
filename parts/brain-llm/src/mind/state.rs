//! What the brain remembers, and the records that change it. The form is the brain's own.

use std::collections::{BTreeMap, BTreeSet};
use std::mem;

use adam_sdk::brain::Cause;
use serde::{Deserialize, Serialize};

use super::Config;
use super::tools::{self, Prefix};
use crate::provider::{Block, Call, Reply, Request, Stop, Turn};

const CUT_OFF_LIMIT: u32 = 3;
const EMPTY_LIMIT: u32 = 3;
/// Calls in a row that cannot be read, and failures in a row to change one file, before it ends.
const BAD_CALL_LIMIT: u32 = 3;
const CHANGE_LIMIT: u32 = 3;
const SAME_CALL_WARN: u32 = 4;
const SAME_CALL_LIMIT: u32 = 8;
pub(super) const NOT_RUN_STOPPED: &str = "not run: the task was stopped.";
const NOT_RUN_BROKEN: &str = "not run: an earlier call of this answer did not end done.";

/// An action that is written down before it is sent.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Intent {
    /// Its key.
    pub key: String,
    /// The call of the newest answer that it is a step of. Nothing for a text.
    pub call: Option<usize>,
    /// The device's name.
    pub device: String,
    /// The action's type.
    pub action: String,
    /// Its arguments.
    pub args: Vec<u8>,
    /// The file it writes and the digest it has then.
    pub writes: Option<(String, [u8; 32])>,
    /// The change that is made to the file that this reads.
    pub edit: Option<Box<Edit>>,
    /// What the model is told when this write is done: the lines that differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<Box<str>>,
    /// When it was written down, in milliseconds of the brain's clock.
    pub at: u64,
    /// How long a call waits for a command.
    pub wait_seconds: u64,
    /// A stop came after it.
    pub stopped: bool,
    /// It is done again, after an end that was uncertain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub again: Option<Box<super::Again>>,
    /// The name of the skill that this reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<Box<str>>,
}

/// A piece of a file to replace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Edit {
    /// The file.
    pub path: String,
    /// What is there.
    pub old: String,
    /// What comes in its place.
    pub new: String,
    /// Every time it is there.
    pub all: bool,
    /// For a `write` over a file, which has no old text: the digest the model saw of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<[u8; 32]>,
}

/// A command that goes on while no call waits for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Running {
    /// The device's name.
    pub device: String,
    /// When it was started, as [`Intent::at`].
    pub since: u64,
    /// A stop came after it was left running.
    pub stopped: bool,
}

/// One change of what the brain remembers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Record {
    /// The request was too long for the model.
    TooLong,
    /// A summary that stands for the older turns.
    Summary {
        /// The turns it stands for.
        keep: usize,
        /// The model's words.
        text: String,
        /// What it cost.
        cost: u64,
    },
    /// The end of a command that no call waited for.
    Ended {
        /// Its key.
        key: String,
        /// What the model is told.
        text: String,
        /// Its end was uncertain.
        unsure: bool,
    },
    /// An input about an earlier action. It restarts nothing that a stop ended.
    Late {
        /// Its number.
        number: u64,
        /// When it came, as [`Intent::at`].
        at: u64,
        /// What the model is told.
        text: String,
    },
    /// Room is made in what is sent to the model.
    Shrink {
        /// The bytes that are to be freed.
        free: usize,
    },
    /// An input that asks nothing of the model.
    Noted,
    /// Devices went away.
    Went {
        /// What the model is told.
        text: String,
    },
    /// An input with words.
    Heard {
        /// Its number.
        number: u64,
        /// When it came, as [`Intent::at`].
        at: u64,
        /// It comes from a person whom the body trusts.
        person: bool,
        /// What the model is told.
        text: String,
    },
    /// The start of every request, fixed when it is first needed.
    Prefix(Prefix),
    /// A whole answer.
    Answer {
        /// How many of the inputs that wait were in the request.
        heard: usize,
        /// How many of the numbers of [`State::unanswered`] were in it.
        answers: usize,
        /// The answer.
        #[serde(with = "reply")]
        reply: Reply,
        /// What it cost, in millionths of a dollar.
        cost: u64,
    },
    /// The model is about to be asked.
    Asking,
    /// A call without an answer used something.
    Spent {
        /// What it cost, in millionths of a dollar.
        cost: u64,
    },
    /// An action is about to be sent.
    Intent(Intent),
    /// What came of a call.
    Result {
        /// Its place in the answer.
        call: usize,
        /// What the model is told.
        text: String,
        /// It did not do what it was asked.
        failed: bool,
        /// A file that was read or written, with its digest.
        seen: Option<(String, [u8; 32])>,
        /// The key of the action, when its end was uncertain.
        unsure: Option<String>,
        /// The command goes on: the call stopped waiting for it.
        left: bool,
    },
    /// The text that was due is said, or will never be.
    Said,
    /// The text that is due found no such device: it goes out under a new key.
    Moved,
    /// The text that was due is refused for good.
    Unsaid {
        /// Why, in words.
        why: String,
    },
    /// The task stops.
    Stop {
        /// Why.
        reason: String,
        /// Why the model gives no answer.
        cause: Option<Why>,
        /// The brain cannot go on without a person.
        stuck: Option<String>,
    },
}

/// [`Cause`] as it is written down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// The key was refused.
    Key,
    /// The balance is empty.
    Balance,
    /// A limit of use.
    Limit,
    /// Something else.
    Other,
}

impl From<Cause> for Why {
    fn from(cause: Cause) -> Self {
        match cause {
            Cause::KeyRefused => Self::Key,
            Cause::BalanceEmpty => Self::Balance,
            Cause::UsageLimit => Self::Limit,
            Cause::Other => Self::Other,
        }
    }
}

impl From<Why> for Cause {
    fn from(why: Why) -> Self {
        match why {
            Why::Key => Self::KeyRefused,
            Why::Balance => Self::BalanceEmpty,
            Why::Limit => Self::UsageLimit,
            Why::Other => Self::Other,
        }
    }
}

mod reply {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::provider::{Call, Reply, Stop};

    type Parts = (String, String, Vec<Call>, Stop);

    pub(super) fn serialize<S: Serializer>(reply: &Reply, to: S) -> Result<S::Ok, S::Error> {
        (&reply.raw, &reply.text, &reply.calls, reply.stop).serialize(to)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Reply, D::Error> {
        let (raw, text, calls, stop) = Parts::deserialize(from)?;
        Ok(Reply {
            raw,
            text,
            calls,
            stop,
        })
    }
}

/// A call of the newest answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    /// The call.
    pub call: Call,
    /// Its result: the text, and whether it failed.
    pub result: Option<(String, bool)>,
}

/// A text that is to be said.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Due {
    /// The record that made it due, which names its action.
    pub record: u64,
    /// The words.
    pub text: String,
    /// It reports a stop and answers nothing.
    pub report: bool,
    /// Why the model gives no answer.
    pub cause: Option<Why>,
    /// The text that is due after this one.
    pub then: Option<Box<Due>>,
}

/// What the brain remembers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The start of every request.
    pub prefix: Option<Prefix>,
    /// The conversation so far.
    pub turns: Vec<Turn>,
    /// What came in and was not yet in an answered request.
    pub inbox: Vec<Block>,
    /// The numbers of the inputs that no text answered yet.
    pub unanswered: Vec<u64>,
    /// How many of those the text that is due answers.
    pub seen: usize,
    /// What the model is told with the next input.
    pub untold: Vec<String>,
    /// A task ended, so the next one starts with the tools and instructions of its own time.
    pub renew: bool,
    /// The calls of the newest answer.
    pub calls: Vec<Open>,
    /// The record of that answer.
    pub answer_record: u64,
    /// The action that is under way.
    pub intent: Option<Intent>,
    /// The text that is due.
    pub say: Option<Due>,
    /// The commands that no call waits for, by their keys.
    pub running: BTreeMap<String, Running>,
    /// The summary that stands before the turns.
    pub summary: Option<String>,
    /// The summaries since the last answer.
    pub summaries: u32,
    /// The last request was too long.
    pub too_long: bool,
    /// What a person said in this task, the task first.
    pub words: Vec<String>,
    /// The files that were written.
    pub changed: BTreeSet<String>,
    /// When the present task began, as [`Intent::at`].
    pub began: Option<u64>,
    /// A stop came and nothing new since.
    pub stopped: bool,
    /// The digests of the files that the model has seen as a whole.
    pub files: BTreeMap<String, [u8; 32]>,
    /// The answers of the task so far.
    pub steps: u32,
    /// Answers in a row that were cut off.
    pub cut_off: u32,
    /// Answers in a row with nothing in them.
    pub empty: u32,
    /// Calls in a row that could not be read.
    #[serde(default)]
    pub unreadable: u32,
    /// Failures in a row to change a file, by its path.
    #[serde(default)]
    pub unchanged: BTreeMap<String, u32>,
    /// What the task has cost, in millionths of a dollar: every call counts.
    pub cost: u64,
    /// The times the request that is due was begun without an answer.
    pub asked: u32,
    /// The last call with its result.
    pub last_call: String,
    /// The times in a row it was made.
    pub same: u32,
    /// Why the brain cannot go on without a person.
    pub stuck: Option<String>,
    /// The cause of that, where the model's API is the reason.
    pub stuck_cause: Option<Why>,
    /// The keys of the actions that ended uncertain, and whether a stop came after.
    pub unsure: BTreeMap<String, bool>,
    /// The skills that were read in this task.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub read_skills: BTreeSet<String>,
}

impl State {
    /// Takes one record, which has the number `number`.
    pub fn apply(&mut self, number: u64, record: Record) {
        match record {
            Record::Heard {
                number,
                at,
                person,
                text,
            } => {
                self.began.get_or_insert(at);
                if person {
                    self.words.push(text.clone());
                }
                self.stopped = false;
                self.stuck = None;
                self.stuck_cause = None;
                // What a person says can change what the same call gives.
                self.same = 0;
                self.unreadable = 0;
                self.unchanged.clear();
                self.unanswered.push(number);
                for untold in mem::take(&mut self.untold) {
                    self.note(&untold);
                }
                self.inbox.push(Block::Text(text));
            }
            Record::Prefix(prefix) => {
                self.renew = false;
                if self.prefix.as_ref().is_some_and(|old| *old != prefix) {
                    self.forget_raw();
                }
                self.prefix = Some(prefix);
            }
            Record::Late { number, at, text } => {
                if !self.stopped {
                    self.began.get_or_insert(at);
                    self.unanswered.push(number);
                }
                self.note(&text);
            }
            Record::Shrink { free } => {
                self.asked = 0;
                self.too_long = false;
                self.shrink(free);
            }
            Record::Answer {
                heard,
                answers,
                reply,
                cost,
            } => {
                self.seen = answers;
                self.asked = 0;
                self.cost = self.cost.saturating_add(cost);
                self.answer(number, heard, reply);
            }
            Record::Asking => self.asked += 1,
            Record::Spent { cost } => self.cost = self.cost.saturating_add(cost),
            Record::Intent(intent) => self.intent = Some(intent),
            Record::Result {
                call,
                text,
                failed,
                seen,
                unsure,
                left,
            } => {
                if let Some(intent) = self.intent.as_ref().filter(|i| i.call == Some(call)) {
                    if left {
                        let running = Running {
                            device: intent.device.clone(),
                            since: self.running.get(&intent.key).map_or(intent.at, |c| c.since),
                            stopped: intent.stopped,
                        };
                        self.running.insert(intent.key.clone(), running);
                    } else {
                        self.running.remove(&intent.key);
                    }
                }
                self.files.extend(seen);
                if !failed {
                    let read = self.intent.as_ref().filter(|i| i.call == Some(call));
                    let read = read.and_then(|i| i.skill.as_deref());
                    self.read_skills.extend(read.map(str::to_owned));
                }
                let changing = self.intent.as_ref().and_then(|i| {
                    let written = i.writes.as_ref().map(|(path, _)| path);
                    written.or(i.edit.as_ref().map(|e| &e.path)).cloned()
                });
                if let Some(path) = changing {
                    self.changing(path, failed);
                }
                let wrote = self.intent.as_ref().and_then(|i| i.writes.as_ref());
                if !failed && let Some((path, _)) = wrote {
                    self.changed.insert(path.clone());
                }
                if let Some(key) = unsure {
                    let stopped = self.intent.as_ref().is_some_and(|i| i.stopped);
                    self.unsure.insert(key, stopped);
                }
                if self.intent.as_ref().is_some_and(|i| i.call == Some(call)) {
                    self.intent = None;
                }
                let Some(open) = self.calls.get_mut(call) else {
                    return;
                };
                let readable =
                    tools::readable(self.prefix.as_ref(), &open.call.name, &open.call.input);
                let made = format!("{}\n{}\n{text}", open.call.name, open.call.input);
                open.result = Some((text, failed));
                if failed {
                    self.not_run(call + 1, NOT_RUN_BROKEN);
                }
                self.unreadable = if readable { 0 } else { self.unreadable + 1 };
                if self.unreadable >= BAD_CALL_LIMIT {
                    self.give_up(number, "three tool calls in a row could not be read");
                }
                self.count(number, made);
            }
            Record::Noted => {}
            Record::Went { text } => self.note(&text),
            Record::Ended { key, text, unsure } => {
                let command = self.running.remove(&key);
                self.note(&format!(
                    "From the command with the handle {key}, which ended, not from a person:\n{text}"
                ));
                if unsure {
                    let stopped = command.is_some_and(|command| command.stopped);
                    self.unsure.insert(key, stopped);
                }
            }
            // The model's API answered, so the brain did not end while it asked.
            Record::TooLong => {
                self.asked = 0;
                self.too_long = true;
            }
            Record::Summary { keep, text, cost } => {
                self.cost = self.cost.saturating_add(cost);
                self.asked = 0;
                self.too_long = false;
                self.summaries += 1;
                self.turns.drain(..keep.min(self.turns.len()));
                self.forget_raw();
                self.summary = Some(self.with_kept_words(text));
            }
            Record::Said => {
                self.intent = None;
                if let Some(next) = self.say.take().and_then(|due| due.then) {
                    self.say = Some(*next);
                    return;
                }
                self.unanswered
                    .drain(..self.seen.min(self.unanswered.len()));
                self.seen = 0;
                if !self.wants_model() {
                    self.words.clear();
                    self.read_skills.clear();
                    self.began = None;
                    self.steps = 0;
                    self.cost = 0;
                    self.renew = true;
                }
            }
            Record::Moved => {
                self.intent = None;
                // After a stop only its report is still due.
                if let Some(next) = self.say.as_mut().and_then(|due| due.then.take()) {
                    self.say = Some(*next);
                } else if let Some(due) = &mut self.say {
                    // The core keeps the end of the old key and would say it again.
                    due.record = number;
                }
            }
            Record::Unsaid { why } => {
                self.apply(number, Record::Said);
                if self.say.is_none() {
                    let note = format!("Your last text could not be sent: {why}");
                    if self.wants_model() {
                        self.note(&note);
                    } else {
                        // It wakes nobody: a person has to act, and hears it from the report.
                        self.stuck = Some(format!("a text could not be sent: {why}"));
                        self.untold.push(note);
                    }
                }
            }
            Record::Stop {
                reason,
                cause,
                stuck,
            } => {
                let active = !self.inbox.is_empty() || !self.calls.is_empty() || self.steps > 0;
                let running = self.intent.as_ref().and_then(|i| i.call);
                for (at, open) in self.calls.iter_mut().enumerate() {
                    if Some(at) != running && open.result.is_none() {
                        open.result = Some((NOT_RUN_STOPPED.to_owned(), true));
                    }
                }
                self.stopped = true;
                self.began = None;
                if let Some(intent) = &mut self.intent {
                    intent.stopped = true;
                }
                self.running
                    .values_mut()
                    .for_each(|command| command.stopped = true);
                self.unsure.values_mut().for_each(|stopped| *stopped = true);
                self.stuck_cause = cause.filter(|_| stuck.is_some());
                self.stuck = stuck;
                self.asked = 0;
                if active || self.say.is_some() {
                    let report = Due {
                        record: number,
                        text: format!("I stopped: {reason}.\nSteps taken: {}.", self.steps),
                        report: true,
                        cause,
                        then: None,
                    };
                    let sending = self.intent.as_ref().is_some_and(|i| i.call.is_none());
                    match &mut self.say {
                        Some(due) if due.report => {}
                        // The text may be out already: the report follows it.
                        Some(due) if sending => due.then = Some(Box::new(report)),
                        _ => self.say = Some(report),
                    }
                    self.seen = self.unanswered.len();
                }
                self.renew = true;
                self.steps = 0;
                self.cost = 0;
                self.cut_off = 0;
                self.empty = 0;
            }
        }
    }

    fn answer(&mut self, number: u64, heard: usize, reply: Reply) {
        self.summaries = 0;
        let rest = self.inbox.split_off(heard.min(self.inbox.len()));
        let inbox = mem::replace(&mut self.inbox, rest);
        let asked = self.blocks(inbox);
        self.turns.push(Turn::Brain(asked));
        self.calls.clear();
        self.steps += 1;
        self.cut_off = if reply.stop == Stop::CutOff {
            self.cut_off + 1
        } else {
            0
        };
        // An answer with nothing in it is not kept.
        if reply.text.trim().is_empty() && reply.calls.is_empty() {
            self.empty += 1;
        } else {
            self.empty = 0;
            self.turns.push(Turn::Model {
                raw: Some(reply.raw),
                text: reply.text.clone(),
                calls: reply.calls.clone(),
            });
        }
        self.answer_record = number;
        self.calls = reply
            .calls
            .into_iter()
            .map(|call| Open { call, result: None })
            .collect();
        let end = match reply.stop {
            Stop::Done => {
                if self.calls.is_empty() {
                    if self.empty >= EMPTY_LIMIT {
                        Some("the model answered with nothing three times")
                    } else if self.empty > 0 {
                        self.note("Your answer was empty.");
                        None
                    } else {
                        self.say = Some(Due {
                            record: number,
                            text: reply.text,
                            report: false,
                            cause: None,
                            then: None,
                        });
                        None
                    }
                } else {
                    None
                }
            }
            Stop::CutOff => {
                self.not_run(0, "not run: the answer was cut off.");
                if self.calls.is_empty() {
                    self.note("Your answer was cut off at its length limit.");
                }
                (self.cut_off >= CUT_OFF_LIMIT).then_some("the answers were cut off three times")
            }
            Stop::Refused => {
                self.not_run(0, "not run: the answer was refused.");
                Some("the model refused to answer")
            }
        };
        if let Some(reason) = end {
            let stop = Record::Stop {
                reason: reason.to_owned(),
                cause: None,
                stuck: None,
            };
            self.apply(number, stop);
        }
    }

    fn count(&mut self, number: u64, made: String) {
        self.same = if made == self.last_call {
            self.same + 1
        } else {
            1
        };
        self.last_call = made;
        if self.same == SAME_CALL_WARN {
            self.note("You have made the same call with the same result several times in a row. Try something else or say what stands in the way.");
        } else if self.same >= SAME_CALL_LIMIT {
            self.give_up(number, "the same call gave the same result again and again");
        }
    }

    fn give_up(&mut self, number: u64, reason: &str) {
        let stop = Record::Stop {
            reason: reason.to_owned(),
            cause: None,
            stuck: None,
        };
        self.apply(number, stop);
    }

    fn changing(&mut self, path: String, failed: bool) {
        if !failed {
            self.unchanged.remove(&path);
            return;
        }
        let failures = self.unchanged.entry(path.clone()).or_default();
        *failures += 1;
        if *failures == CHANGE_LIMIT {
            self.note(&format!("Changing {path} failed three times in a row. Read it again, or write the whole file."));
        }
    }

    /// A turn of the model cannot be sent as it came once what was before it changed.
    pub(super) fn forget_raw(&mut self) {
        for turn in &mut self.turns {
            if let Turn::Model { raw, .. } = turn {
                *raw = None;
            }
        }
    }

    fn note(&mut self, text: &str) {
        self.inbox.push(Block::Text(text.to_owned()));
    }

    fn not_run(&mut self, from: usize, why: &str) {
        for open in self.calls.iter_mut().skip(from) {
            if open.result.is_none() {
                open.result = Some((why.to_owned(), true));
            }
        }
    }

    /// The call that is next to run.
    pub fn open_call(&self) -> Option<usize> {
        self.calls.iter().position(|open| open.result.is_none())
    }

    /// The model has something to answer.
    pub fn wants_model(&self) -> bool {
        !self.stopped
            && self.say.is_none()
            && self.open_call().is_none()
            && (!self.inbox.is_empty() || !self.calls.is_empty())
    }

    /// The model's summary, and after it what must not be left to a summary.
    fn with_kept_words(&self, summary: String) -> String {
        let mut text = format!("What happened before, in short:\n{summary}");
        let mut add = |head: &str, lines: &mut dyn Iterator<Item = &String>| {
            let lines: Vec<&str> = lines.map(String::as_str).collect();
            if !lines.is_empty() {
                text.push_str(&format!("\n\n{head}\n{}", lines.join("\n")));
            }
        };
        // Of the later words the newest are kept, up to about 20,000 tokens.
        let mut room = 80_000;
        let later: Vec<&String> = self
            .words
            .iter()
            .skip(1)
            .rev()
            .take_while(|words| {
                let fits = words.len() <= room;
                room = room.saturating_sub(words.len());
                fits
            })
            .collect();
        add("The task, word for word:", &mut self.words.iter().take(1));
        add(
            "What a person said after it, word for word:",
            &mut later.into_iter().rev(),
        );
        add("The files changed so far:", &mut self.changed.iter());
        add(
            "The skills read so far in this task. Read one again before you go on with its work:",
            &mut self.read_skills.iter(),
        );
        add(
            "The actions whose end nobody can tell:",
            &mut self.unsure.keys(),
        );
        text
    }

    /// The results of the newest answer, and then `inbox`.
    fn blocks(&self, inbox: Vec<Block>) -> Vec<Block> {
        let results = self.calls.iter().map(|open| {
            let (text, failed) = open.result.clone().unwrap_or_default();
            Block::Result {
                call: open.call.id.clone(),
                text,
                failed,
            }
        });
        results.chain(inbox).collect()
    }

    /// The request that is due. It is made of the state alone, so it is the same after a restart.
    pub fn request(&self, config: &Config) -> Request {
        let prefix = self.prefix.clone().unwrap_or_default();
        let mut turns = self.turns.clone();
        turns.push(Turn::Brain(self.blocks(self.inbox.clone())));
        if let Some(summary) = &self.summary {
            let summary = Block::Text(summary.clone());
            match turns.first_mut() {
                Some(Turn::Brain(blocks)) => blocks.insert(0, summary),
                _ => turns.insert(0, Turn::Brain(vec![summary])),
            }
        }
        Request {
            model: config.model.clone(),
            system: prefix.system,
            tools: prefix.tools,
            turns,
            max_tokens: config.max_tokens,
            window: config.window,
        }
    }
}
