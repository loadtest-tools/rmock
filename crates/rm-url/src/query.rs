// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::UrlError;

/// A raw query string without the leading `?`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Query(String);

impl Query {
    /// Parses a query string. A leading `?` is accepted and removed.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        let raw = raw.strip_prefix('?').unwrap_or(&raw);
        if raw.contains('#') {
            return Err(UrlError::InvalidQuery(raw.to_owned()));
        }
        if raw
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte == b' ')
        {
            return Err(UrlError::InvalidQuery(raw.to_owned()));
        }
        Ok(Self(raw.to_owned()))
    }

    /// Returns the raw query string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true when the query is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns decoded query parameters in their original order.
    pub fn params(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.0.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }

    /// Returns the first value for a key.
    pub fn get_first(&self, key: &str) -> Option<String> {
        self.params()
            .into_iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    /// Returns all values for a key.
    pub fn get_all(&self, key: &str) -> Vec<String> {
        self.params()
            .into_iter()
            .filter_map(|(name, value)| (name == key).then_some(value))
            .collect()
    }
}

impl fmt::Display for Query {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Query {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<Query> for String {
    fn from(value: Query) -> Self {
        value.0
    }
}

impl Serialize for Query {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Query {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
