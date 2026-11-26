// SPDX-License-Identifier: Apache-2.0

use thiserror::Error;

/// Errors produced while parsing or validating URL primitives.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum UrlError {
    /// The URL could not be parsed by the underlying URL parser.
    #[error("invalid URL: {0}")]
    Parse(String),

    /// The scheme was empty or contained invalid characters.
    #[error("invalid scheme: {0}")]
    InvalidScheme(String),

    /// The host was empty or invalid.
    #[error("invalid host: {0}")]
    InvalidHost(String),

    /// The host part was missing from an absolute URL.
    #[error("absolute URL has no host: {0}")]
    MissingHost(String),

    /// The path contained invalid characters.
    #[error("invalid path: {0}")]
    InvalidPath(String),

    /// The query string was invalid.
    #[error("invalid query: {0}")]
    InvalidQuery(String),
}

impl From<url::ParseError> for UrlError {
    fn from(value: url::ParseError) -> Self {
        Self::Parse(value.to_string())
    }
}
