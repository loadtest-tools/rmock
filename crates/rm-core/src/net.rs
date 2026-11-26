// SPDX-License-Identifier: Apache-2.0

//! Proxy target rules and upstream proxy configuration.
//!
//! The behaviour mirrors the Java `NetworkAddressRules`,
//! `NetworkAddressRange` and `ProxySettings` classes. Rules are evaluated
//! against both the requested host name and every resolved IP address so
//! that DNS rebinding cannot bypass a deny list.

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

use regex::Regex;

use crate::config::SecretString;

/// Error produced while parsing network address rules.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NetworkAddressError {
    /// An empty expression was supplied.
    #[error("{0} is not a valid network address")]
    Empty(String),
    /// A hyphenated range contained an invalid endpoint.
    #[error("{0} is not a valid IP range")]
    InvalidRange(String),
}

/// A single allow/deny expression.
#[derive(Clone, Debug)]
enum NetworkAddressRange {
    All,
    Single(IpAddr),
    Range { start: IpAddr, end: IpAddr },
    Wildcard { regex: Regex },
}

impl NetworkAddressRange {
    fn parse(expression: &str) -> Result<Self, NetworkAddressError> {
        if expression.trim().is_empty() {
            return Err(NetworkAddressError::Empty(expression.to_owned()));
        }

        if let Ok(address) = expression.parse::<IpAddr>() {
            return Ok(Self::Single(address));
        }

        if let Some((start, end)) = expression.split_once('-')
            && let (Ok(start), Ok(end)) = (start.parse::<IpAddr>(), end.parse::<IpAddr>())
        {
            if start.is_ipv4() != end.is_ipv4() {
                return Err(NetworkAddressError::InvalidRange(expression.to_owned()));
            }
            return Ok(Self::Range { start, end });
        }

        let escaped = regex::escape(expression).replace("\\*", ".+");
        let regex = Regex::new(&format!("^{escaped}$"))
            .map_err(|_| NetworkAddressError::Empty(expression.to_owned()))?;
        Ok(Self::Wildcard { regex })
    }

    fn is_wildcard(&self) -> bool {
        matches!(self, Self::Wildcard { .. })
    }

    fn is_included(&self, value: &str) -> bool {
        match self {
            Self::All => true,
            Self::Single(address) => value
                .parse::<IpAddr>()
                .is_ok_and(|candidate| candidate == *address),
            Self::Range { start, end, .. } => {
                let Ok(candidate) = value.parse::<IpAddr>() else {
                    return false;
                };
                within_range(candidate, *start, *end)
            }
            Self::Wildcard { regex, .. } => regex.is_match(value),
        }
    }
}

fn within_range(candidate: IpAddr, start: IpAddr, end: IpAddr) -> bool {
    match (candidate, start, end) {
        (IpAddr::V4(candidate), IpAddr::V4(start), IpAddr::V4(end)) => {
            u32::from(candidate) >= u32::from(start) && u32::from(candidate) <= u32::from(end)
        }
        (IpAddr::V6(candidate), IpAddr::V6(start), IpAddr::V6(end)) => {
            u128::from(candidate) >= u128::from(start) && u128::from(candidate) <= u128::from(end)
        }
        _ => false,
    }
}

/// Allow/deny rules applied to proxy targets.
#[derive(Clone, Debug)]
pub struct NetworkAddressRules {
    allowed_addresses: Vec<NetworkAddressRange>,
    allowed_hosts: Vec<NetworkAddressRange>,
    denied_addresses: Vec<NetworkAddressRange>,
    denied_hosts: Vec<NetworkAddressRange>,
}

impl Default for NetworkAddressRules {
    fn default() -> Self {
        Self::allow_all()
    }
}

impl NetworkAddressRules {
    /// Creates rules that allow every target.
    pub fn allow_all() -> Self {
        Self {
            allowed_addresses: vec![NetworkAddressRange::All],
            allowed_hosts: vec![NetworkAddressRange::All],
            denied_addresses: Vec::new(),
            denied_hosts: Vec::new(),
        }
    }

