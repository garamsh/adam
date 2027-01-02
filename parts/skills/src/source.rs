//! Where skills come from. What the device answers does not depend on it.

mod folder;
mod server;

use std::sync::Arc;
use std::time::Duration;

use adam_kinds::skills::{ReadEnd, ReadFailureReason, Skill, SkillList};
use adam_sdk::device::Reach;
use prost::Message as _;

use crate::settings::From;
use folder::Folder;
use server::Remote;

const MAX_ID: usize = 256;
const MAX_NAME: usize = 256;
const MAX_SUMMARY: usize = 4 << 10;
const MAX_UNREAD: usize = 4 << 10;
const MAX_LIST: usize = 256 << 10;
const MAX_TEXT: usize = 256 << 10;
/// How often a folder is looked at.
const FOLDER_POLL: Duration = Duration::from_secs(2);

/// Why a skill has no text.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) reason: ReadFailureReason,
    pub(crate) message: String,
}

/// Why there is no list.
#[derive(Debug)]
pub(crate) enum Unlisted {
    /// The source answered, and nothing of the list could be read.
    Unread(String),
    /// The source was not reached.
    Unreached,
}

#[derive(Clone)]
pub(crate) enum Source {
    Folder(Folder),
    Server(Arc<Remote>),
}

impl Source {
    pub(crate) fn open(from: From) -> Result<Self, adam_tools::Error> {
        Ok(match from {
            From::Folder(path) => Self::Folder(Folder::new(path)),
            From::Server(settings) => Self::Server(Arc::new(Remote::new(&settings)?)),
        })
    }

    /// What the source is, to show.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Folder(_) => "folder",
            Self::Server(_) => "server",
        }
    }

    pub(crate) fn reach(&self) -> Reach {
        match self {
            Self::Folder(_) => Reach::InBox,
            Self::Server(_) => Reach::Elsewhere,
        }
    }

    /// How long after a list the next one is asked for.
    pub(crate) fn poll(&self) -> Duration {
        match self {
            Self::Folder(_) => FOLDER_POLL,
            Self::Server(remote) => remote.poll(),
        }
    }

    /// The longest wait between two tries to reach the source.
    pub(crate) fn retry_most(&self) -> Duration {
        match self {
            Self::Folder(_) => FOLDER_POLL,
            Self::Server(remote) => remote.retry_most(),
        }
    }

    /// Ends when a read did not reach the source.
    pub(crate) async fn missed(&self) {
        match self {
            Self::Folder(_) => std::future::pending().await,
            Self::Server(remote) => remote.missed().await,
        }
    }

    /// The list as it is now.
    pub(crate) async fn list(&self) -> Result<SkillList, Unlisted> {
        match self {
            Self::Folder(folder) => {
                let folder = folder.clone();
                // A folder of a network can take long to answer.
                tokio::task::spawn_blocking(move || folder.list())
                    .await
                    .unwrap_or_else(|_| Err("the folder could not be read".to_owned()))
                    .map_err(Unlisted::Unread)
            }
            Self::Server(remote) => remote.list().await,
        }
    }

    pub(crate) async fn read(&self, id: String) -> Result<ReadEnd, Failed> {
        match self {
            Self::Folder(folder) => {
                let folder = folder.clone();
                tokio::task::spawn_blocking(move || folder.read(&id))
                    .await
                    .unwrap_or_else(|_| {
                        Err(Failed {
                            reason: ReadFailureReason::Unread,
                            message: "the folder could not be read".to_owned(),
                        })
                    })
            }
            Self::Server(remote) => remote.read(id).await,
        }
    }
}

/// The skills that there is room for, in the order of the source.
#[derive(Default)]
struct Fit {
    list: SkillList,
    size: usize,
}

impl Fit {
    fn take(&mut self, skill: Skill) {
        let takes = skill.encoded_len() + 4;
        // Nothing follows one that is left out, so that the list is the start of the whole.
        if self.list.left_out > 0 || self.size + takes > MAX_LIST {
            self.list.left_out += 1;
        } else {
            self.size += takes;
            self.list.skills.push(skill);
        }
    }
}

/// The start of a text, at most `size` bytes and whole characters.
fn cut(text: &str, size: usize) -> &str {
    &text[..text.floor_char_boundary(size)]
}
