// SPDX-License-Identifier: Apache-2.0

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::MultiValueMap;

/// Cookies parsed from `Cookie` headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cookies {
    values: MultiValueMap,
}

impl Cookies {
    /// Creates an empty cookie map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Parses all `Cookie` header values.
    pub fn from_header_values<'a, I>(values: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut cookies = Self::new();
        for value in values {
            cookies.append_header(value);
        }
        cookies
    }

    /// Parses a single `Cookie` header value.
    pub fn append_header(&mut self, header: &str) {
        for part in header.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }

            let (name, value) = part.split_once('=').unwrap_or((part, ""));
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            self.values.append(name.to_owned(), value.trim().to_owned());
        }
    }

    /// Returns true when no cookies are present.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// Returns the number of cookie names.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Returns the first value for a cookie name.
    pub fn get_first(&self, name: &str) -> Option<&str> {
        self.values.get_first(name)
    }

    /// Returns all values for a cookie name.
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.values.get_all(name)
    }

    /// Iterates over cookies.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.values.iter()
    }

    /// Inserts a cookie value.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.insert(name, value);
    }

    /// Appends a cookie value.
    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.values.append(name, value);
    }
}

impl Serialize for Cookies {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.values.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Cookies {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        MultiValueMap::deserialize(deserializer).map(|values| Self { values })
    }
}

#[cfg(test)]
mod tests {
    use super::Cookies;

    #[test]
    fn parses_multiple_cookie_headers() {
        let cookies = Cookies::from_header_values(["a=1; b=2", "a=3"]);
        assert_eq!(cookies.get_all("a"), vec!["1", "3"]);
        assert_eq!(cookies.get_first("b"), Some("2"));
    }

    #[test]
    fn accepts_values_with_equals() {
        let mut cookies = Cookies::new();
        cookies.append_header("token=a=b=c");
        assert_eq!(cookies.get_first("token"), Some("a=b=c"));
    }
}
