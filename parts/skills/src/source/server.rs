//! The skills that a tool server answers with its tools `list_skills` and `read_skill`.
//!
//! `list_skills` answers `{"skills": [{"id", "name", "summary", "from"}], "unread"}`, and
//! `read_skill`, which takes `{"skill": <id>}`, answers `{"name", "body"}`.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use adam_kinds::skills::{ReadEnd, ReadFailureReason, Skill, SkillList};
use adam_sdk::kinds::tools::{CallEnd, Part};
use adam_tools::server::{Failed as CallFailed, REACH, Server, Session};
use serde::Deserialize;
use serde_json::{Map, Value};
use tokio::sync::{Mutex, Notify};
use tokio::time::timeout;

use super::{Failed, Fit, MAX_ID, MAX_NAME, MAX_SUMMARY, MAX_TEXT, MAX_UNREAD, Unlisted, cut};

/// How often the server is asked for its list. It does not say when the list changed.
const POLL: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
/// How long a read waits for a server that is not reached.
const ON_READ: Duration = Duration::from_secs(10);

#[derive(Deserialize)]
struct Listed {
    skills: Vec<Entry>,
    #[serde(default)]
    unread: String,
}

#[derive(Deserialize)]
struct Entry {
    id: String,
    name: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    from: String,
}

#[derive(Deserialize)]
struct Text {
    name: String,
    body: String,
}

/// Why a tool of the server gave no answer to use.
enum NoAnswer {
    Unreached,
    /// The server said why.
    Said(String),
}

pub(crate) struct Remote {
    server: Server,
    session: Mutex<Option<Arc<Session>>>,
    call_timeout: Duration,
    retry_most: Duration,
    missed: Notify,
}

impl Remote {
    pub(crate) fn new(settings: &adam_tools::Settings) -> Result<Self, adam_tools::Error> {
        Ok(Self {
            server: Server::new(settings)?,
            session: Mutex::default(),
            call_timeout: settings.call_timeout(),
            retry_most: settings.retry_most(),
            missed: Notify::new(),
        })
    }

    pub(crate) fn poll(&self) -> Duration {
        POLL
    }

    pub(crate) fn retry_most(&self) -> Duration {
        self.retry_most
    }

    pub(crate) async fn missed(&self) {
        self.missed.notified().await;
    }

    /// The open session, or a new one.
    async fn session(&self) -> Option<Arc<Session>> {
        let mut open = self.session.lock().await;
        if open.is_none() {
            let session = timeout(REACH, self.server.connect()).await.ok().flatten()?;
            *open = Some(Arc::new(session));
        }
        open.clone()
    }

    /// Lets go of a session that no longer answers. The calls that still run keep it.
    async fn leave(&self, session: &Arc<Session>) {
        let mut open = self.session.lock().await;
        if open.as_ref().is_some_and(|open| Arc::ptr_eq(open, session)) {
            *open = None;
        }
    }

    /// Calls a tool that only reads, once more over a new session where the old one did not answer.
    async fn call(
        &self,
        tool: &str,
        arguments: &Map<String, Value>,
        reach_within: Duration,
    ) -> Result<CallEnd, NoAnswer> {
        for _ in 0..2 {
            let session = timeout(reach_within, self.session()).await.ok().flatten();
            let Some(session) = session else {
                break;
            };
            let caller = session.caller();
            let call = caller.call(tool.to_owned(), arguments.clone(), std::future::pending());
            match timeout(self.call_timeout, call).await {
                Ok(Some(Ok(end))) => return Ok(end),
                Ok(Some(Err(CallFailed::Refused { message, .. }))) => {
                    return Err(NoAnswer::Said(message));
                }
                // The time for an answer is over, which a second call would only double.
                Err(_) => {
                    self.leave(&session).await;
                    break;
                }
                _ => self.leave(&session).await,
            }
        }
        Err(NoAnswer::Unreached)
    }

    pub(crate) async fn list(&self) -> Result<SkillList, Unlisted> {
        let unread = |why: &str| {
            let why = format!("the server did not list its skills: {why}");
            Unlisted::Unread(cut(&why, MAX_UNREAD).to_owned())
        };
        let end = match self.call("list_skills", &Map::new(), REACH).await {
            Ok(end) => end,
            Err(NoAnswer::Unreached) => return Err(Unlisted::Unreached),
            Err(NoAnswer::Said(why)) => return Err(unread(&why)),
        };
        if end.is_error {
            return Err(unread(&said(&end)));
        }
        let text = if end.structured.is_empty() {
            said(&end)
        } else {
            end.structured
        };
        let listed: Listed =
            serde_json::from_str(&text).map_err(|_| unread("its answer is no list"))?;
        let mut fit = Fit::default();
        let mut ids = HashSet::new();
        let mut dropped = 0;
        for entry in listed.skills {
            // An id is what a skill is read by, so it is neither cut nor there twice.
            if entry.id.is_empty() || entry.id.len() > MAX_ID || !ids.insert(entry.id.clone()) {
                dropped += 1;
                continue;
            }
            fit.take(Skill {
                id: entry.id,
                name: cut(&entry.name, MAX_NAME).to_owned(),
                summary: cut(&entry.summary, MAX_SUMMARY).to_owned(),
                from: cut(&entry.from, MAX_NAME).to_owned(),
            });
        }
        let mut list = fit.list;
        let mut why = listed.unread;
        if dropped > 0 {
            if !why.is_empty() {
                why.push_str("; ");
            }
            why.push_str(&format!("{dropped} have no id of their own"));
        }
        cut(&why, MAX_UNREAD).clone_into(&mut list.unread);
        Ok(list)
    }

    pub(crate) async fn read(&self, id: String) -> Result<ReadEnd, Failed> {
        let failed = |reason, message: &str| Failed {
            reason,
            message: cut(message, MAX_UNREAD).to_owned(),
        };
        let arguments = [("skill".to_owned(), Value::String(id))]
            .into_iter()
            .collect();
        let end = match self.call("read_skill", &arguments, ON_READ).await {
            Ok(end) => end,
            Err(NoAnswer::Unreached) => {
                self.missed.notify_one();
                let message = "the server is not reached";
                return Err(failed(ReadFailureReason::Unread, message));
            }
            Err(NoAnswer::Said(why)) => {
                return Err(failed(ReadFailureReason::Unspecified, &why));
            }
        };
        if end.is_error {
            return Err(failed(ReadFailureReason::Unspecified, &said(&end)));
        }
        let text: Text = serde_json::from_str(&said(&end)).map_err(|_| {
            let message = "the server's answer is no skill, or is too large";
            failed(ReadFailureReason::Unread, message)
        })?;
        let kept = cut(&text.body, MAX_TEXT);
        Ok(ReadEnd {
            name: cut(&text.name, MAX_NAME).to_owned(),
            dropped_bytes: (text.body.len() - kept.len()) as u64,
            text: kept.to_owned(),
        })
    }
}

/// The text of an answer.
fn said(end: &CallEnd) -> String {
    end.parts
        .iter()
        .filter_map(|part| match part {
            Part::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests;
