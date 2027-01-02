//! The environment of a box starts empty: nothing of the launcher's own is passed on. The table is in
//! `docs/architecture/plugins.md`, "What a process is started with".

use std::collections::BTreeMap;

use adam_box::{HOME_TARGET, PROXY_ADDRESS};
use adam_contract::core::v1beta1 as core;

/// Where a box of commands has the CA of its gateway.
pub const CA_TARGET: &str = "/run/adam/ca.pem";

const PATH: &str = "/usr/local/bin:/usr/bin:/bin";
const NOT_PROXIED: &str = "localhost,127.0.0.1,::1";

/// What of a box's description its environment follows from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Reach<'a> {
    /// Whether the box names hosts that it may reach.
    pub hosts: bool,
    /// The secrets it uses.
    pub secrets: &'a [Secret<'a>],
}

/// A secret as a box knows it: never its value.
#[derive(Clone, Copy, Debug)]
pub struct Secret<'a> {
    /// Its name in the spec.
    pub name: &'a str,
    /// What stands for it in the box.
    pub placeholder: &'a str,
    /// Whether the gateway puts it into requests to some host.
    pub sent: bool,
}

impl Reach<'_> {
    /// Whether the box gets the CA of its gateway, which is made for the hosts of its secrets.
    #[must_use]
    pub fn needs_ca(&self) -> bool {
        self.secrets.iter().any(|secret| secret.sent)
    }
}

/// A variable of a command that cannot be one.
#[derive(Debug, thiserror::Error)]
#[error("{0:?} is not a variable")]
pub struct EnvironmentError(String);

/// The environment of a plugin, whose box has the CA of its gateway at `ca`.
#[must_use]
pub fn plugin(reach: Reach<'_>, ca: &str) -> Vec<String> {
    let mut e = base("/tmp");
    trust(&mut e, reach, ca);
    entries(e)
}

/// The environment of the plugin of a box, whose gateway's CA is at `ca`.
#[must_use]
pub fn box_environment(b: &core::Box, ca: &str) -> Vec<String> {
    let secrets: Vec<Secret<'_>> = b
        .secrets
        .iter()
        .map(|s| Secret {
            name: &s.name,
            placeholder: &s.placeholder,
            sent: !s.hosts.is_empty(),
        })
        .collect();
    let reach = Reach {
        hosts: !b.hosts.is_empty(),
        secrets: &secrets,
    };
    plugin(reach, ca)
}

/// Whether a box gets the CA of its gateway.
#[must_use]
pub fn box_needs_ca(b: &core::Box) -> bool {
    b.secrets.iter().any(|secret| !secret.hosts.is_empty())
}

/// The environment of a command, with the variables `own` that it was asked with.
pub fn command(
    reach: Reach<'_>,
    own: &BTreeMap<String, String>,
) -> Result<Vec<String>, EnvironmentError> {
    let mut e = base(HOME_TARGET);
    set(&mut e, "SHELL", "/bin/sh");
    set(&mut e, "TERM", "dumb");
    if reach.hosts {
        let proxy = format!("http://{PROXY_ADDRESS}");
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"] {
            set(&mut e, name, &proxy);
            set(&mut e, &name.to_lowercase(), &proxy);
        }
        set(&mut e, "NO_PROXY", NOT_PROXIED);
        set(&mut e, "no_proxy", NOT_PROXIED);
    }
    trust(&mut e, reach, CA_TARGET);
    for secret in reach.secrets {
        let name = secret.name.replace('-', "_").to_uppercase();
        set(&mut e, &format!("ADAM_SECRET_{name}"), secret.placeholder);
    }
    for (name, value) in own {
        if name.is_empty() || name.contains(['=', '\0']) || value.contains('\0') {
            return Err(EnvironmentError(name.clone()));
        }
        set(&mut e, name, value);
    }
    Ok(entries(e))
}

fn base(home: &str) -> BTreeMap<String, String> {
    let mut e = BTreeMap::new();
    for (name, value) in [
        ("PATH", PATH),
        ("HOME", home),
        ("USER", "agent"),
        ("LOGNAME", "agent"),
        ("LANG", "C.UTF-8"),
        ("TMPDIR", "/tmp"),
    ] {
        set(&mut e, name, value);
    }
    e
}

fn set(e: &mut BTreeMap<String, String>, name: &str, value: &str) {
    e.insert(name.to_owned(), value.to_owned());
}

fn trust(e: &mut BTreeMap<String, String>, reach: Reach<'_>, ca: &str) {
    if !reach.needs_ca() {
        return;
    }
    for name in [
        "SSL_CERT_FILE",
        "REQUESTS_CA_BUNDLE",
        "CURL_CA_BUNDLE",
        "GIT_SSL_CAINFO",
        "NODE_EXTRA_CA_CERTS",
    ] {
        set(e, name, ca);
    }
}

fn entries(e: BTreeMap<String, String>) -> Vec<String> {
    e.into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect()
}
