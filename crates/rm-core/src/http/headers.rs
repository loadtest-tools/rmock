// SPDX-License-Identifier: Apache-2.0

use std::fmt;

use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
    ser::SerializeMap,
};
use serde_json::Value;

/// A single HTTP header with one or more values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    name: String,
    values: Vec<String>,
}

impl Header {
    /// Creates a header with a single value.
    pub fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            values: vec![value.into()],
        }
    }

    /// Creates a header with multiple values.
    pub fn with_values(name: impl Into<String>, values: Vec<String>) -> Self {
        Self {
            name: name.into(),
            values,
        }
    }

    /// Returns the header name, preserving its original case.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns all values.
    pub fn values(&self) -> &[String] {
        &self.values
    }

    /// Returns the first value.
    pub fn first_value(&self) -> Option<&str> {
        self.values.first().map(String::as_str)
    }
}

/// An ordered, case-insensitive multi-value header collection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    entries: Vec<Header>,
}

impl Headers {
    /// Creates an empty header collection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates headers from an iterator of name/value pairs.
    pub fn from_pairs<I, N, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (N, V)>,
        N: Into<String>,
        V: Into<String>,
    {
        let mut headers = Self::new();
        for (name, value) in pairs {
            headers.append(name, value);
        }
        headers
    }

    /// Returns true when no headers are present.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of distinct header entries.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns an iterator over header entries.
    pub fn iter(&self) -> impl Iterator<Item = &Header> {
        self.entries.iter()
    }

    /// Returns all header names.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|header| header.name.as_str())
    }

    /// Returns true when a header with the given name exists.
    pub fn contains(&self, name: &str) -> bool {
        self.find(name).is_some()
    }

    /// Returns the first value for a header.
    pub fn get_first(&self, name: &str) -> Option<&str> {
        self.find(name).and_then(Header::first_value)
    }

    /// Returns all values for a header.
    pub fn get_all(&self, name: &str) -> Vec<&str> {
        self.find(name)
            .map(|header| header.values.iter().map(String::as_str).collect())
            .unwrap_or_default()
    }

    /// Replaces all values for a header.
    pub fn insert(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some(index) = self.position(&name) {
            self.entries[index].values = vec![value];
        } else {
            self.entries.push(Header::new(name, value));
        }
    }

    /// Appends a value to a header, creating it when necessary.
    pub fn append(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some(index) = self.position(&name) {
            self.entries[index].values.push(value);
        } else {
            self.entries.push(Header::new(name, value));
        }
    }

    /// Appends a pre-built header.
    pub fn append_header(&mut self, header: Header) {
        if let Some(index) = self.position(&header.name) {
            self.entries[index].values.extend(header.values);
        } else {
            self.entries.push(header);
        }
    }

    /// Removes all entries with the given name.
    pub fn remove(&mut self, name: &str) {
        self.entries
            .retain(|header| !header.name.eq_ignore_ascii_case(name));
    }

    fn find(&self, name: &str) -> Option<&Header> {
        self.entries
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
    }

    fn position(&self, name: &str) -> Option<usize> {
        self.entries
            .iter()
            .position(|header| header.name.eq_ignore_ascii_case(name))
    }
}

impl Serialize for Headers {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for header in &self.entries {
            if header.values.len() == 1 {
                map.serialize_entry(&header.name, &header.values[0])?;
            } else {
                map.serialize_entry(&header.name, &header.values)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for Headers {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(HeadersVisitor)
    }
}

struct HeadersVisitor;

impl<'de> Visitor<'de> for HeadersVisitor {
    type Value = Headers;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a map of header names to string or string array values")
    }

    fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut headers = Headers::new();
        while let Some((name, value)) = access.next_entry::<String, Value>()? {
            match value {
                Value::String(value) => headers.append(name, value),
                Value::Array(values) => {
                    for value in values {
                        let value = value.as_str().ok_or_else(|| {
                            de::Error::custom("header array values must be strings")
                        })?;
                        headers.append(name.clone(), value);
                    }
                }
                other => {
                    return Err(de::Error::custom(format!(
                        "header value must be a string or array of strings, got {other}"
                    )));
                }
            }
        }
        Ok(headers)
    }
}

impl FromIterator<(String, String)> for Headers {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(iter: T) -> Self {
        Self::from_pairs(iter)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Header, Headers};

    #[test]
    fn lookup_is_case_insensitive() {
        let mut headers = Headers::new();
        headers.append("Content-Type", "text/plain");
        assert_eq!(headers.get_first("content-type"), Some("text/plain"));
        assert!(headers.contains("CONTENT-TYPE"));
    }

    #[test]
    fn duplicate_values_are_preserved() {
        let mut headers = Headers::new();
        headers.append("Set-Cookie", "a=1");
        headers.append("Set-Cookie", "b=2");
        assert_eq!(headers.get_all("set-cookie"), vec!["a=1", "b=2"]);
    }

    #[test]
    fn insert_replaces_values() {
        let mut headers = Headers::new();
        headers.append("X-Test", "a");
        headers.append("X-Test", "b");
        headers.insert("x-test", "c");
        assert_eq!(headers.get_all("X-Test"), vec!["c"]);
    }

    #[test]
    fn remove_is_case_insensitive() {
        let mut headers = Headers::new();
        headers.append("X-Test", "a");
        headers.remove("x-test");
        assert!(!headers.contains("X-Test"));
    }

    #[test]
    fn serialises_single_and_multiple_values() {
        let mut headers = Headers::new();
        headers.append("X-One", "a");
        headers.append("X-Many", "a");
        headers.append("X-Many", "b");

        let value = serde_json::to_value(&headers).expect("serialisable");
        assert_eq!(value, json!({ "X-One": "a", "X-Many": ["a", "b"] }));
    }

    #[test]
    fn deserialises_string_and_array_values() {
        let headers: Headers =
            serde_json::from_value(json!({ "A": "1", "B": ["2", "3"] })).expect("valid headers");
        assert_eq!(headers.get_first("a"), Some("1"));
        assert_eq!(headers.get_all("b"), vec!["2", "3"]);
    }

    #[test]
    fn header_exposes_values() {
        let header = Header::with_values("X-Test", vec!["a".to_owned(), "b".to_owned()]);
        assert_eq!(header.name(), "X-Test");
        assert_eq!(header.first_value(), Some("a"));
        assert_eq!(header.values(), ["a".to_owned(), "b".to_owned()]);
    }
}
