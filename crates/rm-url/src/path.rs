// SPDX-License-Identifier: Apache-2.0

use std::{borrow::Cow, fmt, str::FromStr};

use percent_encoding::percent_decode_str;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::UrlError;

/// An HTTP path, preserving its raw percent-encoded form.
#[derive(Clone, Debug, Default, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct Path(String);

impl Path {
    /// Creates an empty path.
    pub fn empty() -> Self {
        Self(String::new())
    }

    /// Creates the root path.
    pub fn root() -> Self {
        Self("/".to_owned())
    }

    /// Parses a raw path.
    pub fn parse(raw: impl Into<String>) -> Result<Self, UrlError> {
        let raw = raw.into();
        if raw.is_empty() || raw == "*" || raw.starts_with('/') {
            if raw.contains('?') || raw.contains('#') {
                return Err(UrlError::InvalidPath(raw));
            }
            if raw
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b' ')
            {
                return Err(UrlError::InvalidPath(raw));
            }
            return Ok(Self(raw));
        }

        Err(UrlError::InvalidPath(raw))
    }

    /// Returns the raw path.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true when the path is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the raw path length in bytes.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns decoded path segments, excluding empty segments.
    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/').filter(|segment| !segment.is_empty())
    }

    /// Returns raw path segments, including empty segments between slashes.
    pub fn raw_segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// Returns a percent-decoded string.
    pub fn decoded(&self) -> Cow<'_, str> {
        percent_decode_str(&self.0).decode_utf8_lossy()
    }

    /// Appends another path, preserving a single separator.
    pub fn append(&self, suffix: &Self) -> Self {
        if suffix.is_empty() {
            return self.clone();
        }
        if self.is_empty() || self.0 == "/" {
            return suffix.clone();
        }

        let mut raw = self.0.clone();
        if !raw.ends_with('/') {
            raw.push('/');
        }
        raw.push_str(suffix.0.trim_start_matches('/'));
        Self(raw)
    }

    /// Removes a prefix if it ends on a segment boundary.
    pub fn remove_prefix(&self, prefix: &Self) -> Self {
        if prefix.is_empty() {
            return self.clone();
        }

        let prefix_raw = prefix.0.trim_end_matches('/');
        if self.0 == prefix_raw {
            return Self::root();
        }

        if let Some(rest) = self.0.strip_prefix(prefix_raw)
            && rest.starts_with('/')
        {
            return Self(rest.to_owned());
        }

        self.clone()
    }
}

impl fmt::Display for Path {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for Path {
    type Err = UrlError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl From<Path> for String {
    fn from(value: Path) -> Self {
        value.0
    }
}

impl Serialize for Path {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Path {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}
