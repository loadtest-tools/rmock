// SPDX-License-Identifier: Apache-2.0

use std::fmt;

use rm_url::Query;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, MapAccess, Visitor},
    ser::SerializeMap,
};
use serde_json::{Map, Value};

/// An ordered multi-value map used for query, form and path parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MultiValueMap {
    entries: Vec<(String, Vec<String>)>,
}

impl MultiValueMap {
    /// Creates an empty map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a map from name/value pairs, preserving order.
    pub fn from_pairs<I, N, V>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (N, V)>,
        N: Into<String>,
        V: Into<String>,
    {
        let mut map = Self::new();
        for (name, value) in pairs {
            map.append(name, value);
        }
        map
    }

    /// Parses a query string.
    pub fn from_query(query: &Query) -> Self {
        Self::from_pairs(query.params())
    }

    /// Parses an `application/x-www-form-urlencoded` body.
    pub fn from_form(value: &str) -> Self {
        let pairs = url::form_urlencoded::parse(value.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()));
        Self::from_pairs(pairs)
    }

    /// Returns true when the map has no keys.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Returns the number of distinct keys.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns an iterator over keys and their values.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.entries
            .iter()
            .map(|(name, values)| (name.as_str(), values.as_slice()))
    }

    /// Returns all keys.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(name, _)| name.as_str())
    }

    /// Returns the first value for a key.
    pub fn get_first(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(name, _)| name == key)
            .and_then(|(_, values)| values.first())
            .map(String::as_str)
    }

    /// Returns all values for a key.
    pub fn get_all(&self, key: &str) -> Vec<&str> {
        self.entries
            .iter()
            .filter(|(name, _)| name == key)
            .flat_map(|(_, values)| values.iter().map(String::as_str))
            .collect()
    }

    /// Replaces all values for a key.
    pub fn insert(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Some((_, values)) = self.entries.iter_mut().find(|(name, _)| name == &key) {
            *values = vec![value];
        } else {
            self.entries.push((key, vec![value]));
        }
    }

    /// Appends a value for a key.
    pub fn append(&mut self, key: impl Into<String>, value: impl Into<String>) {
        let key = key.into();
        let value = value.into();
        if let Some((_, values)) = self.entries.iter_mut().find(|(name, _)| name == &key) {
            values.push(value);
        } else {
            self.entries.push((key, vec![value]));
        }
    }

    /// Removes a key and all its values.
    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(name, _)| name != key);
    }
}

impl Serialize for MultiValueMap {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (name, values) in &self.entries {
            if values.len() == 1 {
                map.serialize_entry(name, &values[0])?;
            } else {
                map.serialize_entry(name, values)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for MultiValueMap {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(MultiValueMapVisitor)
    }
}

struct MultiValueMapVisitor;

impl<'de> Visitor<'de> for MultiValueMapVisitor {
    type Value = MultiValueMap;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a map of parameter names to string or string array values")
    }

    fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut map = MultiValueMap::new();
        while let Some((name, value)) = access.next_entry::<String, Value>()? {
            match value {
                Value::String(value) => map.append(name, value),
                Value::Array(values) => {
                    for value in values {
                        let value = value.as_str().ok_or_else(|| {
                            de::Error::custom("parameter array values must be strings")
                        })?;
                        map.append(name.clone(), value);
                    }
                }
                other => {
                    return Err(de::Error::custom(format!(
                        "parameter value must be a string or array of strings, got {other}"
                    )));
                }
            }
        }
        Ok(map)
    }
}

impl FromIterator<(String, String)> for MultiValueMap {
    fn from_iter<T: IntoIterator<Item = (String, String)>>(iter: T) -> Self {
        Self::from_pairs(iter)
    }
}

impl From<Map<String, Value>> for MultiValueMap {
    fn from(value: Map<String, Value>) -> Self {
        let mut map = Self::new();
        for (key, value) in value {
            match value {
                Value::String(value) => map.append(key, value),
                Value::Array(values) => {
                    for value in values {
                        if let Some(value) = value.as_str() {
                            map.append(key.clone(), value);
                        }
                    }
                }
                other => map.append(key, other.to_string()),
            }
        }
        map
    }
}

/// Query parameters.
pub type QueryParams = MultiValueMap;

/// Form parameters.
pub type FormParams = MultiValueMap;

/// Path template parameters.
pub type PathParams = MultiValueMap;

#[cfg(test)]
mod tests {
    use rm_url::Query;
    use serde_json::json;

    use super::MultiValueMap;

    #[test]
    fn query_values_are_multi_value() {
        let query = Query::parse("a=1&a=2&b=hello+world").expect("valid query");
        let params = MultiValueMap::from_query(&query);
        assert_eq!(params.get_all("a"), vec!["1", "2"]);
        assert_eq!(params.get_first("b"), Some("hello world"));
    }

    #[test]
    fn insert_replaces_and_append_adds() {
        let mut params = MultiValueMap::new();
        params.append("a", "1");
        params.append("a", "2");
        params.insert("a", "3");
        assert_eq!(params.get_all("a"), vec!["3"]);
    }

    #[test]
    fn serialises_single_and_multiple_values() {
        let mut params = MultiValueMap::new();
        params.append("a", "1");
        params.append("b", "2");
        params.append("b", "3");

        assert_eq!(
            serde_json::to_value(&params).expect("serialisable"),
            json!({ "a": "1", "b": ["2", "3"] })
        );
    }
}
