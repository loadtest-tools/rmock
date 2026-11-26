// SPDX-License-Identifier: Apache-2.0

//! Messaging errors and validation helpers.

use rm_core::{Error, ErrorDetail, Errors};
use thiserror::Error;

/// Error produced while parsing, validating or processing messages.
#[derive(Debug, Error)]
pub enum MessagingError {
    /// Invalid input that maps to a Rmock 422 response.
    #[error("invalid input")]
    InvalidInput(Errors),

    /// A resource was not found.
    #[error(transparent)]
    NotFound(#[from] Error),

    /// A resource already exists.
    #[error("conflict: {0}")]
    Conflict(String),

    /// An internal messaging failure.
    #[error("{0}")]
    Internal(String),
}

impl MessagingError {
    /// Creates a validation error with a source pointer and title.
    pub fn validation(pointer: impl Into<String>, message: impl Into<String>) -> Self {
        let pointer = pointer.into();
        let message = message.into();
        Self::InvalidInput(Errors::new(vec![
            ErrorDetail::new(10, message).with_source(pointer),
        ]))
    }

    /// Creates a validation error with only a title.
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidInput(Errors::single(10, message))
    }

    /// Creates a not-found error.
    pub fn not_found(message: impl Into<String>) -> Self {
        Self::NotFound(Error::NotFound(Errors::single(20, message)))
    }

    /// Creates a conflict error.
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::Conflict(message.into())
    }

    /// Converts the error into the admin API error type.
    pub fn into_admin_error(self) -> Error {
        match self {
            Self::InvalidInput(errors) => Error::InvalidInput(errors),
            Self::NotFound(error) => error,
            Self::Conflict(message) => Error::Conflict(Errors::single(409, message)),
            Self::Internal(message) => Error::Internal(rm_core::InternalError::new(message)),
        }
    }
}

pub(crate) fn required_string(
    value: Option<&serde_json::Value>,
    pointer: &str,
) -> Result<String, MessagingError> {
    match value {
        Some(serde_json::Value::String(value)) => Ok(value.clone()),
        Some(_) => Err(MessagingError::validation(
            pointer,
            format!("{pointer} must be a string"),
        )),
        None => Err(MessagingError::validation(
            pointer,
            format!("{pointer} is required"),
        )),
    }
}

pub(crate) fn required_pointer(field: &str) -> MessagingError {
    MessagingError::validation(field, format!("{field} is required"))
}

#[cfg(test)]
mod tests {
    use super::MessagingError;

    #[test]
    fn validation_error_pointer_and_title() {
        let error = MessagingError::validation("message", "message is required");
        let json = serde_json::to_value(error.into_admin_error().errors().cloned().unwrap())
            .expect("json");
        assert_eq!(
            json,
            serde_json::json!({
                "errors": [{
                    "code": 10,
                    "source": { "pointer": "message" },
                    "title": "message is required"
                }]
            })
        );
    }
}
