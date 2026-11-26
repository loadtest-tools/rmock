// SPDX-License-Identifier: Apache-2.0

//! Adapters between the public extension API and engine-internal types.

use std::sync::Arc;

use rm_extension_api::{
    Extension, ExtensionRegistry, MatcherOutcome, ServeEvent as ApiServeEvent, ServeEventSink,
    SubEvent as ApiSubEvent,
};
use rm_matching::{CustomMatcher, CustomMatcherRegistry, DiffDescription, MatchResult};
use serde_json::Value;

use crate::{
    journal::{Journal, ServeEvent, SubEvent},
    recording::{RecorderServeEventTransformer, RecordingStubMappingTransformer},
};

/// Converts an engine serve event into the public extension DTO.
pub fn to_api_event(event: &ServeEvent) -> ApiServeEvent {
    ApiServeEvent {
        id: event.id,
        request: event.request.clone(),
        stub_mapping: event.stub_mapping.clone(),
        response_definition: event.response_definition.clone(),
        response: event.response.clone(),
        was_matched: event.was_matched,
        timing: event.timing.clone(),
        sub_events: event
            .sub_events
            .iter()
            .map(|sub_event| ApiSubEvent {
                kind: sub_event.kind.clone(),
                time_offset_nanos: sub_event.time_offset_nanos,
                data: sub_event.data.clone(),
            })
            .collect(),
    }
}

/// Converts a public extension serve event back into the engine type.
pub fn from_api_event(event: ApiServeEvent) -> ServeEvent {
    ServeEvent {
        id: event.id,
        request: event.request,
        stub_mapping: event.stub_mapping,
        response_definition: event.response_definition,
        response: event.response,
        was_matched: event.was_matched,
        timing: event.timing,
        sub_events: event
            .sub_events
            .into_iter()
            .map(|sub_event| SubEvent {
                kind: sub_event.kind,
                time_offset_nanos: sub_event.time_offset_nanos,
                data: sub_event.data,
            })
            .collect(),
    }
}

/// Journal-backed sink used by asynchronous extensions such as webhooks.
pub struct JournalServeEventSink {
    journal: Arc<Journal>,
}

impl JournalServeEventSink {
    /// Creates a sink over the supplied journal.
    pub fn new(journal: Arc<Journal>) -> Self {
        Self { journal }
    }
}

impl ServeEventSink for JournalServeEventSink {
    fn append_sub_event(&self, event_id: uuid::Uuid, sub_event: ApiSubEvent) {
        let Some(mut event) = self.journal.get(event_id) else {
            return;
        };
        event.sub_events.push(SubEvent {
            kind: sub_event.kind,
            time_offset_nanos: sub_event.time_offset_nanos,
            data: sub_event.data,
        });
        self.journal.update(event);
    }
}

struct ExtensionMatcherAdapter {
    extension: Arc<dyn Extension>,
}

impl CustomMatcher for ExtensionMatcherAdapter {
    fn matches(&self, request: &rm_core::Request, parameters: &Value) -> MatchResult {
        let Some(matcher) = self.extension.as_request_matcher() else {
            return MatchResult::no_match();
        };
        let parameters = rm_core::Metadata::from_value(parameters.clone()).unwrap_or_default();
        outcome_to_result(matcher.matches(request, &parameters))
    }
}

fn outcome_to_result(outcome: MatcherOutcome) -> MatchResult {
    let mut result = MatchResult::partial(outcome.distance);
    if let Some(detail) = outcome.detail {
        result = result.with_diff(DiffDescription::new("customMatcher").detail(detail));
    }
    result
}

/// Custom matcher registry backed by the extension registry.
pub struct ExtensionMatcherRegistry {
    registry: Arc<ExtensionRegistry>,
}

impl ExtensionMatcherRegistry {
    /// Creates a matcher registry.
    pub fn new(registry: Arc<ExtensionRegistry>) -> Self {
        Self { registry }
    }
}

impl CustomMatcherRegistry for ExtensionMatcherRegistry {
    fn get(&self, name: &str) -> Option<Arc<dyn CustomMatcher>> {
        let extension = self.registry.get(name)?;
        extension.as_request_matcher()?;
        Some(Arc::new(ExtensionMatcherAdapter {
            extension: Arc::clone(extension),
        }))
    }
}

/// Adapts a public recorder transformer to the engine recorder trait.
pub struct ExtensionRecorderServeEventTransformer {
    extension: Arc<dyn Extension>,
}

impl ExtensionRecorderServeEventTransformer {
    /// Creates an adapter for an extension implementing the recorder facet.
    pub fn new(extension: Arc<dyn Extension>) -> Self {
        Self { extension }
    }
}

impl RecorderServeEventTransformer for ExtensionRecorderServeEventTransformer {
    fn transform(&self, event: ServeEvent) -> Option<ServeEvent> {
        let Some(transformer) = self.extension.as_recorder_serve_event_transformer() else {
            return Some(event);
        };
        match transformer.transform(to_api_event(&event)) {
            Ok(Some(transformed)) => Some(from_api_event(transformed)),
            Ok(None) => None,
            Err(error) => {
                tracing::warn!(
                    extension = %self.extension.name(),
                    %error,
                    "recorder serve event transformer failed"
                );
                None
            }
        }
    }
}

/// Adapts a public stub mapping transformer to the recorder trait.
pub struct ExtensionStubMappingTransformer {
    extension: Arc<dyn Extension>,
}

impl ExtensionStubMappingTransformer {
    /// Creates an adapter for an extension implementing the transformer facet.
    pub fn new(extension: Arc<dyn Extension>) -> Self {
        Self { extension }
    }
}

impl RecordingStubMappingTransformer for ExtensionStubMappingTransformer {
    fn name(&self) -> &str {
        self.extension.name().as_str()
    }

    fn apply_globally(&self) -> bool {
        self.extension
            .as_stub_mapping_transformer()
            .is_some_and(|transformer| transformer.apply_globally())
    }

    fn transform(
        &self,
        mapping: rm_store::StubMapping,
        parameters: &rm_core::Metadata,
        serve_event: &ServeEvent,
    ) -> Result<rm_store::StubMapping, String> {
        let Some(transformer) = self.extension.as_stub_mapping_transformer() else {
            return Ok(mapping);
        };
        transformer
            .transform(mapping, parameters, Some(&to_api_event(serve_event)))
            .map_err(|error| error.to_string())
    }
}
