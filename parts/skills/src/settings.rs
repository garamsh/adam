//! What the spec says for one source of skills. One of the two is given.
//!
//! ```text
//! folder  a folder of the part's box that holds <id>/SKILL.md
//! server  a tool server that answers list_skills and read_skill: {url, key, call_timeout_ms,
//!         retry_most_ms}, each as the settings of the same name of a connection to a tool server
//! ```

use std::path::PathBuf;

use adam_sdk::given::{Part, Value};

/// The settings of one source.
#[derive(Clone, Debug)]
pub struct Settings {
    pub(crate) source: From,
}

/// Where the spec says that the skills come from.
#[derive(Clone, Debug)]
pub(crate) enum From {
    Folder(PathBuf),
    Server(adam_tools::Settings),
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
        if let Some(name) = part
            .settings
            .keys()
            .find(|name| !matches!(name.as_str(), "folder" | "server"))
        {
            return Err(Invalid(format!("there is no setting {name:?}")));
        }
        let source = match (part.settings.get("folder"), part.settings.get("server")) {
            (Some(Value::Text(folder)), None) => {
                let folder = PathBuf::from(folder);
                if !folder.is_absolute() {
                    return Err(Invalid(
                        "the setting folder is not an absolute path".to_owned(),
                    ));
                }
                From::Folder(folder)
            }
            (None, Some(Value::Map(server))) => {
                // A server of skills has no tools whose effect the spec could say.
                if server.contains_key("only_reads") {
                    return Err(Invalid("there is no setting server.only_reads".to_owned()));
                }
                let part = Part {
                    settings: server.clone(),
                    ..part.clone()
                };
                let server = adam_tools::Settings::read(&part)
                    .map_err(|error| Invalid(format!("server: {error}")))?;
                From::Server(server)
            }
            _ => {
                return Err(Invalid(
                    "the spec says one of folder, a path, and server, an object".to_owned(),
                ));
            }
        };
        Ok(Self { source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(settings: &[(&str, Value)]) -> Result<Settings, Invalid> {
        Settings::read(&Part {
            settings: settings
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            ..Part::default()
        })
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn server(more: &[(&str, Value)]) -> Value {
        let url = ("url".to_owned(), text("https://skills.test/mcp"));
        let more = more
            .iter()
            .map(|(name, value)| ((*name).to_owned(), value.clone()));
        Value::Map(std::iter::once(url).chain(more).collect())
    }

    #[test]
    fn the_spec_says_one_source() {
        let folder = ("folder", text("/skills"));
        let from_server = ("server", server(&[]));
        assert!(read(std::slice::from_ref(&folder)).is_ok());
        assert!(read(std::slice::from_ref(&from_server)).is_ok());
        assert!(read(&[folder, from_server]).is_err());
        assert!(read(&[]).is_err());
    }

    #[test]
    fn a_server_takes_the_settings_of_a_connection_but_names_no_tools() {
        let wait = [("retry_most_ms", Value::Number(2000.0))];
        assert!(read(&[("server", server(&wait))]).is_ok());
        for more in [
            ("only_reads", Value::List(Vec::new())),
            ("token", text("x")),
        ] {
            assert!(read(&[("server", server(&[more]))]).is_err());
        }
    }
}
