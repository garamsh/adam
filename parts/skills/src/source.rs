//! Where skills come from. What the device says and answers does not depend on it.

mod folder;

use adam_kinds::skills::{ReadEnd, ReadFailureReason, SkillList};

pub(crate) use folder::Folder;

/// Why a skill has no text.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) reason: ReadFailureReason,
    pub(crate) message: String,
}

#[derive(Clone, Debug)]
pub(crate) enum Source {
    Folder(Folder),
}

impl Source {
    /// What the source is, to show.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Folder(_) => "folder",
        }
    }

    /// The list as it is now, or why nothing of it could be read.
    pub(crate) async fn list(&self) -> Result<SkillList, String> {
        let Self::Folder(folder) = self.clone();
        // A folder of a network can take long to answer.
        tokio::task::spawn_blocking(move || folder.list())
            .await
            .unwrap_or_else(|_| Err("the folder could not be read".to_owned()))
    }

    pub(crate) async fn read(&self, id: String) -> Result<ReadEnd, Failed> {
        let Self::Folder(folder) = self.clone();
        tokio::task::spawn_blocking(move || folder.read(&id))
            .await
            .unwrap_or_else(|_| {
                Err(Failed {
                    reason: ReadFailureReason::Unread,
                    message: "the folder could not be read".to_owned(),
                })
            })
    }
}
