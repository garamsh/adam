//! The address of a model's API, checked before a key is sent to it.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use hyper::Uri;

/// Why an address is not taken. It does not repeat the address, which may hold a password.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    /// It cannot be read.
    #[error("the setting base_url is not an address")]
    NotAnAddress,
    /// It holds more than an address.
    #[error("the setting base_url holds a user name, a query or a fragment")]
    Extra,
    /// Its name has a spelling that a client could read as another name.
    #[error(
        "the setting base_url names a host that is not in ASCII or has an empty label: write an international name in its xn-- form"
    )]
    Spelling,
    /// It is the machine the brain runs on, which the box's gateway never opens.
    #[error(
        "the setting base_url names this machine: a model on this machine cannot be reached from the brain's box"
    )]
    ThisMachine,
    /// A resolver would read it as an address, and it is not one written in full.
    #[error("the setting base_url holds numbers that are not an IP address written in full")]
    Numbers,
    /// The key would travel in the clear.
    #[error("the setting base_url is not https")]
    NotHttps,
    /// The port is none.
    #[error("the setting base_url has a port that is not from 1 to 65535")]
    Port,
}

/// Where a model's API is. It is always reached with TLS.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    host: String,
    port: u16,
    authority: String,
    prefix: String,
}

impl Address {
    /// The address of Anthropic's own API.
    #[must_use]
    pub fn anthropic() -> Self {
        Self {
            host: "api.anthropic.com".to_owned(),
            port: 443,
            authority: "api.anthropic.com".to_owned(),
            prefix: String::new(),
        }
    }

    /// Reads and checks an address as a spec writes it.
    ///
    /// # Errors
    ///
    /// When the key may not be sent to it.
    pub fn parse(text: &str) -> Result<Self, AddressError> {
        if text.contains(['?', '#', '@']) {
            return Err(AddressError::Extra);
        }
        if !text.is_ascii() {
            return Err(AddressError::Spelling);
        }
        let uri: Uri = text.parse().map_err(|_| AddressError::NotAnAddress)?;
        let authority = uri.authority().ok_or(AddressError::NotAnAddress)?.as_str();
        let host = uri.host().filter(|host| !host.is_empty());
        let host = host.ok_or(AddressError::NotAnAddress)?;
        check_host(host)?;
        if uri.scheme_str() != Some("https") {
            return Err(AddressError::NotHttps);
        }
        let port = match authority.strip_prefix(host) {
            Some("") => 443,
            Some(rest) => rest
                .strip_prefix(':')
                .and_then(|port| port.parse().ok())
                .filter(|port| *port != 0)
                .ok_or(AddressError::Port)?,
            None => return Err(AddressError::NotAnAddress),
        };
        Ok(Self {
            host: host.to_owned(),
            port,
            authority: authority.to_owned(),
            prefix: uri.path().trim_end_matches('/').to_owned(),
        })
    }

    /// The host. An IPv6 address stands in brackets.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    #[must_use]
    pub fn port(&self) -> u16 {
        self.port
    }

    /// The host and, where the address names one, the port, for the `host` header.
    #[must_use]
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// The path of a call of the API.
    #[must_use]
    pub fn path(&self, call: &str) -> String {
        format!("{}{call}", self.prefix)
    }
}

fn check_host(host: &str) -> Result<(), AddressError> {
    if host.starts_with('.') || host.contains("..") || host.contains('%') {
        return Err(AddressError::Spelling);
    }
    let lower = host.to_ascii_lowercase();
    let name = lower.strip_suffix('.').unwrap_or(&lower);
    if name == "localhost" || name.ends_with(".localhost") {
        return Err(AddressError::ThisMachine);
    }
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']'));
    let ip = match bare {
        Some(v6) => IpAddr::V6(v6.parse().map_err(|_| AddressError::NotAnAddress)?),
        None => match host.parse::<Ipv4Addr>() {
            Ok(v4) => IpAddr::V4(v4),
            Err(_) => {
                // A resolver reads a name that ends in a number, as 127.1, as an address.
                let last = name.rsplit('.').next().unwrap_or(name);
                return if is_number(last) {
                    Err(AddressError::Numbers)
                } else {
                    Ok(())
                };
            }
        },
    };
    let ip = carried(ip);
    if ip.is_loopback() || ip.is_unspecified() {
        return Err(AddressError::ThisMachine);
    }
    Ok(())
}

/// The IPv4 address that an IPv6 address carries, where it does.
fn carried(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else { return ip };
    if let Some(v4) = v6.to_ipv4_mapped() {
        return IpAddr::V4(v4);
    }
    let [a, b, c, d, e, f, g, h] = v6.segments();
    let nat64 = [a, b, c, d, e, f] == [0x64, 0xff9b, 0, 0, 0, 0];
    // The IPv4-compatible form; `::` and `::1` are addresses of their own.
    let compatible =
        [a, b, c, d, e, f] == [0; 6] && v6 != Ipv6Addr::LOCALHOST && !v6.is_unspecified();
    if nat64 || compatible {
        let ([w, x], [y, z]) = (g.to_be_bytes(), h.to_be_bytes());
        return IpAddr::V4(Ipv4Addr::new(w, x, y, z));
    }
    ip
}

fn is_number(label: &str) -> bool {
    match label.strip_prefix("0x") {
        Some(hex) => !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !label.is_empty() && label.bytes().all(|b| b.is_ascii_digit()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_https_address_is_taken_with_its_port_and_path() {
        let address = Address::parse("https://model.test:8443/relay/").unwrap();
        assert_eq!(
            (address.host(), address.port(), address.authority()),
            ("model.test", 8443, "model.test:8443")
        );
        assert_eq!(address.path("/v1/messages"), "/relay/v1/messages");
        assert_eq!(Address::parse("https://[2001:db8::1]").unwrap().port(), 443);
    }

    #[test]
    fn an_address_that_the_key_may_not_go_to_is_refused_without_repeating_it() {
        use AddressError::*;
        for (text, why) in [
            ("http://model.test", NotHttps),
            ("https://user:secret@model.test", Extra),
            ("https://model.test/?secret", Extra),
            ("https://model.test/#secret", Extra),
            ("https://modél.test", Spelling),
            ("https://model..test", Spelling),
            ("https://.model.test", Spelling),
            ("https://LocalHost.", ThisMachine),
            ("https://a.localhost:1", ThisMachine),
            ("https://127.0.0.1", ThisMachine),
            ("https://0.0.0.0", ThisMachine),
            ("https://[::1]", ThisMachine),
            ("https://[::]", ThisMachine),
            ("https://[::ffff:127.0.0.1]", ThisMachine),
            ("https://[64:ff9b::7f00:1]", ThisMachine),
            ("https://[::7f00:1]", ThisMachine),
            ("https://127.1", Numbers),
            ("https://2130706433", Numbers),
            ("https://0x7f000001", Numbers),
            ("https://model.test:0", Port),
            ("https://model.test:", Port),
            ("model.test", NotHttps),
        ] {
            let error = Address::parse(text).unwrap_err();
            assert_eq!(error, why, "{text}");
            assert!(!error.to_string().contains("secret"));
        }
        assert!(Address::parse("https://model.test:65536").is_err());
    }
}
