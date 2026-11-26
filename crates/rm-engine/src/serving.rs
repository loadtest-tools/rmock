// SPDX-License-Identifier: Apache-2.0

use std::{sync::Arc, time::Instant};

use rm_core::{
    ChannelKind, Entity, GlobalSettingsStore, Parameters, Request, Response, ResponseDefinition,
    Timing,
};
use rm_extension_api::{
    ExtensionError, ExtensionRegistry, ServeEvent as ApiServeEvent, ServeEventPhase,
    parse_post_serve_actions, parse_serve_event_listeners,
};
use rm_matching::{Candidate, CustomMatcherRegistry, select_best_with};
use rm_messaging::MessagingService;
use rm_store::{StoreError, StubMappingService};
use rm_template::ResponseTemplateTransformer;
use uuid::Uuid;

use crate::{
    extensions::{ExtensionMatcherRegistry, to_api_event},
    filters::{StubRequestFilter, StubRequestFilterAction},
    journal::{Journal, ServeEvent, SubEvent},
    proxy::ProxyResponseRenderer,
    recording::Recorder,
    response::{ResponseRenderer, StubDebugInfo},
    scenarios::Scenarios,
};

/// Coordinates stub matching, scenarios, response rendering and journaling.
pub struct StubEngine {
    service: Arc<StubMappingService>,
    journal: Arc<Journal>,
    scenarios: Arc<Scenarios>,
    renderer: Arc<ResponseRenderer>,
    filters: Vec<Arc<dyn StubRequestFilter>>,
    proxy: Option<Arc<ProxyResponseRenderer>>,
    recorder: Option<Arc<Recorder>>,
    templating: Option<Arc<ResponseTemplateTransformer>>,
    messaging: Option<Arc<MessagingService>>,
    extensions: Option<Arc<ExtensionRegistry>>,
    matchers: Option<Arc<ExtensionMatcherRegistry>>,
}

impl StubEngine {
    /// Creates a stub engine.
    pub fn new(
        service: Arc<StubMappingService>,
        journal: Arc<Journal>,
        scenarios: Arc<Scenarios>,
        renderer: Arc<ResponseRenderer>,
    ) -> Self {
        Self {
            service,
            journal,
            scenarios,
            renderer,
            filters: Vec::new(),
            proxy: None,
            recorder: None,
            templating: None,
            messaging: None,
            extensions: None,
            matchers: None,
        }
    }

    /// Adds the extension registry and its custom matcher view.
    #[must_use]
    pub fn with_extensions(mut self, extensions: Arc<ExtensionRegistry>) -> Self {
        self.matchers = Some(Arc::new(ExtensionMatcherRegistry::new(Arc::clone(
            &extensions,
        ))));
        self.extensions = Some(extensions);
        self
    }

    /// Returns the extension registry, when configured.
    pub fn extensions(&self) -> Option<&Arc<ExtensionRegistry>> {
        self.extensions.as_ref()
    }

    /// Adds stub request filters applied before matching.
    #[must_use]
    pub fn with_request_filters(mut self, filters: Vec<Arc<dyn StubRequestFilter>>) -> Self {
        self.filters = filters;
        self
    }

    /// Adds the proxy response renderer.
    #[must_use]
    pub fn with_proxy_renderer(mut self, proxy: Arc<ProxyResponseRenderer>) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// Adds the response template transformer.
    #[must_use]
    pub fn with_templating(mut self, templating: Arc<ResponseTemplateTransformer>) -> Self {
        self.templating = Some(templating);
        self
    }

    /// Returns the response template transformer, when configured.
    pub fn templating(&self) -> Option<&Arc<ResponseTemplateTransformer>> {
        self.templating.as_ref()
    }

    /// Invalidates cached compiled response templates.
    pub fn invalidate_template_cache(&self) {
        if let Some(templating) = &self.templating {
            templating.invalidate_cache();
        }
    }

    /// Adds the recorder.
    #[must_use]
    pub fn with_recorder(mut self, recorder: Arc<Recorder>) -> Self {
        self.recorder = Some(recorder);
        self
    }

    /// Returns the stub mapping service.
    pub fn service(&self) -> &StubMappingService {
        &self.service
    }

    /// Returns the request journal.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    /// Returns the scenario manager.
    pub fn scenarios(&self) -> &Scenarios {
        &self.scenarios
    }

