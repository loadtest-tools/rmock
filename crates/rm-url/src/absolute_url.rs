// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use url::Url;

use crate::{Host, Path, PathAndQuery, Port, Query, Scheme, UrlError};

/// An absolute URL such as `https://example.test:8443/orders?state=open`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AbsoluteUrl {
    raw: String,
    scheme: Scheme,
    host: Host,
    port: Option<Port>,
    path_and_query: PathAndQuery,
}

impl AbsoluteUrl {
    /// Parses an absolute URL.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        let parsed = Url::parse(&raw)?;
        let scheme = Scheme::parse(parsed.scheme())?;
        let host_raw = parsed
            .host_str()
            .ok_or_else(|| UrlError::MissingHost(raw.clone()))?;
        let host = Host::parse(host_raw)?;

        let path = Path::parse(parsed.path())?;
        let query = Query::parse(parsed.query().unwrap_or(""))?;
        let path_and_query = PathAndQuery::from_parts(path, query);

        Ok(Self {
            raw,
            scheme,
            host,
            port: parsed.port().map(Port::new),
            path_and_query,
        })
    }

    /// Returns the original absolute URL string.
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// Returns the parsed scheme.
    pub fn scheme(&self) -> &Scheme {
        &self.scheme
    }

    /// Returns the parsed host.
    pub fn host(&self) -> &Host {
        &self.host
    }

    /// Returns the explicit port, if present in the URL.
    pub fn port(&self) -> Option<Port> {
        self.port
    }

    /// Returns the effective port, applying the scheme default when needed.
    pub fn resolved_port(&self) -> Option<u16> {
        self.port
            .map(Port::get)
            .or_else(|| self.scheme.default_port())
    }

    /// Returns the path component.
    pub fn path(&self) -> &Path {
        self.path_and_query.path()
    }

    /// Returns the query component.
    pub fn query(&self) -> &Query {
        self.path_and_query.query()
    }

    /// Returns the path and query component.
    pub fn path_and_query(&self) -> &PathAndQuery {
        &self.path_and_query
    }
}

impl fmt::Display for AbsoluteUrl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.raw)
    }
}

impl FromStr for AbsoluteUrl {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<AbsoluteUrl> for String {
    fn from(value: AbsoluteUrl) -> Self {
        value.raw
    }
}

impl Serialize for AbsoluteUrl {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AbsoluteUrl {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
