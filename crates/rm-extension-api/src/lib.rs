// SPDX-License-Identifier: Apache-2.0

//! Stable, versioned public extension API for the Rmock Rust port.
//!
//! Extensions are native Rust types linked into the server. The API is
//! deliberately independent of `rm-engine`, `rm-admin` and `rm-http` so that
//! those crates can depend on it without creating cycles. Java SPI, JAR
//! loading and classpath scanning are intentionally not supported.
//!
//! ```
//! use rm_extension_api::{Extension, ExtensionError, ExtensionName};
//!
//! struct Demo {
//!     name: ExtensionName,
//! }
//!
//! impl Extension for Demo {
//!     fn name(&self) -> &ExtensionName {
//!         &self.name
//!     }
//! }
//! ```

mod registry;
mod traits;
mod types;

pub use registry::{ExtensionRegistry, extension_name};
pub use traits::{
    AdminApiExtension, AdminRequestFilter, AdminRequestFilterV2, Extension, ExtensionFactory,
    GlobalSettingsListener, JsonParameters, MappingsLoaderExtension, MatcherParameters,
    PostServeAction, RecorderServeEventTransformer, RequestFilter, RequestFilterV2,
    RequestMatcherExtension, RequestPatternView, ResponseDefinitionTransformer,
    ResponseDefinitionTransformerV2, ResponseTransformer, ResponseTransformerV2,
    ServeEventListener, StubLifecycleListener, StubMappingTransformer, StubRequestFilter,
    StubRequestFilterV2, TemplateModelDataProvider, WebhookTransformer, parse_post_serve_actions,
    parse_serve_event_listeners,
};
pub use types::{
    AdminApiContext, AdminRoute, AdminRouteHandler, EXTENSION_API_VERSION, ExtensionCapabilities,
    ExtensionError, ExtensionName, ExtensionServices, MatcherOutcome, PostServeActionDefinition,
    RequestFilterAction, ServeEvent, ServeEventListenerDefinition, ServeEventPhase, ServeEventSink,
    SubEvent, WebhookDefinition,
};

/// Extension parameters are JSON objects, matching Java `Parameters`.
pub use rm_core::Parameters;

/// Template helper provider trait implemented by extensions.
pub use rm_template::TemplateHelperProvider;
/// Handlebars re-export used by template helper providers.
pub use rm_template::handlebars;

/// Channel provider driver trait used to register custom channel providers.
pub use rm_messaging::ChannelProviderDriver;
/// Inbound message sink used by channel provider drivers.
pub use rm_messaging::InboundMessageSink;
/// Message action transformer context.
pub use rm_messaging::MessageActionContext;
/// Message action transformer trait boundary shared with the messaging crate.
pub use rm_messaging::MessageActionTransformer;
/// Message validator used by channel provider drivers.
pub use rm_messaging::MessageValidator;

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-extension-api";

/// Returns the human-readable crate name.
pub const fn crate_name() -> &'static str {
    CRATE_NAME
}
