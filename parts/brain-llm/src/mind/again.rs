//! What the brain does when the end of a read or a write is uncertain. Both can be done again, so
//! the brain looks at the file instead of leaving that to the model.

use adam_sdk::end::Outcome;
use adam_sdk::kinds::{files, tools as servers};
use sha2::{Digest, Sha256};

use super::{Dev, Intent, News, edit, tools};

/// How many actions one call may take before its uncertain end is given to the model.
const STEPS: u32 = 6;

const CHANGED: &str =
    "the file has changed meanwhile, and may hold the change already: read it before you change it";

/// What an action that is done again carries on.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Again {
    /// The step of the call that this action is.
    pub step: u32,
    /// The write whose end was uncertain, which the file is read for.
    pub write: Option<Looked>,
    /// The answer of a tool server that this action keeps in a file.
    pub answer: Option<Answer>,
}

/// A write whose end was uncertain.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Looked {
    /// Its key, under which it stays uncertain while the file does not say what became of it.
    pub key: String,
    /// Its arguments.
    pub args: Vec<u8>,
}

/// The answer of a tool server whose whole text goes into a file.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Answer {
    /// What the model gets of it.
    pub text: String,
    /// The server says that the call failed.
    pub failed: bool,
    /// The file.
    pub path: String,
}

pub(super) enum Step {
    /// Another action of the same call, which still needs its key.
    Send(Box<Intent>),
    /// The result of the call: a write that the file could not be looked at for.
    Unsure { key: String, text: String },
    /// The result of the call.
    Done {
        text: String,
        failed: bool,
        seen: Option<(String, [u8; 32])>,
    },
}

/// What follows the end of an action of a file, or nothing where the end is the result.
pub(super) fn after(intent: &Intent, news: &News) -> Option<Step> {
    // A `write` over a file that is gone by now makes it anew.
    if let News::Ended {
        outcome, detail, ..
    } = news
        && let Some(anew) = edit::anew(intent, *outcome, detail)
    {
        return Some(Step::Send(Box::new(anew)));
    }
    // A file that keeps an answer only adds to it, whatever becomes of the file, and also when
    // the write never starts: the server has answered.
    if let Some(answer) = intent
        .again
        .as_ref()
        .and_then(|again| again.answer.as_ref())
    {
        let mut text = answer.text.clone();
        let done = matches!(
            news,
            News::Ended {
                outcome: Outcome::Done,
                ..
            }
        );
        if done {
            text.push_str(&format!("\nAll of it is in {}", answer.path));
        }
        return Some(Step::Done {
            text,
            failed: answer.failed,
            seen: None,
        });
    }
    let step = intent.again.as_ref().map_or(0, |again| again.step);
    if let Some(looked) = intent.again.as_ref().and_then(|again| again.write.as_ref()) {
        return looked_up(intent, news, looked, step);
    }
    let News::Ended { outcome, .. } = news else {
        return None;
    };
    if *outcome != Outcome::Unknown || step >= STEPS {
        return None;
    }
    match intent.action.as_str() {
        files::READ => send(intent, step, files::READ, intent.args.clone(), None),
        files::WRITE => {
            let args = files::Write::decode(&intent.args).ok()?;
            let look = files::Read {
                path: args.path,
                offset: 0,
                max_bytes: 1,
            };
            let looked = Looked {
                key: intent.key.clone(),
                args: intent.args.clone(),
            };
            send(
                intent,
                step,
                files::READ,
                look.encode().to_vec(),
                Some(looked),
            )
        }
        _ => None,
    }
}

fn send(
    intent: &Intent,
    step: u32,
    action: &str,
    args: Vec<u8>,
    write: Option<Looked>,
) -> Option<Step> {
    Some(Step::Send(Box::new(Intent {
        action: action.to_owned(),
        args,
        again: Some(Box::new(Again {
            step: step + 1,
            write,
            answer: None,
        })),
        ..intent.clone()
    })))
}

/// What follows the read that looks for a write. However the read ends, the write may have
/// happened, unless the file says otherwise.
fn looked_up(intent: &Intent, news: &News, looked: &Looked, step: u32) -> Option<Step> {
    let unsure = || {
        let why = match news {
            News::NotStarted { text, .. } | News::Ended { text, .. } => text.as_str(),
            News::Output { .. } => "",
        };
        Some(Step::Unsure {
            key: looked.key.clone(),
            text: format!(
                "uncertain: the write may have happened, and the file could not be looked at. Look before you repeat it. {why}"
            ),
        })
    };
    let wanted = files::Write::decode(looked.args.as_slice()).ok()?;
    let again = || send(intent, step, files::WRITE, looked.args.clone(), None);
    let News::Ended {
        outcome, detail, ..
    } = news
    else {
        return unsure();
    };
    match outcome {
        Outcome::Done => {
            let digest = files::Content::decode(detail.as_slice())
                .ok()
                .and_then(|content| <[u8; 32]>::try_from(content.digest.as_ref()).ok());
            match digest {
                None => unsure(),
                Some(digest) if digest == wanted.to => Some(Step::Done {
                    text: edit::written(intent),
                    failed: false,
                    seen: intent.writes.clone(),
                }),
                Some(digest) if wanted.from == Some(digest) => again(),
                Some(_) => Some(Step::Done {
                    text: CHANGED.to_owned(),
                    failed: true,
                    seen: None,
                }),
            }
        }
        // There was to be no file, and the read found none.
        Outcome::Failed if wanted.from.is_none() => again(),
        Outcome::Unknown if step < STEPS => send(
            intent,
            step,
            files::READ,
            intent.args.clone(),
            Some(looked.clone()),
        ),
        _ => unsure(),
    }
}

/// The write of the whole of a tool server's answer that is too long for the model.
pub(super) fn keep(intent: &Intent, news: &News, folder: &str, devices: &[Dev]) -> Option<Step> {
    let News::Ended {
        outcome: Outcome::Done,
        detail,
        ..
    } = news
    else {
        return None;
    };
    if intent.action != servers::CALL || folder.is_empty() {
        return None;
    }
    let files = devices.iter().find(|device| device.kind == files::KIND)?;
    let end = servers::CallEnd::decode(detail).ok()?;
    let content = tools::too_long(&end)?;
    let path = format!("{}/{}.txt", folder.trim_end_matches('/'), intent.key);
    let write = files::Write {
        path: path.clone(),
        from: None,
        to: Sha256::digest(content.as_bytes()).into(),
        content: content.into(),
    };
    Some(Step::Send(Box::new(Intent {
        device: files.name.clone(),
        action: files::WRITE.to_owned(),
        args: write.encode().to_vec(),
        writes: None,
        diff: None,
        again: Some(Box::new(Again {
            step: 1,
            write: None,
            answer: Some(Answer {
                text: tools::answered(&end),
                failed: end.is_error,
                path,
            }),
        })),
        ..intent.clone()
    })))
}