    /// Builds rules from allow and deny expressions.
    ///
    /// An empty allow list means "allow all", matching Java Rmock.
    pub fn from_expressions<I, S, J, T>(allow: I, deny: J) -> Result<Self, NetworkAddressError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
        J: IntoIterator<Item = T>,
        T: AsRef<str>,
    {
        let allowed = allow
            .into_iter()
            .map(|expression| NetworkAddressRange::parse(expression.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        let denied = deny
            .into_iter()
            .map(|expression| NetworkAddressRange::parse(expression.as_ref()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::from_ranges(allowed, denied))
    }

    fn from_ranges(allowed: Vec<NetworkAddressRange>, denied: Vec<NetworkAddressRange>) -> Self {
        let (allowed_addresses, allowed_hosts): (Vec<_>, Vec<_>) =
            allowed.into_iter().partition(|range| !range.is_wildcard());
        let (denied_addresses, denied_hosts): (Vec<_>, Vec<_>) =
            denied.into_iter().partition(|range| !range.is_wildcard());

        let allowed_addresses = if allowed_addresses.is_empty() {
            vec![NetworkAddressRange::All]
        } else {
            allowed_addresses
        };
        let allowed_hosts = if allowed_hosts.is_empty() {
            vec![NetworkAddressRange::All]
        } else {
            allowed_hosts
        };

        Self {
            allowed_addresses,
            allowed_hosts,
            denied_addresses,
            denied_hosts,
        }
    }

    /// Returns true when the value is permitted.
    ///
    /// IP literals are checked against address rules; host names are checked
    /// against wildcard rules. Callers must also check every resolved IP.
    pub fn is_allowed(&self, value: &str) -> bool {
        if value.parse::<IpAddr>().is_ok() {
            self.allowed_addresses
                .iter()
                .any(|range| range.is_included(value))
                && !self
                    .denied_addresses
                    .iter()
                    .any(|range| range.is_included(value))
        } else {
            self.allowed_hosts
                .iter()
                .any(|range| range.is_included(value))
                && !self
                    .denied_hosts
                    .iter()
                    .any(|range| range.is_included(value))
        }
    }

    /// Returns true when all targets are allowed and no deny rules exist.
    pub fn is_allowed_all(&self) -> bool {
        self.allowed_addresses.len() == 1
            && matches!(self.allowed_addresses[0], NetworkAddressRange::All)
            && self.allowed_hosts.len() == 1
            && matches!(self.allowed_hosts[0], NetworkAddressRange::All)
            && self.denied_addresses.is_empty()
            && self.denied_hosts.is_empty()
    }
}

/// Upstream HTTP proxy configuration parsed from `--proxy-via`.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxySettings {
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<SecretString>,
}

impl ProxySettings {
    /// Parses a proxy URL with or without an `http://` prefix.
    pub fn parse(config: &str) -> Result<Self, ProxySettingsError> {
        let candidate = if config.starts_with("http://") || config.starts_with("https://") {
            config.to_owned()
        } else {
            format!("http://{config}")
        };

        let url = url::Url::parse(&candidate).map_err(|error| {
            ProxySettingsError::Invalid(format!(
                "'{config}' could not be parsed as a proxy URL: {error}"
            ))
        })?;

        if url.scheme() != "http" {
            return Err(ProxySettingsError::UnsupportedScheme(
                "Proxy via does not support any other protocol than http".to_owned(),
            ));
        }
        let host = url.host_str().unwrap_or_default();
        if host.is_empty() {
            return Err(ProxySettingsError::Invalid(
                "Host part of proxy must be specified".to_owned(),
            ));
        }

        let password = url.password().map(SecretString::new);
        let username = if url.username().is_empty() {
            None
        } else {
            Some(url.username().to_owned())
        };

        Ok(Self {
            host: host.to_owned(),
            port: url.port().unwrap_or(80),
            username,
            password,
        })
    }

    /// Returns the proxy host.
    pub fn host(&self) -> &str {
        &self.host
    }

    /// Returns the proxy port.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Returns the optional username.
    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    /// Returns the optional password.
    pub fn password(&self) -> Option<&str> {
        self.password.as_ref().map(SecretString::expose_secret)
    }
}

impl fmt::Debug for ProxySettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProxySettings")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &self.password)
            .finish()
    }
}

