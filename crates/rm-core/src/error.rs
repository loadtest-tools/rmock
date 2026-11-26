// SPDX-License-Identifier: Apache-2.0

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::url::UrlError;

/// A JSON:API-style pointer to the field that caused an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorSource {
    /// JSON pointer or parameter name.
    pub pointer: String,
}

impl ErrorSource {
    /// Creates a source pointer.
    pub fn new(pointer: impl Into<String>) -> Self {
        Self {
            pointer: pointer.into(),
        }
    }
}

/// One entry in a Rmock error response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail {
    /// Numeric Rmock error code.
    pub code: i32,
    /// Optional source pointer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ErrorSource>,
    /// Short human-readable title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Optional detail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ErrorDetail {
    /// Creates an error detail with only a code and title.
    pub fn new(code: i32, title: impl Into<String>) -> Self {
        Self {
            code,
            source: None,
            title: Some(title.into()),
            detail: None,
        }
    }

    /// Adds a detail message.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Adds a JSON pointer source.
    #[must_use]
    pub fn with_source(mut self, pointer: impl Into<String>) -> Self {
        self.source = Some(ErrorSource::new(pointer));
        self
    }
}

/// The `{ "errors": [...] }` response body used by the admin API.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Errors {
    /// Error entries.
    pub errors: Vec<ErrorDetail>,
}

impl Errors {
    /// Creates an error list from details.
    pub fn new(errors: Vec<ErrorDetail>) -> Self {
        Self { errors }
    }

    /// Creates a list with one error.
    pub fn single(code: i32, title: impl Into<String>) -> Self {
        Self::new(vec![ErrorDetail::new(code, title)])
    }

    /// Creates a list with one error and a detail.
    pub fn single_with_detail(
        code: i32,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) -> Self {
        Self::new(vec![ErrorDetail::new(code, title).with_detail(detail)])
    }

    /// Creates a list with one error and a source pointer.
    pub fn single_with_source(
        code: i32,
        pointer: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self::new(vec![ErrorDetail::new(code, title).with_source(pointer)])
    }

    /// Returns the first error detail.
    pub fn first(&self) -> Option<&ErrorDetail> {
        self.errors.first()
    }

    /// Returns true when no errors are present.
    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Error kind for upstream HTTP failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamErrorKind {
    /// Network I/O failure.
    Network,
    /// TLS failure.
    Tls,
    /// Timeout.
    Timeout,
    /// The target address was prohibited by the configured rules.
    Prohibited,
}

/// Error returned while proxying or calling an upstream service.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamError {
    /// Failure category.
    pub kind: UpstreamErrorKind,
    /// Safe, user-facing message.
    pub message: String,
}

impl UpstreamError {
    /// Creates an upstream error.
    pub fn new(kind: UpstreamErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

/// Internal error that must not expose implementation details to clients.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InternalError {
    /// Diagnostic message for logs.
    pub message: String,
}

impl InternalError {
    /// Creates an internal error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Top-level error type for admin and engine operations.
#[derive(Debug)]
pub enum Error {
    /// Request input was invalid (`InvalidParameterException` in Java).
    InvalidParameter(Errors),
    /// Request input was well-formed JSON but semantically invalid
    /// (`InvalidInputException` in Java, mapped to 422).
    InvalidInput(Errors),
    /// A resource was not found.
    NotFound(Errors),
    /// The request conflicts with current state.
    Conflict(Errors),
    /// The operation is not permitted.
    NotPermitted(Errors),
    /// The endpoint is declared but not implemented yet.
    NotImplemented(Errors),
    /// An upstream request failed.
    Upstream(UpstreamError),
    /// An internal error occurred.
    Internal(InternalError),
}

impl Error {
    /// Returns the HTTP status code for this error.
    pub fn status_code(&self) -> u16 {
        match self {
            Self::InvalidParameter(_) => 400,
            Self::InvalidInput(_) => 422,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::NotPermitted(_) => 403,
            Self::NotImplemented(_) => 501,
            Self::Upstream(upstream) => match upstream.kind {
                UpstreamErrorKind::Timeout => 504,
                UpstreamErrorKind::Network
                | UpstreamErrorKind::Tls
                | UpstreamErrorKind::Prohibited => 502,
            },
            Self::Internal(_) => 500,
        }
    }

