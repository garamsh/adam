//! What the core reads of the spec it keeps, in `<body folder>/core/spec`: the plugins to start, the
//! routes and the kinds.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use adam_contract::body::v1alpha1::{Spec, plugin};
use adam_contract::core::v1alpha1::{Box as Contents, Program};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{ConnectionSettings, Reach, Role, StartInfo, start_info};
use prost::Message;

use super::RunError;
use crate::devices::Connection;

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

/// What the spec says, as far as the core uses it.
pub(super) struct Read {
    pub plugins: Vec<Wanted>,
    /// The connections that have a route, by name.
    pub routes: BTreeMap<String, Connection>,
    /// The common kinds and those of the spec.
    pub kinds: Vec<Package>,
}

/// Reads the spec. Without one there are no plugins.
pub(super) fn read(folder: &Path) -> Result<Read, RunError> {
    let bytes = match std::fs::read(folder.join("spec")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.into()),
    };
    // No bytes are a spec with nothing in it.
    let spec = Spec::decode(bytes.as_slice())?;
    let mut kinds = Package::common()?;
    let mut more_kinds = Vec::new();
    for package in &spec.kinds {
        let package = Package::parse(&package.package)?;
        more_kinds.push(package.version.clone());
        kinds.push(package);
    }
    let mut routes = BTreeMap::new();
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
                let route = spec
                    .routes
                    .iter()
                    .find(|route| route.connection == plugin.name);
                if let Some(route) = route {
                    let said = connection.reach();
                    let held = Connection {
                        brain: route.brain.clone(),
                        away_limit_ms: connection.away_limit_ms,
                        reach: (said != Reach::Unspecified).then_some(said),
                    };
                    routes.insert(plugin.name.clone(), held);
                }
                let info = start_info::Role::Connection(ConnectionSettings {
                    more_kinds: more_kinds.clone(),
                });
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
    Ok(Read {
        plugins: wanted,
        routes,
        kinds,
    })
}
