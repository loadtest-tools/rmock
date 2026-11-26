// SPDX-License-Identifier: Apache-2.0

use thiserror::Error;

/// Errors produced by template compilation, rendering and response
/// transformation.
#[derive(Debug, Error)]
pub enum TemplateError {
    /// The template source exceeded the configured size limit.
    #[error("template is too large ({size} bytes, limit {limit} bytes)")]
    TemplateTooLarge {
        /// Template size in bytes.
        size: usize,
        /// Configured limit.
        limit: usize,
    },
    /// The rendered result exceeded the configured size limit.
    #[error("rendered template is too large ({size} bytes, limit {limit} bytes)")]
    OutputTooLarge {
        /// Result size in bytes.
        size: usize,
        /// Configured limit.
        limit: usize,
    },
    /// The template could not be compiled.
    #[error("{0}")]
    Compile(String),
    /// Rendering failed.
    #[error("{0}")]
    Render(String),
    /// A template produced an invalid HTTP header value.
    #[error("rendered header '{name}' contains a line break")]
    InvalidHeader {
        /// Header name.
        name: String,
    },
    /// A body file could not be resolved or read.
    #[error("{0}")]
    File(String),
    /// A configuration value was invalid.
    #[error("{0}")]
    Configuration(String),
    /// Two model providers produced the same key.
    #[error("duplicate template model key '{0}'")]
    DuplicateModelKey(String),
    /// Rendering exceeded the configured time limit.
    #[error("template rendering exceeded the {limit_ms} ms limit")]
    Timeout {
        /// Configured limit in milliseconds.
        limit_ms: u64,
    },
}

impl TemplateError {
    /// Renders the Java-compatible error message used in a 500 response.
    pub fn response_message(&self) -> String {
        let message = self.to_string();
        if message.starts_with("[ERROR] ") {
            message
        } else {
            format!("[ERROR] {message}")
        }
    }
}

/// Result type used by this crate.
pub type TemplateResult<T> = Result<T, TemplateError>;
