// SPDX-License-Identifier: Apache-2.0

use std::str::FromStr;

use thiserror::Error;
use tracing_subscriber::{EnvFilter, fmt};

use crate::ports::Notifier;

/// Tracing output format.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum LogFormat {
    /// Single-line human-readable output.
    #[default]
    Compact,
    /// Structured JSON output.
    Json,
    /// Multi-line human-readable output.
    Pretty,
}

impl LogFormat {
    /// Returns the lower-case name used by the CLI and environment.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Json => "json",
            Self::Pretty => "pretty",
        }
    }
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "compact" | "text" => Ok(Self::Compact),
            "json" => Ok(Self::Json),
            "pretty" => Ok(Self::Pretty),
            other => Err(format!(
                "unsupported log format '{other}'; expected compact, json or pretty"
            )),
        }
    }
}

/// Tracing initialisation options.
#[derive(Clone, Debug, Default)]
pub struct TracingOptions {
    /// Enables debug logging for workspace crates.
    pub verbose: bool,
    /// Output format.
    pub format: LogFormat,
    /// Explicit filter expression. `RUST_LOG` still takes precedence.
    pub filter: Option<String>,
}

impl TracingOptions {
    /// Creates compact tracing options.
    pub fn new(verbose: bool) -> Self {
        Self {
            verbose,
            ..Self::default()
        }
    }

    /// Sets the output format.
    #[must_use]
    pub fn with_format(mut self, format: LogFormat) -> Self {
        self.format = format;
        self
    }

    /// Sets an explicit filter expression.
    #[must_use]
    pub fn with_filter(mut self, filter: impl Into<String>) -> Self {
        self.filter = Some(filter.into());
        self
    }

    fn default_filter(&self) -> &'static str {
        if self.verbose {
            "rm_core=debug,rm_url=debug,rm_matching=debug,rm_engine=debug,rm_http=debug,rm_server=debug,rmock=debug,info"
        } else {
            "rm_core=info,rm_url=info,rm_matching=info,rm_engine=info,rm_http=info,rm_server=info,rmock=info,warn"
        }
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
///
/// `RUST_LOG` takes precedence over the filter supplied in `options`.
pub fn init_tracing_with(options: TracingOptions) -> Result<(), TracingInitError> {
    let filter = match EnvFilter::try_from_default_env() {
        Ok(filter) => filter,
        Err(_) => {
            let expression = options
                .filter
                .as_deref()
                .unwrap_or_else(|| options.default_filter());
            EnvFilter::try_new(expression)
                .map_err(|error| TracingInitError::InvalidFilter(error.to_string()))?
        }
    };

    let builder = fmt().with_env_filter(filter).with_target(true);
    let result = match options.format {
        LogFormat::Compact => builder.try_init(),
        LogFormat::Json => builder.json().try_init(),
        LogFormat::Pretty => builder.pretty().try_init(),
    };
    result.map_err(|error| TracingInitError::AlreadyInitialised(error.to_string()))
}

/// Initialises the global tracing subscriber.
///
/// `RUST_LOG` takes precedence. Without it, `verbose` selects debug logging
/// for the workspace crates and info logging otherwise.
pub fn init_tracing(verbose: bool) -> Result<(), TracingInitError> {
    init_tracing_with(TracingOptions::new(verbose))
}

/// Notifier that forwards messages to `tracing`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TracingNotifier {
    verbose: bool,
}

impl TracingNotifier {
    /// Creates a notifier.
    pub fn new(verbose: bool) -> Self {
        Self { verbose }
    }
}

impl Notifier for TracingNotifier {
    fn info(&self, message: &str) {
        if self.verbose {
            tracing::debug!(target: "rmock", "{message}");
        } else {
            tracing::info!(target: "rmock", "{message}");
        }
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
        let notifier = TracingNotifier::new(true);
        notifier.info("test message");
        notifier.error("test error", None);
    }
}
