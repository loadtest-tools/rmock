// SPDX-License-Identifier: Apache-2.0

//! Webhook extension for Rmock.
//!
//! The built-in extension is named `webhook` and can be referenced from
//! `serveEventListeners` or `postServeActions`. Delivery is asynchronous and
//! bounded by the configured thread pool size.

mod runtime;
mod webhooks;

pub use runtime::WebhookRuntime;
pub use webhooks::{WEBHOOK_EXTENSION_NAME, WebhookLimits, WebhookOptions, Webhooks};

/// Webhook definition type shared with the public extension API.
pub use rm_extension_api::WebhookDefinition;
/// Webhook transformer trait shared with the public extension API.
pub use rm_extension_api::WebhookTransformer;

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-webhooks";

/// Returns the human-readable crate name.
pub const fn crate_name() -> &'static str {
    CRATE_NAME
}
