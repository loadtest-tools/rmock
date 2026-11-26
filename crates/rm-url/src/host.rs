// SPDX-License-Identifier: Apache-2.0

use std::{
    fmt,
    hash::{Hash, Hasher},
    str::FromStr,
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::UrlError;

/// A host name or IP address.
///
/// The original spelling is preserved for display, while equality and hashing
/// are case-insensitive because host names are case-insensitive.
#[derive(Clone, Debug)]
pub struct Host {
    raw: String,
    normalised: String,
}

impl Host {
    /// Returns the `localhost` host.
    pub fn localhost() -> Self {
        Self {
            raw: "localhost".to_owned(),
            normalised: "localhost".to_owned(),
        }
    }

    /// Parses and validates a host.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(UrlError::InvalidHost(raw));
        }

        let parsed = url::Host::parse(&raw).map_err(|_| UrlError::InvalidHost(raw.clone()))?;
        let normalised = match parsed {
            url::Host::Domain(domain) => domain.to_ascii_lowercase(),
            url::Host::Ipv4(address) => address.to_string(),
            url::Host::Ipv6(address) => format!("[{address}]"),
        };

        Ok(Self { raw, normalised })
    }

    /// Returns the host as it was supplied.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns the normalised host used for comparison.
    pub fn normalised(&self) -> &str {
        &self.normalised
    }
}

impl fmt::Display for Host {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.normalised == other.normalised
    }
}

impl Eq for Host {}

impl Hash for Host {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.normalised.hash(state);
    }
}

impl FromStr for Host {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl Serialize for Host {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Host {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
