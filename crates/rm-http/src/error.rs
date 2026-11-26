// SPDX-License-Identifier: Apache-2.0

use std::io;

use thiserror::Error;

use rm_core::error::Error as DomainError;

/// Error used to close a connection when a response fault is injected.
#[derive(Debug, Error)]
#[error("injected response fault: {0}")]
pub struct FaultError(pub String);

impl FaultError {
    /// Creates a fault error.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Errors produced while starting or running the HTTP server.
#[derive(Debug, Error)]
pub enum HttpServerError {
    /// The listener or socket failed.
    #[error("HTTP listener error: {0}")]
    Io(#[from] io::Error),

    /// The supplied options are invalid.
    #[error("invalid HTTP server options: {0}")]
    InvalidOptions(String),

    /// HTTPS was requested without a TLS configuration.
    #[error("HTTPS was requested but no TLS configuration was supplied")]
    MissingTlsConfig,

    /// A listener task failed or panicked.
    #[error("HTTP listener task failed: {0}")]
    Task(String),

    /// Graceful shutdown timed out.
    #[error("HTTP server shutdown timed out")]
    ShutdownTimeout,

    /// A domain error escaped the request path.
    #[error("request handling failed: {0}")]
    Domain(#[from] DomainError),
}
