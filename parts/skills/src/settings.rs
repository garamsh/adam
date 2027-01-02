//! What the spec says for one source of skills.
//!
//! ```text
//! folder  a folder of the part's box that holds <id>/SKILL.md; needed
//! ```

use std::path::PathBuf;

use adam_sdk::given::{Part, Value};

use crate::source::{Folder, Source};

/// The settings of one source.
#[derive(Clone, Debug)]
pub struct Settings {
    pub(crate) source: Source,
}

/// Why the settings are none.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(String);

impl Settings {
    /// Reads the settings from what the part was started with. A setting that is none of them is
    /// refused.
    ///
    /// # Errors
    ///
    /// When a setting is missing or is not what it has to be.
    pub fn read(part: &Part) -> Result<Self, Invalid> {
        if let Some(name) = part.settings.keys().find(|name| *name != "folder") {
            return Err(Invalid(format!("there is no setting {name:?}")));
        }
        let folder = match part.settings.get("folder") {
            Some(Value::Text(folder)) => PathBuf::from(folder),
            _ => return Err(Invalid("the setting folder is missing".to_owned())),
        };
        if !folder.is_absolute() {
            return Err(Invalid(
                "the setting folder is not an absolute path".to_owned(),
            ));
        }
        Ok(Self {
            source: Source::Folder(Folder::new(folder)),
        })
    }
}