    /// Returns the proxy renderer, when configured.
    pub fn proxy(&self) -> Option<&Arc<ProxyResponseRenderer>> {
        self.proxy.as_ref()
    }

    /// Returns the recorder, when configured.
    pub fn recorder(&self) -> Option<&Arc<Recorder>> {
        self.recorder.as_ref()
    }

    /// Adds the messaging service used for HTTP-triggered message stubs.
    #[must_use]
    pub fn with_messaging(mut self, messaging: Arc<MessagingService>) -> Self {
        self.messaging = Some(messaging);
        self
    }

    /// Returns the messaging service, when configured.
    pub fn messaging(&self) -> Option<&Arc<MessagingService>> {
        self.messaging.as_ref()
    }

    /// Returns the shared global settings store.
    pub fn settings(&self) -> &Arc<GlobalSettingsStore> {
        self.renderer.settings()
    }

    /// Resets mappings, journal, scenarios and global settings.
    pub fn reset_all(&self) -> Result<(), StoreError> {
        self.service.reset()?;
        self.journal.clear();
        self.scenarios.reset_all();
        self.settings().reset();
        self.invalidate_template_cache();
        if let Some(messaging) = &self.messaging {
            messaging.reset_all();
        }
        Ok(())
    }

    /// Serves a stub request, applying filters, extensions, scenarios and
    /// recording a journal event.
    pub async fn serve(&self, mut request: Request) -> Response {
        let started = Instant::now();
        for filter in &self.filters {
            match filter.filter(&request) {
                StubRequestFilterAction::Continue(updated) => request = updated,
                StubRequestFilterAction::Stop(response) => {
                    return self.finish_early(request, response, started);
                }
            }
        }

        match self.apply_extension_filters(&request) {
            FilterOutcome::Continue(updated) => request = updated,
            FilterOutcome::Stop(response) => return self.finish_early(request, response, started),
        }

        let before_event = ApiServeEvent::new(request.clone());
        self.trigger_listeners(ServeEventPhase::BeforeMatch, &before_event, &[]);

        let snapshot = self.scenarios.snapshot();
        let stubs = self.service.all();
        let candidates = stubs.iter().map(|mapping| Candidate {
            value: mapping,
            pattern: &mapping.request,
            priority: mapping.priority_value(),
            insertion_index: mapping.insertion_index,
            allowed: self.scenarios.allowed(mapping, &snapshot),
        });
        let custom_matchers = self
            .matchers
            .as_deref()
            .map(|matchers| matchers as &dyn CustomMatcherRegistry);
        let selection = select_best_with(&request, candidates, custom_matchers);

        if let Some(mapping) = selection.matched {
            request.path_params = selection.path_params;
            let listener_definitions = parse_serve_event_listeners(&mapping.serve_event_listeners);
            let mut phase_event = ApiServeEvent {
                id: Uuid::new_v4(),
                request: request.clone(),
                stub_mapping: Some(mapping.clone()),
                response_definition: Some(mapping.response.clone()),
                response: None,
                was_matched: true,
                timing: Timing::default(),
                sub_events: Vec::new(),
            };
            self.trigger_listeners(
                ServeEventPhase::AfterMatch,
                &phase_event,
                &listener_definitions,
            );

            let debug = StubDebugInfo {
                id: mapping.id,
                name: mapping.name.clone(),
            };
            let mut response_definition = mapping.response.clone();
            let mut templating_error = None;
            let mut transformer_error = None;

            match self.apply_definition_transformers(
                &request,
                &phase_event,
                response_definition.clone(),
            ) {
                Ok(transformed) => response_definition = transformed,
                Err(error) => transformer_error = Some(error),
            }

            if transformer_error.is_none()
                && let Some(templating) = &self.templating
                && templating.applies_to(&response_definition)
            {
                match templating.transform(&response_definition, &request) {
                    Ok(transformed) => response_definition = transformed,
                    Err(error) => templating_error = Some(error),
                }
            }

            let mut response = if let Some(error) = &transformer_error {
                extension_error_response(error)
            } else if let Some(error) = &templating_error {
                Response::new(500)
                    .with_header("Content-Type", "text/plain")
                    .with_body(Entity::text(error.response_message()))
            } else if response_definition.is_proxy_response() {
                match &self.proxy {
                    Some(proxy) => proxy.render(&response_definition, &request).await,
                    None => Response::new(500)
                        .with_header("Content-Type", "text/plain")
                        .with_body(Entity::text(
                            "Proxy rendering is not configured for this server.",
                        )),
                }
            } else {
                self.renderer.render(&response_definition, Some(&debug))
            };

            phase_event.response_definition = Some(response_definition.clone());
            phase_event.response = Some(response.clone());

            if transformer_error.is_none() && templating_error.is_none() {
                match self.apply_response_transformers(
                    &phase_event,
                    response,
                    &response_definition.transformers,
                ) {
                    Ok(transformed) => response = transformed,
                    Err(error) => {
                        response = extension_error_response(&error);
                        transformer_error = Some(error);
                    }
                }
            }

            if response_definition.open_websocket_channel == Some(true) {
                response = response.with_channel(ChannelKind::WebSocket);
            } else if response_definition.open_sse_channel == Some(true) {
                response = response.with_channel(ChannelKind::Sse);
            }
            phase_event.response = Some(response.clone());
            self.trigger_listeners(
                ServeEventPhase::BeforeResponseSent,
                &phase_event,
                &listener_definitions,
            );

            if let Some(messaging) = &self.messaging {
                messaging.process_http_triggers(&request, mapping.id).await;
            }
            self.scenarios.transition(mapping);

            let process_time = started.elapsed().as_millis() as u64;
            let timing =
                Timing::from_parts(Some(response.initial_delay_ms), Some(process_time), Some(0));
            let mut serve_event = ServeEvent::matched(
                request,
                mapping.clone(),
                response_definition,
                response.clone(),
                timing,
            );
            if let Some(error) = &templating_error {
                serve_event.sub_events.push(SubEvent::new(
                    "ERROR",
                    serde_json::json!({ "message": error.response_message() }),
                ));
            }
            if let Some(error) = &transformer_error {
                serve_event.sub_events.push(SubEvent::new(
                    "ERROR",
                    serde_json::json!({ "message": error.response_message() }),
                ));
            }
            self.journal.add(serve_event.clone());
            self.run_post_serve(&serve_event);
            response
        } else if let Some(response) = self.browser_pass_through(&request).await {
            let process_time = started.elapsed().as_millis() as u64;
            let timing =
                Timing::from_parts(Some(response.initial_delay_ms), Some(process_time), Some(0));
            let definition = ResponseDefinition {
                browser_proxy_url: request.absolute_url.clone(),
                ..ResponseDefinition::default()
            };
            let event = ServeEvent::unmatched_with_response_definition(
                request,
                definition,
                response.clone(),
                timing,
            );
            self.journal.add(event.clone());
            self.run_global_after_complete(&event);
            response
        } else {
            let response = self.renderer.render_not_matched(
                "No response could be served as there are no matching stub mappings.",
            );
            let process_time = started.elapsed().as_millis() as u64;
            let timing = Timing::from_parts(Some(0), Some(process_time), Some(0));
            let event = ServeEvent::unmatched(request, response.clone(), timing);
            self.journal.add(event.clone());
            self.run_global_after_complete(&event);
            response
        }
    }

