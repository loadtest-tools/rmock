// SPDX-License-Identifier: Apache-2.0

//! Public extension traits.

use std::sync::Arc;

use rm_core::{GlobalSettings, Metadata, Parameters, Request, Response, ResponseDefinition};
use rm_matching::RequestPattern;
use rm_store::StubMapping;
use serde_json::Map;

use crate::types::{
    AdminRoute, ExtensionError, ExtensionName, ExtensionServices, MatcherOutcome,
    PostServeActionDefinition, RequestFilterAction, ServeEvent, ServeEventListenerDefinition,
    ServeEventPhase, WebhookDefinition,
};

/// The base extension trait. Every extension has a unique name and an
/// optional start/stop lifecycle.
///
/// Extensions expose additional capabilities through the `as_*` accessors. A
/// single extension may implement several traits; the registry invokes each
/// facet in registration order.
pub trait Extension: Send + Sync {
    /// Returns the unique extension name.
    fn name(&self) -> &ExtensionName;

    /// Starts the extension. Errors fail server startup.
    fn start(&self, _services: &ExtensionServices) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Stops the extension. Called once during idempotent shutdown.
    fn stop(&self) {}

    /// Returns the response transformer facet, when implemented.
    fn as_response_transformer(&self) -> Option<&dyn ResponseTransformer> {
        None
    }

    /// Returns the v2 response transformer facet, when implemented.
    fn as_response_transformer_v2(&self) -> Option<&dyn ResponseTransformerV2> {
        None
    }

    /// Returns the response definition transformer facet, when implemented.
    fn as_response_definition_transformer(&self) -> Option<&dyn ResponseDefinitionTransformer> {
        None
    }

    /// Returns the v2 response definition transformer facet, when implemented.
    fn as_response_definition_transformer_v2(
        &self,
    ) -> Option<&dyn ResponseDefinitionTransformerV2> {
        None
    }

    /// Returns the stub mapping transformer facet, when implemented.
    fn as_stub_mapping_transformer(&self) -> Option<&dyn StubMappingTransformer> {
        None
    }

    /// Returns the request filter facet, when implemented.
    fn as_request_filter(&self) -> Option<&dyn RequestFilter> {
        None
    }

    /// Returns the v2 request filter facet, when implemented.
    fn as_request_filter_v2(&self) -> Option<&dyn RequestFilterV2> {
        None
    }

    /// Returns the stub request filter facet, when implemented.
    fn as_stub_request_filter(&self) -> Option<&dyn StubRequestFilter> {
        None
    }

    /// Returns the v2 stub request filter facet, when implemented.
    fn as_stub_request_filter_v2(&self) -> Option<&dyn StubRequestFilterV2> {
        None
    }

    /// Returns the admin request filter facet, when implemented.
    fn as_admin_request_filter(&self) -> Option<&dyn AdminRequestFilter> {
        None
    }

    /// Returns the v2 admin request filter facet, when implemented.
    fn as_admin_request_filter_v2(&self) -> Option<&dyn AdminRequestFilterV2> {
        None
    }

    /// Returns the serve event listener facet, when implemented.
    fn as_serve_event_listener(&self) -> Option<&dyn ServeEventListener> {
        None
    }

    /// Returns the post-serve action facet, when implemented.
    fn as_post_serve_action(&self) -> Option<&dyn PostServeAction> {
        None
    }

    /// Returns the stub lifecycle listener facet, when implemented.
    fn as_stub_lifecycle_listener(&self) -> Option<&dyn StubLifecycleListener> {
        None
    }

    /// Returns the template helper provider facet, when implemented.
    fn as_template_helper_provider(&self) -> Option<&dyn rm_template::TemplateHelperProvider> {
        None
    }

    /// Returns the template model data provider facet, when implemented.
    fn as_template_model_data_provider(&self) -> Option<&dyn TemplateModelDataProvider> {
        None
    }

    /// Returns the custom request matcher facet, when implemented.
    fn as_request_matcher(&self) -> Option<&dyn RequestMatcherExtension> {
        None
    }

    /// Returns the admin API extension facet, when implemented.
    fn as_admin_api_extension(&self) -> Option<&dyn AdminApiExtension> {
        None
    }

    /// Returns the mappings loader facet, when implemented.
    fn as_mappings_loader(&self) -> Option<&dyn MappingsLoaderExtension> {
        None
    }

    /// Returns the global settings listener facet, when implemented.
    fn as_global_settings_listener(&self) -> Option<&dyn GlobalSettingsListener> {
        None
    }

    /// Returns the recorder serve event transformer facet, when implemented.
    fn as_recorder_serve_event_transformer(&self) -> Option<&dyn RecorderServeEventTransformer> {
        None
    }

    /// Returns the message action transformer facet, when implemented.
    fn as_message_action_transformer(&self) -> Option<&dyn rm_messaging::MessageActionTransformer> {
        None
    }

    /// Returns the channel provider driver facet, when implemented.
    fn as_channel_provider_driver(&self) -> Option<&dyn rm_messaging::ChannelProviderDriver> {
        None
    }

