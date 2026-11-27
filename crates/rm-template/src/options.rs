// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use rm_core::ports::{Clock, Rng, SystemClock, SystemRng};

/// Default maximum template size in bytes (unlimited).
pub const DEFAULT_MAX_TEMPLATE_SIZE: usize = usize::MAX;
/// Default maximum rendered result size in bytes (8 MiB).
pub const DEFAULT_MAX_OUTPUT_SIZE: usize = 8 * 1024 * 1024;
/// Default maximum number of cached templates.
pub const DEFAULT_MAX_CACHE_ENTRIES: u64 = 1000;

/// Resource limits applied to templates.
#[derive(Clone, Debug)]
pub struct TemplateLimits {
    /// Maximum template source size in bytes. Defaults to unlimited.
    pub max_template_size: usize,
    /// Maximum rendered result size in bytes.
    pub max_output_size: usize,
    /// Best-effort rendering deadline in milliseconds. `None` disables it.
    pub max_render_time_ms: Option<u64>,
}

impl Default for TemplateLimits {
    fn default() -> Self {
        Self {
            max_template_size: DEFAULT_MAX_TEMPLATE_SIZE,
            max_output_size: DEFAULT_MAX_OUTPUT_SIZE,
            max_render_time_ms: None,
        }
    }
}

/// Templating mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TemplatingMode {
    /// Templating is disabled.
    Disabled,
    /// Only responses with the `response-template` transformer are processed.
    #[default]
    Local,
    /// All responses are processed.
    Global,
}

impl TemplatingMode {
    /// Creates a mode from Rmock configuration values.
    pub fn from_config(enabled: bool, global: bool) -> Self {
        if !enabled {
            Self::Disabled
        } else if global {
            Self::Global
        } else {
            Self::Local
        }
    }

    /// Returns true when templating is active for a response.
    pub fn applies_to(self, transformer_names: &[String]) -> bool {
        match self {
            Self::Disabled => false,
            Self::Global => true,
            Self::Local => transformer_names
                .iter()
                .any(|name| name == crate::RESPONSE_TEMPLATE_TRANSFORMER),
        }
    }
}

/// Options controlling a [`crate::TemplateEngine`].
#[derive(Clone)]
pub struct TemplateOptions {
    /// Maximum number of compiled templates retained. `Some(0)` disables the
    /// cache; `None` means unbounded.
    pub max_cache_entries: Option<u64>,
    /// Case-insensitive regexes permitting `systemValue` keys.
    ///
    /// An empty list matches Java's default of `rmock.*`.
    pub permitted_system_keys: Vec<String>,
    /// HTML-escape `{{var}}` expressions. Triple braces are always raw.
    pub escaping_enabled: bool,
    /// Resource limits.
    pub limits: TemplateLimits,
    /// Random source used by random helpers.
    pub rng: Arc<dyn Rng>,
    /// Clock used by date/time helpers.
    pub clock: Arc<dyn Clock>,
}

impl Default for TemplateOptions {
    fn default() -> Self {
        Self {
            max_cache_entries: Some(DEFAULT_MAX_CACHE_ENTRIES),
            permitted_system_keys: Vec::new(),
            escaping_enabled: true,
            limits: TemplateLimits::default(),
            rng: Arc::new(SystemRng::new()),
            clock: Arc::new(SystemClock),
        }
    }
}

impl std::fmt::Debug for TemplateOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TemplateOptions")
            .field("max_cache_entries", &self.max_cache_entries)
            .field("permitted_system_keys", &self.permitted_system_keys)
            .field("escaping_enabled", &self.escaping_enabled)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// Options for response definition transformation.
#[derive(Clone, Debug)]
pub struct ResponseTemplateOptions {
    /// Templating mode.
    pub mode: TemplatingMode,
    /// Directory containing `__files`.
    pub files_root: std::path::PathBuf,
    /// Engine options.
    pub engine: TemplateOptions,
}

impl Default for ResponseTemplateOptions {
    fn default() -> Self {
        Self {
            mode: TemplatingMode::Local,
            files_root: std::path::PathBuf::from("__files"),
            engine: TemplateOptions::default(),
        }
    }
}
