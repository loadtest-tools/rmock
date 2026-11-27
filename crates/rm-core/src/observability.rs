// SPDX-License-Identifier: Apache-2.0

use thiserror::Error;
use tracing_subscriber::{EnvFilter, fmt};

use crate::ports::Notifier;

/// Tracing initialisation options.
#[derive(Clone, Debug, Default)]
pub struct TracingOptions {
    /// Explicit filter expression.
    pub filter: Option<String>,
}

impl TracingOptions {
    /// Sets an explicit filter expression.
    #[must_use]
    pub fn with_filter(mut self, filter: impl Into<String>) -> Self {
        self.filter = Some(filter.into());
        self
    }

    fn default_filter(&self) -> &'static str {
        "rm_core=info,rm_url=info,rm_matching=info,rm_engine=info,rm_http=info,rm_server=info,rmock=info,warn"
    }
}

/// Tracing initialisation error.
#[derive(Debug, Error)]
pub enum TracingInitError {
    /// A global subscriber was already installed.
    #[error("tracing subscriber is already initialised: {0}")]
    AlreadyInitialised(String),
    /// The configured filter was invalid.
    #[error("invalid tracing filter: {0}")]
    InvalidFilter(String),
}

/// Initialises the global tracing subscriber with explicit options.
pub fn init_tracing_with(options: TracingOptions) -> Result<(), TracingInitError> {
    let expression = options
        .filter
        .as_deref()
        .unwrap_or_else(|| options.default_filter());
    let filter = EnvFilter::try_new(expression)
        .map_err(|error| TracingInitError::InvalidFilter(error.to_string()))?;

    fmt()
        .with_env_filter(filter)
        .with_target(true)
        .try_init()
        .map_err(|error| TracingInitError::AlreadyInitialised(error.to_string()))
}

/// Initialises the global tracing subscriber with the default filter.
pub fn init_tracing() -> Result<(), TracingInitError> {
    init_tracing_with(TracingOptions::default())
}

/// Notifier that forwards messages to `tracing`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TracingNotifier;

impl TracingNotifier {
    /// Creates a notifier.
    pub fn new() -> Self {
        Self
    }
}

impl Notifier for TracingNotifier {
    fn info(&self, message: &str) {
        tracing::info!(target: "rmock", "{message}");
    }

    fn error(&self, message: &str, error: Option<&(dyn std::error::Error + 'static)>) {
        match error {
            Some(error) => tracing::error!(target: "rmock", error = %error, "{message}"),
            None => tracing::error!(target: "rmock", "{message}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::TracingNotifier;
    use crate::ports::Notifier;

    #[test]
    fn notifier_can_be_created_without_a_subscriber() {
        let notifier = TracingNotifier::new();
        notifier.info("test message");
        notifier.error("test error", None);
    }
}
