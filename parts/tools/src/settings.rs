//! What the spec says for one tool server's connection.
//!
//! ```text
//! url              the server's endpoint, http or https; needed
//! call_timeout_ms  how long one call may take
//! retry_most_ms    the longest wait between two tries to reach the server
//! only_reads       names of the tools that only read
//! key              where the server needs a key: {secret, header, prefix}. `secret` names a secret
//!                  of the box, `header` is Authorization and `prefix` "Bearer " unless they say else.
//! ```

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use adam_sdk::given::{Part, Value};
use reqwest::Url;

/// How long a call waits for its answer unless the spec says otherwise.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);
/// The longest wait between two tries unless the spec says otherwise, and the least it can say.
const RETRY_MOST: Duration = Duration::from_secs(60);
const RETRY_LEAST_MS: f64 = 1000.0;
/// The name of the endpoint of the box's HTTP proxy.
const GATEWAY: &str = "gateway";

/// The settings of one connection.
#[derive(Clone, Debug)]
pub struct Settings {
    pub(crate) url: Url,
    /// The Unix socket of the box's HTTP proxy, where the box has one.
    pub(crate) gateway: Option<PathBuf>,
    /// The header that carries the placeholder of the server's key, and its value.
    pub(crate) key: Option<(String, String)>,
    pub(crate) call_timeout: Duration,
    pub(crate) retry_most: Duration,
    pub(crate) only_reads: Vec<String>,
}

/// Why the settings are none.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(String);

fn invalid(message: impl Into<String>) -> Invalid {
    Invalid(message.into())
}

fn only(values: &BTreeMap<String, Value>, names: &[&str]) -> Result<(), Invalid> {
    match values.keys().find(|name| !names.contains(&name.as_str())) {
        Some(name) => Err(invalid(format!("there is no setting {name:?}"))),
        None => Ok(()),
    }
}

impl Settings {
    /// How long one call may take.
    #[must_use]
    pub fn call_timeout(&self) -> Duration {
        self.call_timeout
    }

    /// The longest wait between two tries to reach the server.
    #[must_use]
    pub fn retry_most(&self) -> Duration {
        self.retry_most
    }