    fn finish_early(&self, request: Request, response: Response, started: Instant) -> Response {
        let process_time = started.elapsed().as_millis() as u64;
        let timing =
            Timing::from_parts(Some(response.initial_delay_ms), Some(process_time), Some(0));
        let event = ServeEvent::unmatched(request, response.clone(), timing);
        self.journal.add(event.clone());
        self.run_global_after_complete(&event);
        response
    }

    fn apply_extension_filters(&self, request: &Request) -> FilterOutcome {
        let Some(registry) = &self.extensions else {
            return FilterOutcome::Continue(request.clone());
        };
        let mut current = request.clone();
        let mut seen = std::collections::BTreeSet::new();
        for (name, filter) in registry.request_filters() {
            if !filter.apply_to_stubs() || !seen.insert(name.to_owned()) {
                continue;
            }
            match filter.filter(&current) {
                Ok(rm_extension_api::RequestFilterAction::Continue(updated)) => current = updated,
                Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                    return FilterOutcome::Stop(response);
                }
                Err(error) => {
                    tracing::warn!(extension = name, %error, "stub request filter failed");
                }
            }
        }
        for (name, filter) in registry.stub_request_filters() {
            if !seen.insert(name.to_owned()) {
                continue;
            }
            match filter.filter(&current) {
                Ok(rm_extension_api::RequestFilterAction::Continue(updated)) => current = updated,
                Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                    return FilterOutcome::Stop(response);
                }
                Err(error) => {
                    tracing::warn!(extension = name, %error, "stub request filter failed");
                }
            }
        }
        let parameters = Parameters::new();
        for (name, filter) in registry.request_filters_v2() {
            if !filter.apply_to_stubs() || !seen.insert(name.to_owned()) {
                continue;
            }
            match filter.filter(&current, &parameters) {
                Ok(rm_extension_api::RequestFilterAction::Continue(updated)) => current = updated,
                Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                    return FilterOutcome::Stop(response);
                }
                Err(error) => {
                    tracing::warn!(extension = name, %error, "stub request filter failed");
                }
            }
        }
        for (name, filter) in registry.stub_request_filters_v2() {
            if !seen.insert(name.to_owned()) {
                continue;
            }
            match filter.filter(&current, &parameters) {
                Ok(rm_extension_api::RequestFilterAction::Continue(updated)) => current = updated,
                Ok(rm_extension_api::RequestFilterAction::Stop(response)) => {
                    return FilterOutcome::Stop(response);
                }
                Err(error) => {
                    tracing::warn!(extension = name, %error, "stub request filter failed");
                }
            }
        }
        FilterOutcome::Continue(current)
    }

    fn trigger_listeners(
        &self,
        phase: ServeEventPhase,
        event: &ApiServeEvent,
        definitions: &[rm_extension_api::ServeEventListenerDefinition],
    ) {
        let Some(registry) = &self.extensions else {
            return;
        };
        let empty = Parameters::new();
        for (name, listener) in registry.serve_event_listeners() {
            if !listener.apply_globally() {
                continue;
            }
            if let Err(error) = listener.on_event(phase, event, &empty) {
                tracing::warn!(
                    extension = name,
                    phase = phase.as_str(),
                    %error,
                    "serve event listener failed"
                );
            }
        }
        for definition in definitions {
            if !definition.should_fire_for(phase) {
                continue;
            }
            let Some(extension) = registry.get(&definition.name) else {
                tracing::error!(
                    phase = phase.as_str(),
                    listener = %definition.name,
                    "No per-stub listener was found"
                );
                continue;
            };
            let Some(listener) = extension.as_serve_event_listener() else {
                tracing::error!(
                    phase = phase.as_str(),
                    listener = %definition.name,
                    "extension does not implement serve event listeners"
                );
                continue;
            };
            if listener.apply_globally() {
                continue;
            }
            if let Err(error) = listener.on_event(phase, event, &definition.parameters) {
                tracing::warn!(
                    extension = %definition.name,
                    phase = phase.as_str(),
                    %error,
                    "serve event listener failed"
                );
            }
        }
    }

    fn apply_definition_transformers(
        &self,
        request: &Request,
        event: &ApiServeEvent,
        mut definition: ResponseDefinition,
    ) -> Result<ResponseDefinition, ExtensionError> {
        let Some(registry) = &self.extensions else {
            return Ok(definition);
        };
        for (name, transformer) in registry.response_definition_transformers() {
            if !applies(transformer.apply_globally(), &definition.transformers, name) {
                continue;
            }
            definition = transformer.transform(definition, request, event)?;
        }
        for (name, transformer) in registry.response_definition_transformers_v2() {
            if !applies(transformer.apply_globally(), &definition.transformers, name) {
                continue;
            }
            let parameters = definition.transformer_parameters.clone();
            definition = transformer.transform(definition, request, event, &parameters)?;
        }
        Ok(definition)
    }

    fn apply_response_transformers(
        &self,
        event: &ApiServeEvent,
        mut response: Response,
        requested: &[String],
    ) -> Result<Response, ExtensionError> {
        let Some(registry) = &self.extensions else {
            return Ok(response);
        };
        for (name, transformer) in registry.response_transformers() {
            if !applies(transformer.apply_globally(), requested, name) {
                continue;
            }
            response = transformer.transform(response, event)?;
        }
        let parameters = event
            .response_definition
            .as_ref()
            .map(|definition| definition.transformer_parameters.clone())
            .unwrap_or_default();
        for (name, transformer) in registry.response_transformers_v2() {
            if !applies(transformer.apply_globally(), requested, name) {
                continue;
            }
            response = transformer.transform(response, event, &parameters)?;
        }
        Ok(response)
    }

    fn run_post_serve(&self, event: &ServeEvent) {
        let Some(registry) = &self.extensions else {
            return;
        };
        let api_event = to_api_event(event);
        for (name, action) in registry.post_serve_actions() {
            if !action.apply_globally() {
                continue;
            }
            if let Err(error) = action.do_global_action(&api_event) {
                tracing::warn!(extension = name, %error, "post-serve action failed");
            }
        }
        if let Some(mapping) = &event.stub_mapping {
            for definition in parse_post_serve_actions(&mapping.post_serve_actions) {
                let Some(extension) = registry.get(&definition.name) else {
                    tracing::error!(
                        action = %definition.name,
                        "No post-serve action was found"
                    );
                    continue;
                };
                let Some(action) = extension.as_post_serve_action() else {
                    tracing::error!(
                        action = %definition.name,
                        "extension does not implement post-serve actions"
                    );
                    continue;
                };
                if action.apply_globally() {
                    continue;
                }
                if let Err(error) = action.do_action(&api_event, &definition.parameters) {
                    tracing::warn!(
                        extension = %definition.name,
                        %error,
                        "post-serve action failed"
                    );
                }
            }
        }
        let listeners = event
            .stub_mapping
            .as_ref()
            .map(|mapping| parse_serve_event_listeners(&mapping.serve_event_listeners))
            .unwrap_or_default();
        self.trigger_listeners(ServeEventPhase::AfterComplete, &api_event, &listeners);
    }

    fn run_global_after_complete(&self, event: &ServeEvent) {
        let Some(registry) = &self.extensions else {
            return;
        };
        let api_event = to_api_event(event);
        for (name, action) in registry.post_serve_actions() {
            if !action.apply_globally() {
                continue;
            }
            if let Err(error) = action.do_global_action(&api_event) {
                tracing::warn!(extension = name, %error, "post-serve action failed");
            }
        }
        self.trigger_listeners(ServeEventPhase::AfterComplete, &api_event, &[]);
    }

    async fn browser_pass_through(&self, request: &Request) -> Option<Response> {
        let proxy = self.proxy.as_ref()?;
        if !request.browser_proxy_request
            || !proxy.browser_proxying_enabled()
            || !self.settings().get().proxy_pass_through
            || request.absolute_url.is_none()
        {
            return None;
        }
        proxy.render_pass_through(request).await
    }
}

