//! What the body's spec says for the plugin, all of it texts:
//!
//! - `url`, `namespace`, `sandbox`: the node API and the computer on it, needed.
//! - `secret`: the name of the box's secret that holds the token, which is for the host and port of
//!   `url`. Or `token_file`: a file with a
//!   token, for where no gateway puts one in. Exactly one of the two.
//! - `ca_file`: the authority of the node API's certificate, in place of the machine's. Where the
//!   gateway puts the token in, it is the gateway that needs it.
//! - `folder`: where commands start, in place of where an `exec` starts, and the folder that `files`
//!   stays in.
//! - `state`: where the memory of past actions is, `.adam` in the folder unless it is said.

use std::io;
use std::path::PathBuf;

use adam_sdk::given::{Part, Value};

use crate::api::Endpoint;
use crate::computer::Settings;

const NAMES: [&str; 8] = [
    "url",
    "namespace",
    "sandbox",
    "secret",
    "token_file",
    "ca_file",
    "folder",
    "state",
];

/// Why the settings name no computer.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// A setting that the plugin needs is not there.
    #[error("the setting `{0}` is needed")]
    Missing(&'static str),
    /// A setting that the plugin does not know.
    #[error("there is no setting `{0}`")]
    Unknown(String),
    /// A setting that is not a text.
    #[error("the setting `{0}` is not a text")]
    NotText(String),
    /// Not exactly one of `secret` and `token_file`.
    #[error("one of the settings `secret` and `token_file` is needed, not both")]
    Token,
    /// `secret` names no secret of the plugin's box.
    #[error("the box has no secret `{0}`")]
    Secret(String),
    /// `secret` names a secret that is not for the host and port of `url`.
    #[error("the secret `{0}` is not for {1}")]
    Host(String, String),
    /// `secret` where no gateway puts the token in its place.
    #[error("the setting `secret` needs a gateway, and the box has none")]
    Gateway,
    /// A token that would cross a network in the clear.
    #[error("a `token_file` goes only to an `https` url, or to this machine")]
    Open,
    /// A file that a setting names cannot be read.
    #[error("the file of the setting `{0}` cannot be read: {1}")]
    File(&'static str, io::Error),
}

/// Whether a token sent to `url` is seen by no one on the way: over TLS, or not leaving the machine.
/// An address that is none is refused by who uses it.
fn private(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return true;
    };
    let host = url.host_str().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    url.scheme() != "http"
        || host == "localhost"
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_loopback())
}

/// The host and port of `url`, as the hosts of a secret name them.
fn host_of(url: &str) -> Option<String> {
    let url = reqwest::Url::parse(url).ok()?;
    let port = url.port_or_known_default()?;
    Some(format!("{}:{port}", url.host_str()?))
}

/// The computer the spec names.
pub(super) fn read(part: &Part) -> Result<Settings, SettingsError> {
    let mut texts = std::collections::HashMap::new();
    for (name, value) in &part.settings {
        let name = NAMES
            .iter()
            .find(|known| *known == name)
            .ok_or_else(|| SettingsError::Unknown(name.clone()))?;
        match value {
            Value::Text(text) => texts.insert(*name, text.clone()),
            _ => return Err(SettingsError::NotText((*name).to_owned())),
        };
    }
    let mut take = |name: &'static str| texts.remove(name);
    let url = take("url").ok_or(SettingsError::Missing("url"))?;
    let namespace = take("namespace").ok_or(SettingsError::Missing("namespace"))?;
    let name = take("sandbox").ok_or(SettingsError::Missing("sandbox"))?;
    let gateway = part.endpoints.get("gateway").map(PathBuf::from);
    let file = take("token_file");
    let mut gateway_puts_token = false;
    let token = match (take("secret"), file.as_ref()) {
        // The placeholder is not secret: sluice puts the token in its place.
        // Without a gateway nothing puts it in.
        (Some(_), None) if gateway.is_none() => return Err(SettingsError::Gateway),
        (Some(secret), None) => {
            let found = part.secrets.iter().find(|known| known.name == secret);
            let Some(found) = found else {
                return Err(SettingsError::Secret(secret));
            };
            // An address that is none is refused by who uses it.
            if let Some(host) = host_of(&url).filter(|host| !found.hosts.contains(host)) {
                return Err(SettingsError::Host(secret, host));
            }
            gateway_puts_token = true;
            found.placeholder.clone()
        }
        (None, Some(file)) => std::fs::read_to_string(file)
            .map_err(|error| SettingsError::File("token_file", error))?
            .trim()
            .to_owned(),
        _ => return Err(SettingsError::Token),
    };
    if file.is_some() && gateway.is_none() && !private(&url) {
        return Err(SettingsError::Open);
    }
    let ca_pem = take("ca_file")
        .map(std::fs::read)
        .transpose()
        .map_err(|error| SettingsError::File("ca_file", error))?;
    Ok(Settings {
        endpoint: Endpoint {
            url,
            namespace,
            name,
            token,
            ca_pem,
            token_file: file.map(PathBuf::from),
            gateway,
            gateway_puts_token,
        },
        folder: take("folder"),
        state: take("state"),
    })
}