    /// Reads the settings from what the part was started with. A setting that is none of them is
    /// refused.
    ///
    /// # Errors
    ///
    /// When a setting is missing or is not what it has to be.
    pub fn read(part: &Part) -> Result<Self, Invalid> {
        let values = &part.settings;
        let names = [
            "url",
            "call_timeout_ms",
            "retry_most_ms",
            "only_reads",
            "key",
        ];
        only(values, &names)?;
        let url = match values.get("url") {
            Some(Value::Text(url)) if !url.is_empty() => url,
            _ => return Err(invalid("the setting url is missing")),
        };
        let url = Url::parse(url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https") && url.host_str().is_some())
            .ok_or_else(|| invalid("the setting url is not an http or https address"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("the server's url holds a user"));
        }
        let call_timeout = match values.get("call_timeout_ms") {
            None => CALL_TIMEOUT,
            Some(Value::Number(ms))
                if *ms >= 1.0 && *ms <= f64::from(i32::MAX) && ms.fract() == 0.0 =>
            {
                Duration::from_secs_f64(ms / 1000.0)
            }
            Some(_) => {
                return Err(invalid(
                    "the setting call_timeout_ms is not a positive whole number",
                ));
            }
        };
        let retry_most = match values.get("retry_most_ms") {
            None => RETRY_MOST,
            Some(Value::Number(ms))
                if *ms >= RETRY_LEAST_MS && *ms <= f64::from(i32::MAX) && ms.fract() == 0.0 =>
            {
                Duration::from_secs_f64(ms / 1000.0)
            }
            Some(_) => {
                return Err(invalid(
                    "the setting retry_most_ms is not a whole number of at least 1000",
                ));
            }
        };
        let not_names = || invalid("the setting only_reads is not a list of names");
        let only_reads = match values.get("only_reads") {
            None => Vec::new(),
            Some(Value::List(names)) => names
                .iter()
                .map(|name| match name {
                    Value::Text(name) => Ok(name.clone()),
                    _ => Err(not_names()),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err(not_names()),
        };
        let key = match values.get("key") {
            None => None,
            Some(Value::Map(key)) => Some(read_key(key, &url, part)?),
            Some(_) => return Err(invalid("the setting key is not an object")),
        };
        Ok(Self {
            url,
            gateway: part.endpoints.get(GATEWAY).map(PathBuf::from),
            key,
            call_timeout,
            retry_most,
            only_reads,
        })
    }
}

/// The header and its value for the setting `key`: the placeholder of a secret of the box that is
/// for the server's host.
fn read_key(
    key: &BTreeMap<String, Value>,
    url: &Url,
    part: &Part,
) -> Result<(String, String), Invalid> {
    only(key, &["secret", "header", "prefix"])?;
    let text = |name: &str, otherwise: &str| match key.get(name) {
        None => Ok(otherwise.to_owned()),
        Some(Value::Text(text)) => Ok(text.clone()),
        Some(_) => Err(invalid(format!("the setting key.{name} is not a text"))),
    };
    let (secret, header) = (text("secret", "")?, text("header", "Authorization")?);
    let prefix = text("prefix", "Bearer ")?;
    if header.is_empty() {
        return Err(invalid("the setting key.header is empty"));
    }
    // The gateway carries an http address on over TLS, to the port of TLS.
    let host = format!(
        "{}:{}",
        url.host_str().unwrap_or_default(),
        url.port().unwrap_or(443)
    );
    let found = part.secrets.iter().find(|one| one.name == secret);
    let Some(found) = found else {
        return Err(invalid(format!("the box has no secret {secret:?}")));
    };
    if !found.hosts.contains(&host) {
        return Err(invalid(format!("the secret {secret:?} is not for {host}")));
    }
    Ok((header, format!("{prefix}{}", found.placeholder)))
}

#[cfg(test)]
mod tests {
    use adam_sdk::given::Secret;

    use super::*;

    fn given(settings: &[(&str, Value)]) -> Part {
        Part {
            settings: settings
                .iter()
                .map(|(name, value)| ((*name).to_owned(), value.clone()))
                .collect(),
            secrets: vec![Secret {
                name: "mcp".to_owned(),
                hosts: vec!["tools.test:443".to_owned()],
                placeholder: "placeholder".to_owned(),
            }],
            ..Part::default()
        }
    }

    fn text(text: &str) -> Value {
        Value::Text(text.to_owned())
    }

    fn key(secret: &str) -> Value {
        Value::Map([("secret".to_owned(), text(secret))].into())
    }

    #[test]
    fn a_key_is_the_placeholder_of_a_secret_for_the_server() {
        let read = Settings::read(&given(&[
            ("url", text("https://tools.test/mcp")),
            ("key", key("mcp")),
        ]));
        let value = read.ok().and_then(|settings| settings.key);
        let expected = ("Authorization".to_owned(), "Bearer placeholder".to_owned());
        assert_eq!(value, Some(expected));
    }

    #[test]
    fn a_secret_for_another_host_is_refused() {
        let url = ("url", text("https://other.test/mcp"));
        assert!(Settings::read(&given(std::slice::from_ref(&url))).is_ok());
        assert!(Settings::read(&given(&[url, ("key", key("mcp"))])).is_err());
    }

    #[test]
    fn the_longest_wait_between_tries_is_a_minute_or_at_least_a_second() {
        let url = ("url", text("http://tools.test"));
        let read = |more: Option<Value>| {
            let mut settings = vec![url.clone()];
            settings.extend(more.map(|value| ("retry_most_ms", value)));
            Settings::read(&given(&settings))
                .ok()
                .map(|settings| settings.retry_most)
        };
        assert_eq!(read(None), Some(Duration::from_secs(60)));
        assert_eq!(
            read(Some(Value::Number(1000.0))),
            Some(Duration::from_secs(1))
        );
        for refused in [Value::Number(999.0), Value::Number(1500.5), text("2000")] {
            assert_eq!(read(Some(refused)), None);
        }
    }

    #[test]
    fn a_setting_that_is_none_is_refused() {
        let url = ("url", text("http://tools.test"));
        assert!(Settings::read(&given(std::slice::from_ref(&url))).is_ok());
        for more in [
            ("token", text("x")),
            ("call_timeout_ms", Value::Number(0.5)),
            ("only_reads", text("echo")),
        ] {
            assert!(Settings::read(&given(&[url.clone(), more])).is_err());
        }
    }
}
