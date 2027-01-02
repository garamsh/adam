//! What the brain does when the end of a read or a write is uncertain. Both can be done again, so
//! the brain looks at the file instead of leaving that to the model.

use adam_sdk::end::Outcome;
use adam_sdk::kinds::files;

use super::{Intent, News};

/// How many actions one call may take before its uncertain end is given to the model.
const STEPS: u32 = 6;

const CHANGED: &str =
    "the file has changed meanwhile, and may hold the change already: read it before you change it";

/// What an action that is done again carries on.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Again {
    /// The step of the call that this action is.
    pub step: u32,
    /// The arguments of the write whose end was uncertain, which the file is read for.
    pub write: Option<Vec<u8>>,
}

pub(super) enum Step {
    /// Another action of the same call, which still needs its key.
    Send(Box<Intent>),
    /// The result of the call.
    Done {
        text: String,
        failed: bool,
        seen: Option<(String, [u8; 32])>,
    },
}

/// What follows the end of an action of a file, or nothing where the end is the result.
pub(super) fn after(intent: &Intent, news: &News) -> Option<Step> {
    let News::Ended {
        outcome, detail, ..
    } = news
    else {
        return None;
    };
    let step = intent.again.as_ref().map_or(0, |again| again.step);
    let write = intent.again.as_ref().and_then(|again| again.write.as_ref());
    let next = |action: &str, args: Vec<u8>, write: Option<Vec<u8>>| {
        Some(Step::Send(Box::new(Intent {
            action: action.to_owned(),
            args,
            again: Some(Box::new(Again {
                step: step + 1,
                write,
            })),
            ..intent.clone()
        })))
    };
    let uncertain = *outcome == Outcome::Unknown && step < STEPS;
    let Some(write) = write else {
        return match intent.action.as_str() {
            files::READ if uncertain => next(files::READ, intent.args.clone(), None),
            files::WRITE if uncertain => {
                let args = files::Write::decode(&intent.args).ok()?;
                let look = files::Read {
                    path: args.path,
                    offset: 0,
                    max_bytes: 1,
                };
                let write = Some(intent.args.clone());
                next(files::READ, look.encode().to_vec(), write)
            }
            _ => None,
        };
    };
    let wanted = files::Write::decode(write).ok()?;
    match outcome {
        Outcome::Done => {
            let content = files::Content::decode(detail).ok()?;
            let digest = <[u8; 32]>::try_from(content.digest.as_ref()).ok()?;
            if digest == wanted.to {
                Some(Step::Done {
                    text: "written".to_owned(),
                    failed: false,
                    seen: intent.writes.clone(),
                })
            } else if wanted.from == Some(digest) {
                next(files::WRITE, write.clone(), None)
            } else {
                Some(Step::Done {
                    text: CHANGED.to_owned(),
                    failed: true,
                    seen: None,
                })
            }
        }
        // There was to be no file, and the read found none.
        Outcome::Failed if wanted.from.is_none() => next(files::WRITE, write.clone(), None),
        _ if uncertain => next(files::READ, intent.args.clone(), Some(write.clone())),
        _ => None,
    }
}
