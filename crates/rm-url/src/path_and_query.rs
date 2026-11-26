// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::{Path, Query, UrlError};

/// An HTTP request target: path plus optional query.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct PathAndQuery {
    raw: String,
    path: Path,
    query: Query,
}

impl PathAndQuery {
    /// Parses a request target such as `/orders?state=open`.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        if raw.contains('#') {
            return Err(UrlError::InvalidPath(raw));
        }

        let (path, query) = match raw.split_once('?') {
            Some((path, query)) => (path, query),
            None => (raw.as_str(), ""),
        };

        Ok(Self {
            path: Path::parse(path)?,
            query: Query::parse(query)?,
            raw,
        })
    }

    /// Creates a path and query from parsed components.
    pub fn from_parts(path: Path, query: Query) -> Self {
        let raw = if query.is_empty() {
            path.to_string()
        } else {
            format!("{path}?{query}")
        };
        Self { raw, path, query }
    }

    /// Returns the raw path and query.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns the parsed path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the parsed query.
    pub fn query(&self) -> &Query {
        &self.query
    }
}

impl fmt::Display for PathAndQuery {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl FromStr for PathAndQuery {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<PathAndQuery> for String {
    fn from(value: PathAndQuery) -> Self {
        value.raw
    }
}

impl Serialize for PathAndQuery {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for PathAndQuery {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