#[cfg(test)]
mod tests {
    use adam_sdk::given::Secret;

    use super::*;

    fn part(settings: &[(&str, &str)]) -> Part {
        let settings = settings
            .iter()
            .map(|(name, text)| ((*name).to_owned(), Value::Text((*text).to_owned())));
        let mut part = Part {
            name: "mica".to_owned(),
            settings: settings.collect(),
            ..Part::default()
        };
        part.endpoints
            .insert("gateway".to_owned(), "/run/gateway.sock".to_owned());
        part.secrets = vec![Secret {
            name: "node".to_owned(),
            hosts: vec!["node:7443".to_owned()],
            placeholder: "placeholder-of-the-node".to_owned(),
        }];
        part
    }

    const COMPUTER: [(&str, &str); 3] = [
        ("url", "https://node:7443"),
        ("namespace", "team"),
        ("sandbox", "computer"),
    ];

    fn with(more: &[(&'static str, &'static str)]) -> Result<Settings, SettingsError> {
        read(&part(&[&COMPUTER[..], more].concat()))
    }

    #[test]
    fn a_token_file_is_not_sent_over_an_address_anyone_can_read() {
        let file = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        let mut part = part(&[
            ("url", "http://node:7443"),
            ("namespace", "n"),
            ("sandbox", "s"),
            ("token_file", &file),
        ]);
        part.endpoints.clear();

        assert!(matches!(read(&part), Err(SettingsError::Open)));
    }

    #[test]
    fn what_is_sent_as_the_token_of_a_secret_is_its_placeholder() {
        let settings = with(&[("secret", "node")]).expect("settings");
        assert_eq!(settings.endpoint.token, "placeholder-of-the-node");
        assert!(settings.folder.is_none() && settings.state.is_none());
    }

    #[test]
    fn a_secret_that_is_not_for_the_nodes_host_is_refused() {
        let keyed = |hosts: &[&str]| {
            let mut part = part(&[&COMPUTER[..], &[("secret", "node")]].concat());
            part.secrets[0].hosts = hosts.iter().map(|host| (*host).to_owned()).collect();
            read(&part)
        };
        let settings = keyed(&["other:443", "node:7443"]).expect("settings");
        assert!(settings.endpoint.gateway_puts_token);
        for hosts in [&[][..], &["node:443", "other:7443"]] {
            let refused = keyed(hosts).map(drop).expect_err("refused");
            assert_eq!(
                refused.to_string(),
                "the secret `node` is not for node:7443"
            );
        }

        let file = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
        let mut part = part(&[&COMPUTER[..], &[("token_file", &file)]].concat());
        part.secrets[0].hosts = vec!["node:7443".to_owned()];
        assert!(!read(&part).expect("settings").endpoint.gateway_puts_token);
    }

    #[test]
    fn a_secret_that_the_box_lacks_is_refused() {
        assert!(matches!(
            with(&[("secret", "other")]),
            Err(SettingsError::Secret(name)) if name == "other"
        ));
    }

    #[test]
    fn exactly_one_source_of_the_token_is_needed() {
        assert!(matches!(with(&[]), Err(SettingsError::Token)));
        assert!(matches!(
            with(&[("secret", "node"), ("token_file", "token")]),
            Err(SettingsError::Token)
        ));
    }

    #[test]
    fn a_secret_without_a_gateway_is_refused() {
        let mut part = part(&[&COMPUTER[..], &[("secret", "node")]].concat());
        part.endpoints.clear();
        assert!(matches!(read(&part), Err(SettingsError::Gateway)));
    }

    #[test]
    fn a_token_file_does_not_cross_a_network_in_the_clear() {
        assert!(private("https://node:7443"));
        assert!(private("http://127.0.0.1:7443"));
        assert!(private("http://[::1]:7443"));
        assert!(!private("http://node:7443"));
        assert!(!private("http://10.0.0.1:7443"));
    }

    #[test]
    fn a_setting_it_does_not_know_is_refused() {
        assert!(matches!(
            with(&[("secret", "node"), ("fodler", "/workspace")]),
            Err(SettingsError::Unknown(name)) if name == "fodler"
        ));
    }
}
