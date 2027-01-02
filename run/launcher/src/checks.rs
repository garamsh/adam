//! What is refused of a plugin's start before anything is touched. The sentences reach the core.

use std::collections::BTreeMap;

use adam_contract::core::v1beta1 as core;
use adam_contract::launcher::v1beta2::StartPlugin;
use adam_sluice::{Door, Secret, Value};
use zeroize::Zeroizing;

/// The most bytes of a model API's key. It fits in a pipe that nobody reads.
pub const MAX_KEY: usize = 4096;

/// The values of secrets and keys that the launcher was given, by name.
pub type Secrets = BTreeMap<String, Zeroizing<Vec<u8>>>;

/// Why something that the core asked for is not done.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct Refused(pub String);

fn refused<T>(reason: String) -> Result<T, Refused> {
    Err(Refused(reason))
}

fn lower_digit_dash(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether this can name a socket or a plugin.
#[must_use]
pub fn is_name(name: &str) -> bool {
    lower_digit_dash(name) && !name.starts_with('-')
}

/// Whether a plugin may have this name.
#[must_use]
pub fn is_plugin_name(name: &str) -> bool {
    is_name(name) && !["core", "launcher", "host"].contains(&name)
}

/// Whether this can name one start of a plugin.
#[must_use]
pub fn is_instance_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        // The launcher names what it keeps of a start after it, with these ends.
        && ![".start", ".sockets"].iter().any(|end| name.ends_with(end))
}

/// Proves what a start says by itself and against the plugins that run. `sockets` is how many came
/// with it, and `running` is what runs.
pub fn check_start(
    start: &StartPlugin,
    sockets: usize,
    secrets: &Secrets,
    running: &[&StartPlugin],
) -> Result<(), Refused> {
    let name = &start.plugin;
    if !is_plugin_name(name) {
        return refused(format!("{name:?} is not the name of a plugin"));
    }
    if !is_instance_name(&start.instance) {
        return refused(format!("{:?} does not name a start", start.instance));
    }
    if sockets != 2 {
        return refused(format!("a plugin gets two sockets, and {sockets} came"));
    }
    let brain = !start.key.is_empty();
    let mut boxes = start.r#box.iter().chain(&start.command_box);
    if brain && boxes.any(|b| !b.secrets.is_empty()) {
        return refused("a brain's box has no secret but the key of its model's API".to_owned());
    }
    if brain {
        let key = &start.key;
        let Some(value) = secrets.get(key) else {
            return refused(format!("the launcher was not given the key {key}"));
        };
        if value.is_empty() || value.len() > MAX_KEY {
            let bytes = value.len();
            return refused(format!(
                "the key {key} has {bytes} bytes, not 1 to {MAX_KEY}"
            ));
        }
    }
    if let Some(rules) = &start.command_box {
        if rules.folders.is_empty() {
            return refused(
                "the boxes of commands have no folder, and the first is where commands start"
                    .to_owned(),
            );
        }
        if !rules.sockets.is_empty() {
            return refused("the boxes of commands get no socket of the machine".to_owned());
        }
        if start.r#box.as_ref().is_some_and(|b| !b.folders.is_empty()) {
            return refused(
                "the box of the connection that opens boxes names no folder of its own".to_owned(),
            );
        }
    }
    if running.iter().any(|other| other.plugin == *name) {
        return refused(format!("{name} still runs"));
    }
    if start.command_box.is_some()
        && let Some(other) = running.iter().find(|other| other.command_box.is_some())
    {
        return refused(format!(
            "{} may open boxes already, and only one plugin may",
            other.plugin
        ));
    }
    check_key_names(start, running)
}

/// Refuses a brain's key that a box would use as a secret. It would be in two places.
fn check_key_names(start: &StartPlugin, running: &[&StartPlugin]) -> Result<(), Refused> {
    let all = || std::iter::once(start).chain(running.iter().copied());
    for brain in all().filter(|brain| !brain.key.is_empty()) {
        for other in all() {
            let mut secrets = [&other.r#box, &other.command_box]
                .into_iter()
                .flatten()
                .flat_map(|b| &b.secrets);
            if let Some(secret) = secrets.find(|secret| secret.name == brain.key) {
                return refused(format!(
                    "{} is the key of the brain {}, and so not a secret of {}",
                    secret.name, brain.plugin, other.plugin
                ));
            }
        }
    }
    Ok(())
}

/// Proves what a box says of the hosts that it may reach, and finds the values of its secrets.
pub fn new_door(name: &str, b: &core::Box, secrets: &Secrets) -> Result<Door, Refused> {
    for host in &b.private_hosts {
        if !b.hosts.contains(host) {
            return refused(format!(
                "the private host {host} is not among the hosts that the box may reach"
            ));
        }
        if host.contains('*') {
            return refused(format!("the private host {host} is not named in full"));
        }
    }
    Ok(Door {
        box_name: name.to_owned(),
        hosts: b.hosts.clone(),
        private_hosts: b.private_hosts.clone(),
        secrets: check_secrets(b, secrets)?,
    })
}

fn check_secrets(b: &core::Box, secrets: &Secrets) -> Result<Vec<Secret>, Refused> {
    let mut checked: Vec<&core::Secret> = Vec::new();
    let mut out = Vec::new();
    for s in &b.secrets {
        let name = &s.name;
        if !lower_digit_dash(name) {
            return refused(format!("{name:?} is not the name of a secret"));
        }
        let Some(value) = secrets.get(name) else {
            return refused(format!("the launcher was not given the secret {name}"));
        };
        if let Some(host) = s.hosts.iter().find(|host| !b.hosts.contains(host)) {
            return refused(format!(
                "the secret {name} is for {host}, which the box may not reach"
            ));
        }
        let placeholder = &s.placeholder;
        if !(16..=256).contains(&placeholder.len())
            || !placeholder.bytes().all(|b| b.is_ascii_graphic())
        {
            return refused(format!(
                "the placeholder of the secret {name} is not 16 to 256 visible ASCII characters"
            ));
        }
        for other in &checked {
            if other.placeholder.contains(placeholder.as_str())
                || placeholder.contains(other.placeholder.as_str())
            {
                return refused(format!(
                    "the placeholder of the secret {name} and that of {} hold each other",
                    other.name
                ));
            }
            if other.name == *name {
                return refused(format!("the secret {name} is there twice"));
            }
        }
        checked.push(s);
        // One without a host is put in nowhere, and the gateway need not know it.
        if !s.hosts.is_empty() {
            out.push(Secret {
                name: name.clone(),
                hosts: s.hosts.clone(),
                placeholder: placeholder.clone(),
                value: Value::new(value.to_vec()),
            });
        }
    }
    Ok(out)
}
