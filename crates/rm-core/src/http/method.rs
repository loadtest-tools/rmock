// SPDX-License-Identifier: Apache-2.0

use std::{fmt, str::FromStr};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An HTTP request method.
#[derive(Clone, Debug, Eq, PartialEq, Hash, PartialOrd, Ord)]
pub struct RequestMethod(String);

impl RequestMethod {
    /// Creates a method from a raw string without validation.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// Parses and validates a method token.
    pub fn parse(raw: impl Into<String>) -> Result<Self, MethodError> {
        let raw = raw.into();
        if raw.is_empty() {
            return Err(MethodError::Empty);
        }
        if !raw.bytes().all(is_token_byte) {
            return Err(MethodError::Invalid(raw));
        }

        let normalised = match raw.to_ascii_uppercase().as_str() {
            "GET" => "GET",
            "HEAD" => "HEAD",
            "POST" => "POST",
            "PUT" => "PUT",
            "DELETE" => "DELETE",
            "CONNECT" => "CONNECT",
            "OPTIONS" => "OPTIONS",
            "TRACE" => "TRACE",
            "PATCH" => "PATCH",
            "ANY" => "ANY",
            _ => return Ok(Self(raw)),
        };
        Ok(Self(normalised.to_owned()))
    }

    /// Returns the method as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Returns true for the synthetic `ANY` method.
    pub fn is_any(&self) -> bool {
        self.0 == "ANY"
    }

    /// Returns the `GET` method.
    pub fn get() -> Self {
        Self("GET".to_owned())
    }

    /// Returns the `HEAD` method.
    pub fn head() -> Self {
        Self("HEAD".to_owned())
    }

    /// Returns the `POST` method.
    pub fn post() -> Self {
        Self("POST".to_owned())
    }

    /// Returns the `PUT` method.
    pub fn put() -> Self {
        Self("PUT".to_owned())
    }

    /// Returns the `DELETE` method.
    pub fn delete() -> Self {
        Self("DELETE".to_owned())
    }

    /// Returns the `PATCH` method.
    pub fn patch() -> Self {
        Self("PATCH".to_owned())
    }

    /// Returns the `OPTIONS` method.
    pub fn options() -> Self {
        Self("OPTIONS".to_owned())
    }

    /// Returns the synthetic `ANY` method.
    pub fn any() -> Self {
        Self("ANY".to_owned())
    }
}

impl Default for RequestMethod {
    fn default() -> Self {
        Self::get()
    }
}

impl fmt::Display for RequestMethod {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl FromStr for RequestMethod {
    type Err = MethodError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        Self::parse(raw)
    }
}

impl PartialEq<str> for RequestMethod {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl PartialEq<&str> for RequestMethod {
    fn eq(&self, other: &&str) -> bool {
        self.0 == *other
    }
}

impl From<RequestMethod> for String {
    fn from(value: RequestMethod) -> Self {
        value.0
    }
}

impl Serialize for RequestMethod {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for RequestMethod {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        Self::parse(raw).map_err(serde::de::Error::custom)
    }
}

fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Error returned when a request method is invalid.
#[derive(Clone, Debug, thiserror::Error, PartialEq, Eq)]
pub enum MethodError {
    /// The method was empty.
    #[error("request method must not be empty")]
    Empty,
    /// The method contained invalid characters.
    #[error("invalid request method: {0}")]
    Invalid(String),
}

#[cfg(test)]
mod tests {
    use super::RequestMethod;

    #[test]
    fn known_methods_are_uppercased() {
        assert_eq!(
            RequestMethod::parse("get").expect("valid method"),
            RequestMethod::get()
        );
    }

    #[test]
    fn custom_methods_are_preserved() {
        let method = RequestMethod::parse("PURGE").expect("valid method");
        assert_eq!(method.as_str(), "PURGE");
    }

    #[test]
    fn invalid_methods_are_rejected() {
        assert!(RequestMethod::parse("").is_err());
        assert!(RequestMethod::parse("GET POST").is_err());
    }

    #[test]
    fn any_is_detected() {
        assert!(RequestMethod::any().is_any());
        assert!(!RequestMethod::get().is_any());
    }
}