/// Error produced while parsing proxy settings.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProxySettingsError {
    /// The URL was not a valid proxy URL.
    #[error("{0}")]
    Invalid(String),
    /// The URL used a scheme other than HTTP.
    #[error("{0}")]
    UnsupportedScheme(String),
}

/// Returns a normalised string for an IP address.
pub fn ip_string(address: IpAddr) -> String {
    match address {
        IpAddr::V4(address) => address.to_string(),
        IpAddr::V6(address) => address.to_string(),
    }
}

/// Returns true for the unspecified IPv4/IPv6 address.
pub fn is_unspecified(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(address) => address == Ipv4Addr::UNSPECIFIED,
        IpAddr::V6(address) => address == Ipv6Addr::UNSPECIFIED,
    }
}

#[cfg(test)]
mod tests {
    use super::{NetworkAddressRules, ProxySettings};

    #[test]
    fn allow_all_by_default() {
        let rules = NetworkAddressRules::allow_all();
        assert!(rules.is_allowed_all());
        assert!(rules.is_allowed("example.com"));
        assert!(rules.is_allowed("127.0.0.1"));
        assert!(rules.is_allowed("::1"));
    }

    #[test]
    fn empty_allow_list_allows_everything() {
        let rules =
            NetworkAddressRules::from_expressions(Vec::<String>::new(), ["10.0.0.0-10.0.0.9"])
                .expect("rules");
        assert!(!rules.is_allowed_all());
        assert!(rules.is_allowed("8.8.8.8"));
        assert!(!rules.is_allowed("10.0.0.5"));
    }

    #[test]
    fn allow_and_deny_are_combined() {
        let rules = NetworkAddressRules::from_expressions(
            ["10.0.0.0-10.0.0.255", "*.internal.test"],
            ["10.0.0.10"],
        )
        .expect("rules");

        assert!(rules.is_allowed("10.0.0.1"));
        assert!(!rules.is_allowed("10.0.0.10"));
        assert!(!rules.is_allowed("192.168.0.1"));
        assert!(rules.is_allowed("api.internal.test"));
        assert!(!rules.is_allowed("api.example.com"));
    }

    #[test]
    fn supports_ipv6_and_ranges() {
        let rules = NetworkAddressRules::from_expressions(
            ["fd00::1", "fd00::10-fd00::20"],
            Vec::<String>::new(),
        )
        .expect("rules");

        assert!(rules.is_allowed("fd00::1"));
        assert!(rules.is_allowed("fd00::15"));
        assert!(!rules.is_allowed("fd00::21"));
        assert!(!rules.is_allowed("::1"));
    }

    #[test]
    fn wildcard_matching_uses_host_names() {
        let rules =
            NetworkAddressRules::from_expressions(["*.example.com"], ["blocked.example.com"])
                .expect("rules");

        assert!(rules.is_allowed("api.example.com"));
        assert!(!rules.is_allowed("blocked.example.com"));
        assert!(rules.is_allowed("10.0.0.1"));
    }

    #[test]
    fn parses_proxy_settings() {
        let proxy = ProxySettings::parse("proxy.test:3128").expect("proxy");
        assert_eq!(proxy.host(), "proxy.test");
        assert_eq!(proxy.port(), 3128);

        let authenticated =
            ProxySettings::parse("http://user:secret@proxy.test:8080").expect("proxy");
        assert_eq!(authenticated.username(), Some("user"));
        assert_eq!(authenticated.password(), Some("secret"));
        assert!(!format!("{authenticated:?}").contains("secret"));
    }

    #[test]
    fn rejects_non_http_proxy_schemes() {
        assert!(ProxySettings::parse("https://proxy.test:3128").is_err());
    }
}
