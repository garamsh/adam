//! A lamp of `never.seen/lamp/v1`, written with the SDK alone, that the suite of the Link contract
//! starts: `adam-conformance-link suite device -- <this program>`.

use std::collections::BTreeMap;
use std::error::Error;
use std::os::fd::{FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;
use std::{env, fs};

use adam_conformance_link::kind::{self, Glow};
use adam_sdk::connection::{Connection, Event, Program, Reporter, Sending, Unsure};
use adam_sdk::device::{Kind, Mark, Offer, Reach, Unit};
use adam_sdk::end::{End, Outcome, Why};
use adam_sdk::key::Key;
use adam_sdk::link::Link;
use prost::Message;
use tokio::time::{Instant, sleep_until};

type Failed = Box<dyn Error>;

/// How an action is kept: it runs, never started, or ended so.
#[derive(Clone, Copy, PartialEq)]
enum Kept {
    Running,
    Never,
    Done,
    Stopped,
}

struct Memory {
    file: PathBuf,
    mark: Option<Mark>,
    actions: BTreeMap<Key, Kept>,
}

impl Memory {
    fn read(folder: PathBuf) -> Result<Self, Failed> {
        let file = folder.join("memory");
        let mut memory = Self {
            file,
            mark: None,
            actions: BTreeMap::new(),
        };
        let text = fs::read_to_string(&memory.file).unwrap_or_default();
        for line in text.lines() {
            match line.split_once(' ') {
                Some(("mark", mark)) => {
                    let bytes = u64::from_str_radix(mark, 16)?.to_le_bytes();
                    memory.mark = Some(Mark::from_bytes(&bytes)?);
                }
                Some((key, kept)) => {
                    let kept = match kept {
                        "running" => Kept::Running,
                        "never" => Kept::Never,
                        "done" => Kept::Done,
                        _ => Kept::Stopped,
                    };
                    memory.actions.insert(key.parse()?, kept);
                }
                None => {}
            }
        }
        Ok(memory)
    }

    fn write(&self) -> Result<(), Failed> {
        let mut text = String::new();
        if let Some(mark) = &self.mark {
            let bytes = <[u8; 8]>::try_from(mark.as_bytes())?;
            text += &format!("mark {:x}\n", u64::from_le_bytes(bytes));
        }
        for (key, kept) in &self.actions {
            let kept = match kept {
                Kept::Running => "running",
                Kept::Never => "never",
                Kept::Done => "done",
                Kept::Stopped => "stopped",
            };
            text += &format!("{key} {kept}\n");
        }
        let next = self.file.with_extension("next");
        fs::write(&next, text)?;
        fs::rename(next, &self.file)?;
        Ok(())
    }

    fn keep(&mut self, key: &Key, kept: Kept) -> Result<(), Failed> {
        self.actions.insert(key.clone(), kept);
        self.write()
    }
}

#[expect(unsafe_code, reason = "a number that was inherited has no owner")]
fn inherited(number: i32) -> UnixStream {
    // SAFETY: the suite starts this program with the number open, and it is taken once.
    UnixStream::from(unsafe { OwnedFd::from_raw_fd(number) })
}

async fn say_how(reporter: &Reporter, sending: &Sending, kept: Kept) -> Result<(), Failed> {
    match kept {
        Kept::Running => reporter.running(sending, Default::default()).await?,
        Kept::Never => {
            let why = Why::Unspecified;
            reporter.not_started(sending, why, "never seen").await?;
        }
        Kept::Done => reporter.ended(sending, End::done(Vec::new())).await?,
        Kept::Stopped => {
            let end = End::new(Outcome::Stopped, Why::Restarted, "it was stopped");
            reporter.ended(sending, end).await?;
        }
    }
    Ok(())
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Failed> {
    let mut arguments = env::args().skip(1);
    let folder = match (arguments.next().as_deref(), arguments.next()) {
        (Some("--dir"), Some(folder)) => PathBuf::from(folder),
        _ => return Err("--dir <folder>".into()),
    };
    let mut memory = Memory::read(folder)?;
    // What ran when it was killed is over.
    for kept in memory.actions.values_mut() {
        if *kept == Kept::Running {
            *kept = Kept::Stopped;
        }
    }
    let link = Link::words(inherited(3), inherited(4))?;
    let program = Program {
        name: "never.seen lamp".to_owned(),
        version: "0".to_owned(),
    };
    let kind = Kind::parse(kind::PACKAGE)?;
    let mut connection = Connection::open(link, program, vec![kind]).await?;
    let reporter = connection.reporter();
    connection
        .register(Unit {
            name: "hall".to_owned(),
            mark: memory.mark.clone(),
            reach: Reach::Elsewhere,
            devices: vec![Offer {
                number: 1,
                name: "lamp".to_owned(),
                kind: kind::NAME.to_owned(),
                limits: adam_sdk::device::Limits {
                    max_open_actions: 4,
                    ..Default::default()
                },
                ..Offer::default()
            }],
            ..Unit::default()
        })
        .await?;
    let mut glowing: Vec<(Sending, Instant)> = Vec::new();
    loop {
        let next = glowing.iter().map(|(_, until)| *until).min();
        let event = tokio::select! {
            event = connection.next() => event?,
            () = sleep_until(next.unwrap_or_else(Instant::now)), if next.is_some() => {
                let now = Instant::now();
                let (over, rest) = glowing.into_iter().partition(|(_, until)| *until <= now);
                glowing = rest;
                let over: Vec<(Sending, Instant)> = over;
                for (sending, _) in over {
                    memory.keep(sending.key(), Kept::Done)?;
                    say_how(&reporter, &sending, Kept::Done).await?;
                }
                continue;
            }
        };
        match event {
            Event::Registered { mark, .. } => {
                if memory.mark.as_ref() != Some(&mark) {
                    if memory.mark.is_some() {
                        memory.actions.clear();
                    }
                    memory.mark = Some(mark);
                    memory.write()?;
                }
            }
            Event::Act(action) => {
                let sending = action.sending;
                // It ran already: what is remembered is told, and it does not run again.
                if let Some(kept) = memory.actions.get(sending.key()).copied()
                    && kept != Kept::Never
                {
                    say_how(&reporter, &sending, kept).await?;
                    continue;
                }
                let arguments = &action.arguments;
                let glow = Glow::decode(arguments.clone())
                    .ok()
                    .filter(|glow| glow.encoded_len() == arguments.len());
                let Some(glow) = glow else {
                    memory.keep(sending.key(), Kept::Never)?;
                    reporter
                        .not_started(&sending, Why::Invalid, "not a glow")
                        .await?;
                    continue;
                };
                memory.keep(sending.key(), Kept::Running)?;
                reporter.running(&sending, Default::default()).await?;
                let time = Duration::from_millis(glow.for_ms.into());
                glowing.push((sending, Instant::now() + time));
            }
            Event::Stop { sending, why } => {
                glowing.retain(|(other, _)| other != &sending);
                memory.keep(sending.key(), Kept::Stopped)?;
                let end = End::new(Outcome::Stopped, why, "it was stopped");
                reporter.ended(&sending, end).await?;
            }
            Event::Halt { epoch } => {
                for (sending, _) in glowing.drain(..) {
                    memory.keep(sending.key(), Kept::Stopped)?;
                    let end = End::new(Outcome::Stopped, Why::Halt, "halted");
                    reporter.ended(&sending, end).await?;
                }
                connection.stopped(epoch, Unsure::default()).await?;
            }
            Event::Ask { sending, .. } => {
                let kept = memory.actions.get(sending.key()).copied();
                let kept = kept.unwrap_or(Kept::Never);
                if kept == Kept::Never {
                    memory.keep(sending.key(), kept)?;
                }
                say_how(&reporter, &sending, kept).await?;
            }
            Event::Forget { keys, .. } => {
                memory.actions.retain(|key, _| !keys.contains(key));
                memory.write()?;
            }
            // The core says why, such as a kind that it does not know.
            Event::Refused { reason, .. } => return Err(reason.into()),
            _ => {}
        }
    }
}
