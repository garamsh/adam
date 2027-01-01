//! What the core reads of the spec it keeps: the plugins to start, the routes and the kinds.

use std::collections::{BTreeMap, BTreeSet};

use adam_contract::body::v1alpha1::{Route, Seat, Spec, plugin};
use adam_contract::core::v1alpha1::{Box as Contents, Program};
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{
    CheckerSettings, ConnectionSettings, Reach, Role, StartInfo, start_info,
};
use prost::Message;

use super::RunError;
use crate::checkers;
use crate::devices::Connection;

/// One plugin as the spec wants it to run.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Wanted {
    pub name: String,
    pub role: Role,
    pub may_halt: bool,
    pub program: Option<Program>,
    pub contents: Option<Contents>,
    pub command_box: Option<Contents>,
    pub key: String,
    pub info: StartInfo,
    /// The host holds it, and the launcher knows nothing of it.
    pub held: bool,
    /// A brain that can read what the core does not deliver.
    pub reads_outside: bool,
}

/// What the spec says, as far as the core uses it.
pub(super) struct Read {
    /// Those that the launcher starts and those that the host holds.
    pub plugins: Vec<Wanted>,
    /// The connections that have a route, by name.
    pub routes: BTreeMap<String, Connection>,
    /// The streams of each connection that the spec trusts.
    pub trusted: BTreeMap<String, BTreeSet<String>>,
    /// The common kinds and those of the spec.
    pub kinds: Vec<Package>,
    /// The way of what the host says, if the spec has one.
    pub host: Option<HostRoute>,
    /// The checkers of the routes that have any, by the name of the connection.
    pub checkers: BTreeMap<String, checkers::Route>,
}

/// The route of what the host says.
pub(super) struct HostRoute {
    pub brain: String,
    /// The sources whose texts may be an instruction.
    pub trusted_sources: Vec<String>,
}

/// The brain that a route leads to, by its name or by its seat.
fn brain_of(route: &Route, seats: &[Seat]) -> String {
    if route.seat.is_empty() {
        return route.brain.clone();
    }
    let seat = seats.iter().find(|seat| seat.name == route.seat);
    seat.map(|seat| seat.brain.clone()).unwrap_or_default()
}

/// A connection on its route.
fn way(route: &Route, seats: &[Seat], away_limit_ms: u64, reach: Reach) -> Connection {
    Connection {
        brain: brain_of(route, seats),
        away_limit_ms,
        reach: (reach != Reach::Unspecified).then_some(reach),
    }
}

/// The checkers of a route, if it has any.
fn checkers_of(route: &Route) -> Option<(String, checkers::Route)> {
    let devices = route.device_checkers.iter().map(|own| {
        let checkers = own.checkers.iter().cloned().collect();
        (own.device.clone(), checkers)
    });
    let checkers = checkers::Route {
        all: route.checkers.iter().cloned().collect(),
        devices: devices.collect(),
    };
    (checkers != checkers::Route::default()).then(|| (route.connection.clone(), checkers))
}

/// Whether something in the box of a brain leads to what somebody else wrote. A host does not, when the
/// spec says that all of them are APIs of models alone.
fn leads_outside(contents: &Contents, model_only: bool) -> bool {
    !contents.folders.is_empty()
        || !contents.sockets.is_empty()
        || (!contents.hosts.is_empty() && !model_only)
}

