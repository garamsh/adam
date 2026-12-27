//! What the core reads of the spec it keeps, in `<body folder>/core/spec`: the plugins to start.

use std::io;
use std::path::Path;

use adam_contract::body::v1alpha1::{Spec, plugin};
use adam_contract::core::v1alpha1::{Box as Contents, Program};
use adam_contract::plugin::v1alpha1::{ConnectionSettings, Role, StartInfo, start_info};
use prost::Message;

use super::RunError;

/// One plugin as the spec wants it to run.
#[derive(Clone, Debug)]
pub(super) struct Wanted {
    pub name: String,
    pub role: Role,
    pub may_halt: bool,
    pub program: Option<Program>,
    pub contents: Option<Contents>,
    pub command_box: Option<Contents>,
    pub key: String,
    pub info: StartInfo,
}

/// The plugins of the spec, none while there is no spec.
pub(super) fn read(folder: &Path) -> Result<Vec<Wanted>, RunError> {
    let bytes = match std::fs::read(folder.join("spec")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let spec = Spec::decode(bytes.as_slice())?;
    let internet_limited = spec.internet_limited;
    let mut wanted = Vec::new();
    for plugin in spec.plugins {
        let (role, info, key, command_box) = match plugin.role {
            Some(plugin::Role::Brain(brain)) => {
                let mut settings = brain.settings.unwrap_or_default();
                settings.internet_limited = internet_limited;
                let info = start_info::Role::Brain(settings);
                (Role::Brain, info, brain.key, None)
            }
            Some(plugin::Role::Connection(connection)) => {
                let info = start_info::Role::Connection(ConnectionSettings::default());
                (
                    Role::Connection,
                    info,
                    String::new(),
                    connection.command_box,
                )
            }
            _ => {
                eprintln!("`{}` has no role the core knows", plugin.name);
                continue;
            }
        };
        let secrets = plugin.r#box.as_ref().map(|held| held.secrets.clone());
        wanted.push(Wanted {
            info: StartInfo {
                plugin: plugin.name.clone(),
                settings: plugin.settings,
                endpoints: Vec::new(),
                secrets: secrets.unwrap_or_default(),
                role: Some(info),
            },
            name: plugin.name,
            role,
            may_halt: plugin.may_halt,
            program: plugin.program,
            contents: plugin.r#box,
            command_box,
            key,
        });
    }
    Ok(wanted)
}