    /// Returns the webhook transformer facet, when implemented.
    fn as_webhook_transformer(&self) -> Option<&dyn WebhookTransformer> {
        None
    }
}

/// Creates extensions from the runtime services.
pub trait ExtensionFactory: Send + Sync {
    /// Creates zero or more extensions.
    fn create(
        &self,
        services: &ExtensionServices,
    ) -> Result<Vec<Arc<dyn Extension>>, ExtensionError>;
}

/// Transforms a rendered response (v1).
pub trait ResponseTransformer: Send + Sync {
    /// Returns true when the transformer applies to every response.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Transforms a response.
    fn transform(&self, response: Response, event: &ServeEvent)
    -> Result<Response, ExtensionError>;
}

/// Transforms a rendered response with parameters (v2).
pub trait ResponseTransformerV2: Send + Sync {
    /// Returns true when the transformer applies to every response.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Transforms a response.
    fn transform(
        &self,
        response: Response,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<Response, ExtensionError>;
}

/// Transforms a response definition before rendering (v1).
pub trait ResponseDefinitionTransformer: Send + Sync {
    /// Returns true when the transformer applies to every response.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Transforms a response definition.
    fn transform(
        &self,
        definition: ResponseDefinition,
        request: &Request,
        event: &ServeEvent,
    ) -> Result<ResponseDefinition, ExtensionError>;
}

/// Transforms a response definition with parameters (v2).
pub trait ResponseDefinitionTransformerV2: Send + Sync {
    /// Returns true when the transformer applies to every response.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Transforms a response definition.
    fn transform(
        &self,
        definition: ResponseDefinition,
        request: &Request,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<ResponseDefinition, ExtensionError>;
}

/// Transforms a stub mapping, typically during recording.
pub trait StubMappingTransformer: Send + Sync {
    /// Returns true when the transformer applies without being requested.
    fn apply_globally(&self) -> bool {
        true
    }

    /// Transforms the mapping.
    fn transform(
        &self,
        mapping: StubMapping,
        parameters: &Parameters,
        event: Option<&ServeEvent>,
    ) -> Result<StubMapping, ExtensionError>;
}

/// Filters requests before routing (v1).
pub trait RequestFilter: Send + Sync {
    /// Applies the filter.
    fn filter(&self, request: &Request) -> Result<RequestFilterAction, ExtensionError>;

    /// Returns true when the filter applies to admin requests.
    fn apply_to_admin(&self) -> bool {
        true
    }

    /// Returns true when the filter applies to stub requests.
    fn apply_to_stubs(&self) -> bool {
        true
    }
}

/// Filters requests before routing with parameters (v2).
pub trait RequestFilterV2: Send + Sync {
    /// Applies the filter.
    fn filter(
        &self,
        request: &Request,
        parameters: &Parameters,
    ) -> Result<RequestFilterAction, ExtensionError>;

    /// Returns true when the filter applies to admin requests.
    fn apply_to_admin(&self) -> bool {
        true
    }

    /// Returns true when the filter applies to stub requests.
    fn apply_to_stubs(&self) -> bool {
        true
    }
}

/// Marker for filters that target stub requests only.
pub trait StubRequestFilter: RequestFilter {
    /// Stub filters never run for admin requests.
    fn apply_to_admin(&self) -> bool {
        false
    }

    /// Stub filters run for stub requests.
    fn apply_to_stubs(&self) -> bool {
        true
    }
}

/// Marker for v2 filters that target stub requests only.
pub trait StubRequestFilterV2: RequestFilterV2 {
    /// Stub filters never run for admin requests.
    fn apply_to_admin(&self) -> bool {
        false
    }

    /// Stub filters run for stub requests.
    fn apply_to_stubs(&self) -> bool {
        true
    }
}

/// Marker for filters that target admin requests only.
pub trait AdminRequestFilter: RequestFilter {
    /// Admin filters run for admin requests.
    fn apply_to_admin(&self) -> bool {
        true
    }

    /// Admin filters never run for stub requests.
    fn apply_to_stubs(&self) -> bool {
        false
    }
}

/// Marker for v2 filters that target admin requests only.
pub trait AdminRequestFilterV2: RequestFilterV2 {
    /// Admin filters run for admin requests.
    fn apply_to_admin(&self) -> bool {
        true
    }

    /// Admin filters never run for stub requests.
    fn apply_to_stubs(&self) -> bool {
        false
    }
}

/// Listens to serve event lifecycle phases.
pub trait ServeEventListener: Send + Sync {
    /// Dispatches a phase event. Override either this method or the phase
    /// methods below.
    fn on_event(
        &self,
        phase: ServeEventPhase,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        match phase {
            ServeEventPhase::BeforeMatch => self.before_match(event, parameters),
            ServeEventPhase::AfterMatch => self.after_match(event, parameters),
            ServeEventPhase::BeforeResponseSent => self.before_response_sent(event, parameters),
            ServeEventPhase::AfterComplete => self.after_complete(event, parameters),
        }
    }