/// Reads a serialized spec. No bytes are a spec with nothing in it.
pub(super) fn parse(bytes: &[u8]) -> Result<Read, RunError> {
    let spec = Spec::decode(bytes)?;
    let mut kinds = Package::common()?;
    let mut more_kinds = Vec::new();
    let mut packages = Vec::new();
    for package in &spec.kinds {
        packages.push(package.package.clone());
        let package = Package::parse(&package.package)?;
        more_kinds.push(package.version.clone());
        kinds.push(package);
    }
    // Part of what a connection starts with, so that a change of the kinds, or of their order alone, ends
    // every connection: the numbers of its devices lead to the kinds of the spec before.
    let settings = start_info::Role::Connection(ConnectionSettings { more_kinds });
    let mut routes = BTreeMap::new();
    let host = spec.routes.iter().find(|route| route.connection == "host");
    let host = host.map(|route| HostRoute {
        brain: brain_of(route, &spec.seats),
        trusted_sources: route.trusted_sources.clone(),
    });
    let checkers = spec.routes.iter().filter_map(checkers_of).collect();
    let mut trusted = BTreeMap::new();
    let internet_limited = spec.internet_limited;
    let mut wanted = Vec::new();
    for plugin in spec.plugins {
        let mut reads_outside = false;
        let (role, info, key, command_box) = match plugin.role {
            Some(plugin::Role::Brain(brain)) => {
                let contents = plugin.r#box.as_ref();
                reads_outside =
                    contents.is_some_and(|contents| leads_outside(contents, brain.model_only));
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
                    let (away_limit_ms, reach) = (connection.away_limit_ms, connection.reach());
                    routes.insert(
                        plugin.name.clone(),
                        way(route, &spec.seats, away_limit_ms, reach),
                    );
                }
                let streams = connection.trusted_streams.into_iter().collect();
                trusted.insert(plugin.name.clone(), streams);
                (
                    Role::Connection,
                    settings.clone(),
                    String::new(),
                    connection.command_box,
                )
            }
            Some(plugin::Role::Checker(_)) => {
                let settings = CheckerSettings {
                    more_kinds: packages.clone(),
                };
                let info = start_info::Role::Checker(settings);
                (Role::Checker, info, String::new(), None)
            }
            None => {
                crate::log::line(format_args!("`{}` has no role the core knows", plugin.name));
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
            held: false,
            reads_outside,
        });
    }
    for held in spec.host_connections {
        let route = spec
            .routes
            .iter()
            .find(|route| route.connection == held.name);
        if let Some(route) = route {
            let way = way(route, &spec.seats, held.away_limit_ms, held.reach());
            routes.insert(held.name.clone(), way);
        }
        let streams = held.trusted_streams.into_iter().collect();
        trusted.insert(held.name.clone(), streams);
        wanted.push(Wanted {
            name: held.name,
            role: Role::Connection,
            may_halt: false,
            program: None,
            contents: None,
            command_box: None,
            key: String::new(),
            info: StartInfo {
                role: Some(settings.clone()),
                ..StartInfo::default()
            },
            held: true,
            reads_outside: false,
        });
    }
    // Without a route, what the host says goes to the only brain.
    let mut brains = wanted.iter().filter(|wanted| wanted.role == Role::Brain);
    let host = host.or_else(|| match (brains.next(), brains.next()) {
        (Some(only), None) => Some(HostRoute {
            brain: only.name.clone(),
            trusted_sources: Vec::new(),
        }),
        _ => None,
    });
    Ok(Read {
        plugins: wanted,
        routes,
        trusted,
        kinds,
        host,
        checkers,
    })
}

#[cfg(test)]
mod tests {
    use adam_contract::body::v1alpha1::{Brain, HostConnection, Plugin};

    use super::*;

    fn brains(names: &[&str]) -> Vec<u8> {
        let plugins = names.iter().map(|name| Plugin {
            name: (*name).to_owned(),
            role: Some(plugin::Role::Brain(Brain::default())),
            ..Plugin::default()
        });
        Spec {
            plugins: plugins.collect(),
            ..Spec::default()
        }
        .encode_to_vec()
    }

    #[test]
    fn a_route_to_a_seat_leads_to_the_brain_that_has_it() {
        let to = |connection: &str, seat: &str| Route {
            connection: connection.to_owned(),
            seat: seat.to_owned(),
            ..Route::default()
        };
        let seat = |name: &str, brain: &str| Seat {
            name: name.to_owned(),
            brain: brain.to_owned(),
        };
        let spec = Spec {
            host_connections: vec![HostConnection {
                name: "call".to_owned(),
                ..HostConnection::default()
            }],
            seats: vec![seat("fast", "live"), seat("deep", "slow")],
            routes: vec![to("call", "fast"), to("host", "deep")],
            ..Spec::decode(brains(&["live", "slow"]).as_slice()).unwrap()
        };
        let read = parse(&spec.encode_to_vec()).unwrap();
        assert_eq!(read.routes["call"].brain, "live");
        assert_eq!(read.host.unwrap().brain, "slow");
    }

    #[test]
    fn without_a_route_what_the_host_says_goes_to_the_only_brain_and_is_not_trusted() {
        let only = parse(&brains(&["brain"])).unwrap().host.unwrap();
        assert_eq!(
            (only.brain.as_str(), only.trusted_sources.len()),
            ("brain", 0)
        );
        assert!(parse(&brains(&["brain", "other"])).unwrap().host.is_none());
    }
}