    /// Returns the API error body, when this is a client-visible error.
    pub fn errors(&self) -> Option<&Errors> {
        match self {
            Self::InvalidParameter(errors)
            | Self::InvalidInput(errors)
            | Self::NotFound(errors)
            | Self::Conflict(errors)
            | Self::NotPermitted(errors)
            | Self::NotImplemented(errors) => Some(errors),
            Self::Upstream(_) | Self::Internal(_) => None,
        }
    }

    /// Returns a safe user-facing message.
    pub fn public_message(&self) -> String {
        match self {
            Self::InvalidParameter(_) | Self::InvalidInput(_) => "Invalid input".to_owned(),
            Self::NotFound(_) => "Not found".to_owned(),
            Self::Conflict(_) => "Conflict".to_owned(),
            Self::NotPermitted(_) => "Not permitted".to_owned(),
            Self::NotImplemented(_) => "Not implemented".to_owned(),
            Self::Upstream(upstream) => upstream.message.clone(),
            Self::Internal(_) => "Internal server error".to_owned(),
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParameter(errors)
            | Self::InvalidInput(errors)
            | Self::NotFound(errors)
            | Self::Conflict(errors)
            | Self::NotPermitted(errors)
            | Self::NotImplemented(errors) => match errors.first() {
                Some(detail) => write!(
                    formatter,
                    "{}",
                    detail
                        .title
                        .as_deref()
                        .or(detail.detail.as_deref())
                        .unwrap_or("request failed")
                ),
                None => formatter.write_str("request failed"),
            },
            Self::Upstream(upstream) => formatter.write_str(&upstream.message),
            Self::Internal(internal) => formatter.write_str(&internal.message),
        }
    }
}

impl From<ErrorDetail> for Error {
    fn from(detail: ErrorDetail) -> Self {
        Self::InvalidParameter(Errors::new(vec![detail]))
    }
}

impl From<UrlError> for Error {
    fn from(value: UrlError) -> Self {
        Self::InvalidParameter(Errors::new(vec![
            ErrorDetail::new(10, "Invalid URL").with_detail(value.to_string()),
        ]))
    }
}

impl std::error::Error for Error {}

impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::InvalidInput(Errors::new(vec![
            ErrorDetail::new(10, "Invalid JSON").with_detail(value.to_string()),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Error, ErrorDetail, Errors};

    #[test]
    fn errors_serialise_as_expected() {
        let errors = Errors::new(vec![
            ErrorDetail::new(109, "Duplicate stub mapping ID")
                .with_source("/id")
                .with_detail("already taken"),
        ]);
        let value = serde_json::to_value(&errors).expect("serialisable");

        assert_eq!(
            value,
            json!({
                "errors": [{
                    "code": 109,
                    "source": { "pointer": "/id" },
                    "title": "Duplicate stub mapping ID",
                    "detail": "already taken"
                }]
            })
        );
    }

    #[test]
    fn error_status_mapping_is_stable() {
        assert_eq!(
            Error::InvalidParameter(Errors::single(10, "bad")).status_code(),
            400
        );
        assert_eq!(
            Error::InvalidInput(Errors::single(10, "bad")).status_code(),
            422
        );
        assert_eq!(
            Error::NotFound(Errors::single(20, "missing")).status_code(),
            404
        );
        assert_eq!(
            Error::Conflict(Errors::single(30, "conflict")).status_code(),
            409
        );
        assert_eq!(
            Error::NotPermitted(Errors::single(50, "denied")).status_code(),
            403
        );
    }
}
