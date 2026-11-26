// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::Url;

use crate::UrlError;

/// A URI scheme. Schemes are compared case-insensitively and stored lowercase.
#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Scheme(String);

impl Scheme {
    /// Creates a scheme from a validated string.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(UrlError::InvalidScheme(raw));
        }

        let valid = raw
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'));
        if !valid {
            return Err(UrlError::InvalidScheme(raw));
        }

        Ok(Self(raw.to_ascii_lowercase()))
    }

    /// Returns the `http` scheme.
    pub fn http() -> Self {
        Self("http".to_owned())
    }

    /// Returns the `https` scheme.
    pub fn https() -> Self {
        Self("https".to_owned())
    }

    /// Returns the scheme as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true when this is the `http` scheme.
    pub fn is_http(&self) -> bool {
        self.0 == "http"
    }

    /// Returns true when this is the `https` scheme.
    pub fn is_https(&self) -> bool {
        self.0 == "https"
    }

    /// Returns the default port for well-known schemes.
    pub fn default_port(&self) -> Option<u16> {
        match self.0.as_str() {
            "http" | "ws" => Some(80),
            "https" | "wss" => Some(443),
            _ => None,
        }
    }
}

impl Default for Scheme {
    fn default() -> Self {
        Self::http()
    }
}

impl fmt::Display for Scheme {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Scheme {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<Scheme> for String {
    fn from(value: Scheme) -> Self {
        value.0
    }
}

impl Serialize for Scheme {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Scheme {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

impl From<&Url> for Scheme {
    fn from(url: &Url) -> Self {
        Self(url.scheme().to_owned())
    }
}
