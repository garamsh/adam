//! What the core refuses in a spec before it takes it. Every field that is wrong is named.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use adam_contract::DESCRIPTORS;
use adam_contract::body::v1alpha1::{Plugin, Route, Spec, plugin::Role};
use adam_contract::core::v1alpha1::Box as Contents;
use adam_contract::kind::Package;
use adam_contract::plugin::v1alpha1::{BrainSettings, Reach};
use adam_contract::unknown::unknown_parts;
use prost::Message;
use prost_reflect::DescriptorPool;

/// Whether the spec holds for the body in `body`. The error names what does not.
pub(super) fn check(bytes: &[u8], body: &Path) -> Result<(), String> {
    let pool = DescriptorPool::decode(DESCRIPTORS).map_err(|error| error.to_string())?;
    let form = pool
        .get_message_by_name("adam.body.v1alpha1.Spec")
        .ok_or("the contract has no Spec")?;
    let mut wrong = unknown_parts(&form, bytes).map_err(|error| error.to_string())?;
    for field in &mut wrong {
        field.push_str(" is not known");
    }
    let spec = Spec::decode(bytes).map_err(|error| error.to_string())?;
    if let Some(many) = too_many(&spec) {
        return Err(many);
    }
    let mut look = Look { body, wrong };
    look.spec(&spec);
    if look.wrong.is_empty() {
        Ok(())
    } else {
        Err(told(&look.wrong))
    }
}

/// Most bytes of what is wrong in a refusal; a longer one does not reach every caller.
const MAX_TOLD: usize = 4 << 10;

/// What is wrong, as much as fits, and how much more there is.
fn told(wrong: &[String]) -> String {
    let mut told = String::new();
    for (at, one) in wrong.iter().enumerate() {
        if told.len() + one.len() > MAX_TOLD {
            return format!("{told}and {} more", wrong.len() - at);
        }
        told.push_str(one);
        if at + 1 < wrong.len() {
            told.push_str("; ");
        }
    }
    told
}

/// Most plugins and connections of the host in a spec, routes (one for each of them and one for what
/// the host says), seats, kinds of its own, and secrets of one box.
const MAX_PLUGINS: usize = 64;
const MAX_ROUTES: usize = MAX_PLUGINS + 1;
const MAX_SEATS: usize = 64;
const MAX_KINDS: usize = 64;
const MAX_SECRETS: usize = 64;
/// Most devices of a route with checkers of their own, and checkers of one device.
const MAX_DEVICES: usize = 64;
const MAX_CHECKERS: usize = 8;

/// The field that has more than a spec may have. It is looked at before all else, which takes
/// longer the more there is.
fn too_many(spec: &Spec) -> Option<String> {
    let boxes = spec.plugins.iter().flat_map(|plugin| {
        let commands = match &plugin.role {
            Some(Role::Connection(connection)) => connection.command_box.as_ref(),
            _ => None,
        };
        plugin.r#box.iter().chain(commands)
    });
    let own = spec.routes.iter().map(|route| route.device_checkers.len());
    let secrets = boxes.map(|contents| contents.secrets.len()).max();
    [
        (
            "plugins and host_connections",
            spec.plugins.len() + spec.host_connections.len(),
            MAX_PLUGINS,
        ),
        ("routes", spec.routes.len(), MAX_ROUTES),
        ("seats", spec.seats.len(), MAX_SEATS),
        ("kinds", spec.kinds.len(), MAX_KINDS),
        ("the secrets of a box", secrets.unwrap_or(0), MAX_SECRETS),
        (
            "the device_checkers of a route",
            own.max().unwrap_or(0),
            MAX_DEVICES,
        ),
    ]
    .into_iter()
    .find(|(_, has, most)| has > most)
    .map(|(field, _, most)| format!("{field}: more than {most}"))
}

/// What a plugin or a connection of the host is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Brain,
    Connection,
    Checker,
}

struct Look<'a> {
    body: &'a Path,
    wrong: Vec<String>,
}