#[allow(clippy::large_enum_variant)]
enum FilterOutcome {
    Continue(Request),
    Stop(Response),
}

fn applies(globally: bool, requested: &[String], name: &str) -> bool {
    globally || requested.iter().any(|value| value == name)
}

fn extension_error_response(error: &ExtensionError) -> Response {
    Response::new(500)
        .with_header("Content-Type", "text/plain")
        .with_body(Entity::text(format!("[ERROR] {error}")))
}

impl std::fmt::Debug for StubEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StubEngine")
            .field("mappings", &self.service.all().len())
            .field("journal_entries", &self.journal.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rm_core::{Request, RequestMethod, url::PathAndQuery};
    use rm_store::{StubMapping, StubMappingService};
    use rm_template::{
        ResponseTemplateOptions, ResponseTemplateTransformer, TemplateOptions, TemplatingMode,
    };
    use serde_json::json;

    use super::StubEngine;
    use crate::{
        journal::{Journal, JournalOptions},
        response::{ResponseRenderOptions, ResponseRenderer},
        scenarios::Scenarios,
    };

    fn request(path: &str) -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        )
    }

    fn mapping(path: &str, body: &str) -> StubMapping {
        StubMapping::from_json(&json!({
            "request": { "urlPath": path },
            "response": { "status": 200, "body": body }
        }))
        .expect("mapping")
    }

    fn engine(service: StubMappingService) -> StubEngine {
        StubEngine::new(
            Arc::new(service),
            Arc::new(Journal::new(JournalOptions::default())),
            Arc::new(Scenarios::new()),
            Arc::new(ResponseRenderer::new(ResponseRenderOptions::default())),
        )
    }

    fn templating_engine(service: StubMappingService, mode: TemplatingMode) -> StubEngine {
        let transformer = ResponseTemplateTransformer::new(ResponseTemplateOptions {
            mode,
            files_root: std::path::PathBuf::from("__files"),
            engine: TemplateOptions::default(),
        })
        .expect("transformer");
        StubEngine::new(
            Arc::new(service),
            Arc::new(Journal::new(JournalOptions::default())),
            Arc::new(Scenarios::new()),
            Arc::new(ResponseRenderer::new(ResponseRenderOptions::default())),
        )
        .with_templating(Arc::new(transformer))
    }

    #[tokio::test]
    async fn serves_and_journals_requests() {
        let service = StubMappingService::in_memory();
        service.add(mapping("/hello", "Hello")).expect("add");
        let engine = engine(service);

        let response = engine.serve(request("/hello")).await;
        assert_eq!(response.body.as_text(), Some("Hello"));
        assert_eq!(engine.journal().len(), 1);

        let events = engine.journal().all();
        assert!(events[0].was_matched);
        assert!(events[0].stub_mapping.is_some());
    }

    #[tokio::test]
    async fn unmatched_requests_are_journaled() {
        let engine = engine(StubMappingService::in_memory());
        let response = engine.serve(request("/missing")).await;
        assert_eq!(response.status, 404);
        assert_eq!(engine.journal().len(), 1);
        assert!(!engine.journal().all()[0].was_matched);
    }

    #[tokio::test]
    async fn templates_local_global_and_disabled_responses() {
        let service = StubMappingService::in_memory();
        service
            .add(
                StubMapping::from_json(&json!({
                    "request": { "urlPath": "/with-transformer" },
                    "response": {
                        "status": 200,
                        "body": "Hello {{request.query.name}}",
                        "transformers": ["response-template"]
                    }
                }))
                .expect("mapping"),
            )
            .expect("add");
        service
            .add(
                StubMapping::from_json(&json!({
                    "request": { "urlPath": "/without-transformer" },
                    "response": { "status": 200, "body": "Hello {{request.query.name}}" }
                }))
                .expect("mapping"),
            )
            .expect("add");

        let local = templating_engine(service.clone(), TemplatingMode::Local);
        let response = local.serve(request("/with-transformer?name=Ram")).await;
        assert_eq!(response.body.as_text(), Some("Hello Ram"));
        let response = local.serve(request("/without-transformer?name=Ram")).await;
        assert_eq!(
            response.body.as_text(),
            Some("Hello {{request.query.name}}")
        );

        let global = templating_engine(service.clone(), TemplatingMode::Global);
        let response = global.serve(request("/without-transformer?name=Ram")).await;
        assert_eq!(response.body.as_text(), Some("Hello Ram"));

        let disabled = templating_engine(service, TemplatingMode::Disabled);
        let response = disabled.serve(request("/with-transformer?name=Ram")).await;
        assert_eq!(
            response.body.as_text(),
            Some("Hello {{request.query.name}}")
        );
    }

    #[tokio::test]
    async fn templating_errors_return_500_and_add_sub_event() {
        let service = StubMappingService::in_memory();
        service
            .add(
                StubMapping::from_json(&json!({
                    "request": { "urlPath": "/broken" },
                    "response": {
                        "status": 200,
                        "body": "{{noSuchHelper 1}}",
                        "transformers": ["response-template"]
                    }
                }))
                .expect("mapping"),
            )
            .expect("add");
        let engine = templating_engine(service, TemplatingMode::Local);
        let response = engine.serve(request("/broken")).await;
        assert_eq!(response.status, 500);
        assert_eq!(
            response.headers.get_first("Content-Type"),
            Some("text/plain")
        );
        let body = response.body.as_text().expect("body");
        assert!(body.starts_with("[ERROR] "), "body was {body}");
        let event = engine.journal().all().last().expect("event").clone();
        assert!(event.sub_events.iter().any(|event| event.kind == "ERROR"));
    }

    #[tokio::test]
    async fn scenarios_advance() {
        let service = StubMappingService::in_memory();
        service
            .add(
                StubMapping::from_json(&json!({
                    "scenarioName": "flow",
                    "requiredScenarioState": "Started",
                    "newScenarioState": "Second",
                    "request": { "urlPath": "/flow" },
                    "response": { "body": "first" }
                }))
                .expect("first"),
            )
            .expect("add first");
        service
            .add(
                StubMapping::from_json(&json!({
                    "scenarioName": "flow",
                    "requiredScenarioState": "Second",
                    "request": { "urlPath": "/flow" },
                    "response": { "body": "second" }
                }))
                .expect("second"),
            )
            .expect("add second");
        let engine = engine(service);

        assert_eq!(
            engine.serve(request("/flow")).await.body.as_text(),
            Some("first")
        );
        assert_eq!(engine.scenarios().state("flow"), "Second");
        assert_eq!(
            engine.serve(request("/flow")).await.body.as_text(),
            Some("second")
        );
    }
}