    /// Called before matching.
    fn before_match(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Called after a stub has matched.
    fn after_match(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Called before the response is sent.
    fn before_response_sent(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Called after the response has been served.
    fn after_complete(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Returns true when the listener is invoked for every serve event.
    fn apply_globally(&self) -> bool {
        true
    }
}

/// Performs an action after a response has been served.
///
/// This is the legacy Java `PostServeAction` counterpart.
pub trait PostServeAction: Send + Sync {
    /// Returns true when the action applies to every serve event.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Performs the action for a per-stub reference.
    fn do_action(&self, event: &ServeEvent, parameters: &Parameters) -> Result<(), ExtensionError>;

    /// Performs the action for a global reference.
    fn do_global_action(&self, _event: &ServeEvent) -> Result<(), ExtensionError> {
        Ok(())
    }
}

/// Listens to stub mapping lifecycle changes.
pub trait StubLifecycleListener: Send + Sync {
    /// Called before a stub is created. May replace the mapping.
    fn before_create(&self, mapping: StubMapping) -> Result<StubMapping, ExtensionError> {
        Ok(mapping)
    }

    /// Called after a stub was created.
    fn after_create(&self, _mapping: &StubMapping) {}

    /// Called before a stub is edited. May replace the new mapping.
    fn before_edit(
        &self,
        _old: &StubMapping,
        mapping: StubMapping,
    ) -> Result<StubMapping, ExtensionError> {
        Ok(mapping)
    }

    /// Called after a stub was edited.
    fn after_edit(&self, _old: &StubMapping, _new: &StubMapping) {}

    /// Called before a stub is removed.
    fn before_remove(&self, _mapping: &StubMapping) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Called after a stub was removed.
    fn after_remove(&self, _mapping: &StubMapping) {}

    /// Called before all stubs are reset.
    fn before_reset(&self) -> Result<(), ExtensionError> {
        Ok(())
    }

    /// Called after all stubs were reset.
    fn after_reset(&self) {}
}

/// Provides additional template model data for a serve event.
pub trait TemplateModelDataProvider: Send + Sync {
    /// Returns additional top-level model keys.
    fn provide(&self, event: &ServeEvent)
    -> Result<Map<String, serde_json::Value>, ExtensionError>;
}

/// Custom request matcher.
pub trait RequestMatcherExtension: Send + Sync {
    /// Matches a request against the supplied parameters.
    fn matches(&self, request: &Request, parameters: &Parameters) -> MatcherOutcome;
}

/// Contributes admin API routes.
pub trait AdminApiExtension: Send + Sync {
    /// Returns routes relative to `/__admin`.
    fn routes(&self) -> Vec<AdminRoute>;
}

/// Loads additional stub mappings at startup.
pub trait MappingsLoaderExtension: Send + Sync {
    /// Loads mappings.
    fn load(&self) -> Result<Vec<StubMapping>, ExtensionError>;
}

/// Listens to global settings changes.
pub trait GlobalSettingsListener: Send + Sync {
    /// Called before settings are replaced.
    fn before_settings_updated(&self, _old: &GlobalSettings, _new: &GlobalSettings) {}

    /// Called after settings were replaced.
    fn after_settings_updated(&self, _old: &GlobalSettings, _new: &GlobalSettings) {}
}

/// Transforms serve events before recording.
pub trait RecorderServeEventTransformer: Send + Sync {
    /// Returns the transformed event, or `None` to drop it.
    fn transform(&self, event: ServeEvent) -> Result<Option<ServeEvent>, ExtensionError>;
}

/// Transforms a webhook definition before templating.
pub trait WebhookTransformer: Send + Sync {
    /// Transforms the definition.
    fn transform(
        &self,
        event: &ServeEvent,
        definition: WebhookDefinition,
    ) -> Result<WebhookDefinition, ExtensionError>;
}

/// Parses per-stub listener definitions from a stub mapping.
pub fn parse_serve_event_listeners(
    definitions: &[serde_json::Value],
) -> Vec<ServeEventListenerDefinition> {
    definitions
        .iter()
        .filter_map(
            |value| match ServeEventListenerDefinition::from_json(value) {
                Ok(definition) => Some(definition),
                Err(error) => {
                    tracing::warn!(%error, "ignoring invalid serve event listener definition");
                    None
                }
            },
        )
        .collect()
}

/// Parses per-stub post-serve action definitions from a stub mapping.
pub fn parse_post_serve_actions(
    definitions: &[serde_json::Value],
) -> Vec<PostServeActionDefinition> {
    definitions
        .iter()
        .filter_map(|value| match PostServeActionDefinition::from_json(value) {
            Ok(definition) => Some(definition),
            Err(error) => {
                tracing::warn!(%error, "ignoring invalid post-serve action definition");
                None
            }
        })
        .collect()
}

/// Convenience alias used by extensions that accept arbitrary metadata.
pub type JsonParameters = Metadata;

/// Convenience alias used by request matcher extensions.
pub type MatcherParameters = Metadata;

/// Convenience alias used by response matcher extensions.
pub type RequestPatternView = RequestPattern;