fn is_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Look<'_> {
    fn must(&mut self, holds: bool, field: &str, problem: &str) {
        if !holds {
            self.wrong.push(format!("{field} {problem}"));
        }
    }

    fn spec(&mut self, spec: &Spec) {
        self.must(is_name(&spec.name), "name", "is not a name");
        self.must(
            spec.memory.is_none(),
            "memory",
            "belongs to a later version",
        );
        self.kinds(spec);
        let mut roles = BTreeMap::new();
        for (at, plugin) in spec.plugins.iter().enumerate() {
            let field = format!("plugins[{at}]");
            self.plugin(plugin, &field, spec);
            let part = match plugin.role {
                Some(Role::Brain(_)) => Part::Brain,
                Some(Role::Checker(_)) => Part::Checker,
                Some(Role::Connection(_)) | None => Part::Connection,
            };
            let new = roles.insert(plugin.name.as_str(), part).is_none();
            self.must(new, &format!("{field}.name"), "is there twice");
        }
        for (at, held) in spec.host_connections.iter().enumerate() {
            let field = format!("host_connections[{at}]");
            self.name(&held.name, &field);
            self.trusted_streams(&held.trusted_streams, &field);
            let says = held.reach() != Reach::Unspecified;
            self.must(says, &format!("{field}.reach"), "is not said");
            let new = roles.insert(held.name.as_str(), Part::Connection).is_none();
            self.must(new, &format!("{field}.name"), "is there twice");
        }
        let mut seats = BTreeSet::new();
        for (at, seat) in spec.seats.iter().enumerate() {
            let field = format!("seats[{at}]");
            self.must(
                is_name(&seat.name),
                &format!("{field}.name"),
                "is not a name",
            );
            let new = seats.insert(seat.name.as_str());
            self.must(new, &format!("{field}.name"), "is there twice");
            let known = roles.get(seat.brain.as_str()) == Some(&Part::Brain);
            self.must(known, &format!("{field}.brain"), "is no brain");
        }
        let mut routed = BTreeSet::new();
        for (at, route) in spec.routes.iter().enumerate() {
            let field = format!("routes[{at}]");
            let from = route.connection.as_str();
            let known = from == "host" || roles.get(from) == Some(&Part::Connection);
            self.must(known, &format!("{field}.connection"), "is no connection");
            if route.seat.is_empty() {
                let known = roles.get(route.brain.as_str()) == Some(&Part::Brain);
                self.must(known, &format!("{field}.brain"), "is no brain");
            } else {
                let known = seats.contains(route.seat.as_str());
                self.must(known, &format!("{field}.seat"), "is no seat");
                self.must(
                    route.brain.is_empty(),
                    &format!("{field}.brain"),
                    "is named beside a seat",
                );
            }
            self.must(routed.insert(from), &field, "is a second route");
            let is_checker = |name: &str| roles.get(name) == Some(&Part::Checker);
            self.checkers(route, &field, is_checker);
            self.must(
                !route.approval,
                &format!("{field}.approval"),
                "belongs to a later version",
            );
        }
        self.checkers_stand(spec);
        let mut opens_boxes = false;
        for (at, plugin) in spec.plugins.iter().enumerate() {
            let Some(Role::Connection(connection)) = &plugin.role else {
                continue;
            };
            let has = routed.contains(plugin.name.as_str());
            self.must(has, &format!("plugins[{at}]"), "has no route");
            if connection.command_box.is_some() {
                let field = format!("plugins[{at}].connection.command_box");
                self.must(!opens_boxes, &field, "is a second one");
                opens_boxes = true;
            }
        }
        for (at, held) in spec.host_connections.iter().enumerate() {
            let has = routed.contains(held.name.as_str());
            self.must(has, &format!("host_connections[{at}]"), "has no route");
        }
    }

    /// The checkers of a route and of its single devices.
    fn checkers(&mut self, route: &Route, field: &str, is_checker: impl Fn(&str) -> bool) {
        let named = |checkers: &[String]| checkers.iter().all(|name| is_checker(name));
        let once =
            |checkers: &[String]| checkers.iter().collect::<BTreeSet<_>>().len() == checkers.len();
        let of_route = format!("{field}.checkers");
        self.must(named(&route.checkers), &of_route, "names no checker");
        self.must(once(&route.checkers), &of_route, "names one twice");
        self.must(
            route.checkers.len() <= MAX_CHECKERS,
            &of_route,
            "are too many",
        );
        let mut devices = BTreeSet::new();
        for (at, own) in route.device_checkers.iter().enumerate() {
            let field = format!("{field}.device_checkers[{at}]");
            let device = own.device.strip_prefix(route.connection.as_str());
            let device = device.and_then(|rest| rest.strip_prefix('.'));
            self.must(
                device.is_some_and(|name| !name.is_empty()),
                &format!("{field}.device"),
                "is no device of the connection",
            );
            let new = devices.insert(own.device.as_str());
            self.must(new, &format!("{field}.device"), "is there twice");
            let field = format!("{field}.checkers");
            self.must(!own.checkers.is_empty(), &field, "are missing");
            self.must(named(&own.checkers), &field, "names no checker");
            self.must(once(&own.checkers), &field, "names one twice");
            self.must(
                route.checkers.len() + own.checkers.len() <= MAX_CHECKERS,
                &field,
                "are too many",
            );
        }
    }

    /// A checker that stands on no route checks nothing, and whoever wrote the spec thinks it does.
    fn checkers_stand(&mut self, spec: &Spec) {
        let standing: BTreeSet<&String> = spec
            .routes
            .iter()
            .flat_map(|route| {
                let own = route.device_checkers.iter().flat_map(|own| &own.checkers);
                route.checkers.iter().chain(own)
            })
            .collect();
        for (at, plugin) in spec.plugins.iter().enumerate() {
            if matches!(plugin.role, Some(Role::Checker(_))) {
                let stands = standing.contains(&plugin.name);
                self.must(stands, &format!("plugins[{at}]"), "stands on no route");
            }
        }
    }

    /// A kind of the spec is a package that holds, and no name is there twice.
    fn kinds(&mut self, spec: &Spec) {
        let mut names: BTreeSet<String> = Package::common()
            .unwrap_or_default()
            .into_iter()
            .map(|package| package.version.name)
            .collect();
        for (at, kind) in spec.kinds.iter().enumerate() {
            let field = format!("kinds[{at}]");
            match Package::parse(&kind.package) {
                Ok(package) => {
                    let new = names.insert(package.version.name);
                    self.must(new, &field, "is there already");
                }
                Err(error) => self.wrong.push(format!("{field}: {error}")),
            }
        }
    }

    fn name(&mut self, name: &str, field: &str) {
        let reserved = ["host", "core", "launcher"].contains(&name);
        self.must(
            is_name(name) && !reserved,
            &format!("{field}.name"),
            "is not a name for a plugin",
        );
    }

    fn trusted_streams(&mut self, streams: &[String], field: &str) {
        for (at, stream) in streams.iter().enumerate() {
            // The kinds are known only when a unit registers, so the name of the stream decides.
            let is_output = stream.rsplit('/').next() == Some("output");
            self.must(
                !is_output,
                &format!("{field}.trusted_streams[{at}]"),
                "is the output of a command",
            );
        }
    }

    fn plugin(&mut self, plugin: &Plugin, field: &str, spec: &Spec) {
        self.name(&plugin.name, field);
        let program = plugin.program.clone().unwrap_or_default();
        self.must(
            Path::new(&program.path).is_absolute(),
            &format!("{field}.program.path"),
            "is not an absolute path",
        );
        // Empty in a cluster, where the image is named by digest (box.proto).
        self.must(
            matches!(program.digest.len(), 0 | 32),
            &format!("{field}.program.digest"),
            "is not a SHA-256",
        );
        let contents = plugin.r#box.clone().unwrap_or_default();
        self.contents(&contents, &format!("{field}.box"));
        match &plugin.role {
            None => self.wrong.push(format!("{field}.role is missing")),
            Some(Role::Checker(_)) => {}
            Some(Role::Brain(brain)) => {
                self.must(
                    contents.secrets.is_empty(),
                    &format!("{field}.box.secrets"),
                    "is not for a brain",
                );
                self.must(
                    !brain.acts_alone,
                    &format!("{field}.brain.acts_alone"),
                    "belongs to a later version",
                );
                let settings = brain.settings.clone().unwrap_or_default();
                self.settings(&settings, &format!("{field}.brain.settings"));
            }
            Some(Role::Connection(connection)) => {
                self.must(
                    connection.contained.is_empty(),
                    &format!("{field}.connection.contained"),
                    "belongs to a later version",
                );
                self.trusted_streams(&connection.trusted_streams, &format!("{field}.connection"));
                if let Some(commands) = &connection.command_box {
                    let field = format!("{field}.connection.command_box");
                    self.contents(commands, &field);
                    self.must(
                        commands.sockets.is_empty(),
                        &format!("{field}.sockets"),
                        "is not for a command",
                    );
                    self.must(
                        contents.folders.is_empty(),
                        &format!("{field}.folders"),
                        "is given, so `box` names none",
                    );
                }
            }
        }
        let key = match &plugin.role {
            Some(Role::Brain(brain)) => brain.key.as_str(),
            _ => "",
        };
        let is_secret = || {
            spec.plugins.iter().any(|other| {
                let commands = match &other.role {
                    Some(Role::Connection(connection)) => connection.command_box.as_ref(),
                    _ => None,
                };
                other
                    .r#box
                    .iter()
                    .chain(commands)
                    .flat_map(|contents| &contents.secrets)
                    .any(|secret| secret.name == key)
            })
        };
        self.must(
            key.is_empty() || !is_secret(),
            &format!("{field}.brain.key"),
            "is the name of a secret",
        );
    }

    fn settings(&mut self, settings: &BrainSettings, field: &str) {
        self.must(
            !settings.internet_limited,
            &format!("{field}.internet_limited"),
            "is set by the core",
        );
        let limits = settings.limits.unwrap_or_default();
        for (at, model) in settings.models.iter().enumerate() {
            self.must(
                limits.max_cost_microusd == 0 || model.price.is_some(),
                &format!("{field}.models[{at}].price"),
                "is needed for the limit of the cost",
            );
            let holds = !model.provider.is_empty()
                && !model.name.is_empty()
                && model.max_answer_tokens > 0
                && model.max_answer_tokens < model.window_tokens;
            self.must(
                holds,
                &format!("{field}.models[{at}]"),
                "needs a provider, a name, a window and a shorter longest answer",
            );
        }
    }

    fn contents(&mut self, contents: &Contents, field: &str) {
        for (at, folder) in contents.folders.iter().enumerate() {
            let field = format!("{field}.folders[{at}]");
            self.place(&folder.source, true, &format!("{field}.source"));
            self.must(
                Path::new(&folder.target).is_absolute(),
                &format!("{field}.target"),
                "is not an absolute path",
            );
        }
        for (at, socket) in contents.sockets.iter().enumerate() {
            let field = format!("{field}.sockets[{at}]");
            self.place(&socket.source, false, &format!("{field}.source"));
            let reserved = ["gateway", "boxes"].contains(&socket.name.as_str());
            self.must(!reserved, &format!("{field}.name"), "is the launcher's");
        }
        for (at, host) in contents.hosts.iter().enumerate() {
            let port = host.rsplit_once(':').map(|(_, port)| port.parse::<u16>());
            self.must(
                matches!(port, Some(Ok(_))),
                &format!("{field}.hosts[{at}]"),
                "is not `<host>:<port>`",
            );
        }
        let hosts: BTreeSet<&str> = contents.hosts.iter().map(String::as_str).collect();
        for (at, host) in contents.private_hosts.iter().enumerate() {
            self.must(
                hosts.contains(host.as_str()) && !host.contains('*'),
                &format!("{field}.private_hosts[{at}]"),
                "is not one of the hosts, named in full",
            );
        }
        for (at, secret) in contents.secrets.iter().enumerate() {
            let field = format!("{field}.secrets[{at}]");
            self.must(
                is_name(&secret.name),
                &format!("{field}.name"),
                "is not a name",
            );
            self.must(
                secret
                    .hosts
                    .iter()
                    .all(|host| hosts.contains(host.as_str())),
                &format!("{field}.hosts"),
                "has one that the box may not reach",
            );
            let holder =
                contents.secrets.iter().enumerate().any(|(other, held)| {
                    other != at && held.placeholder.contains(&secret.placeholder)
                });
            let long = (16..=256).contains(&secret.placeholder.len());
            let visible = secret.placeholder.bytes().all(|b| b.is_ascii_graphic());
            self.must(
                long && visible && !holder,
                &format!("{field}.placeholder"),
                "is not one",
            );
        }
    }

    fn place(&mut self, source: &str, may_be_empty: bool, field: &str) {
        if source.is_empty() && may_be_empty {
            return;
        }
        let path = Path::new(source);
        self.must(path.is_absolute(), field, "is not an absolute path");
        // What is not there yet is taken as written; the launcher resolves it again at each start.
        let path = path.canonicalize().unwrap_or_else(|_| path.to_owned());
        let all = self.body.parent().unwrap_or(self.body);
        self.must(
            !path.starts_with(all) && !all.starts_with(&path),
            field,
            "holds the body's folder or is in it",
        );
    }
}
