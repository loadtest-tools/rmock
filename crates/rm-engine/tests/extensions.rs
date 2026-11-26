// SPDX-License-Identifier: Apache-2.0

use std::sync::{Arc, Mutex};

use rm_core::{
    Parameters, Request, RequestMethod, Response, ResponseDefinition, url::PathAndQuery,
};
use rm_engine::{
    Journal, JournalOptions, ResponseRenderOptions, ResponseRenderer, Scenarios, StubEngine,
};
use rm_extension_api::{
    Extension, ExtensionError, ExtensionName, MatcherOutcome, PostServeAction, RequestFilter,
    RequestFilterAction, RequestMatcherExtension, ResponseDefinitionTransformer,
    ResponseDefinitionTransformerV2, ResponseTransformer, ResponseTransformerV2, ServeEvent,
    ServeEventListener, ServeEventPhase, StubRequestFilter,
};
use rm_store::{StubMapping, StubMappingService};
use serde_json::json;

fn name(value: &str) -> ExtensionName {
    ExtensionName::new(value).expect("name")
}

fn mapping(value: serde_json::Value) -> StubMapping {
    StubMapping::from_json(&value).expect("mapping")
}

fn request(path: &str) -> Request {
    Request::new(
        RequestMethod::post(),
        PathAndQuery::parse(path).expect("path"),
    )
}

struct Harness {
    engine: StubEngine,
    journal: Arc<Journal>,
}

fn harness(
    mappings: Vec<serde_json::Value>,
    register: impl FnOnce(&mut rm_extension_api::ExtensionRegistry),
) -> Harness {
    let service = StubMappingService::in_memory();
    for value in mappings {
        service.add(mapping(value)).expect("add mapping");
    }
    let mut registry = rm_extension_api::ExtensionRegistry::new();
    register(&mut registry);
    let journal = Arc::new(Journal::new(JournalOptions::default()));
    let engine = StubEngine::new(
        Arc::new(service),
        Arc::clone(&journal),
        Arc::new(Scenarios::new()),
        Arc::new(ResponseRenderer::new(ResponseRenderOptions::default())),
    )
    .with_extensions(Arc::new(registry));
    Harness { engine, journal }
}

struct Filter {
    name: ExtensionName,
    order: Arc<Mutex<Vec<String>>>,
    stop: bool,
}

impl Extension for Filter {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_request_filter(&self) -> Option<&dyn RequestFilter> {
        Some(self)
    }
}

impl RequestFilter for Filter {
    fn filter(&self, request: &Request) -> Result<RequestFilterAction, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(self.name.to_string());
        if self.stop {
            Ok(RequestFilterAction::Stop(Response::new(403)))
        } else {
            Ok(RequestFilterAction::Continue(
                request.clone().with_header("X-Filtered", "yes"),
            ))
        }
    }
}

#[tokio::test]
async fn request_filters_run_in_order_and_can_stop() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let harness = harness(
        vec![json!({
            "request": { "urlPath": "/filtered" },
            "response": { "status": 200, "body": "ok" }
        })],
        |registry| {
            registry
                .register(Arc::new(Filter {
                    name: name("first"),
                    order: Arc::clone(&order),
                    stop: false,
                }))
                .expect("first");
            registry
                .register(Arc::new(Filter {
                    name: name("second"),
                    order: Arc::clone(&order),
                    stop: true,
                }))
                .expect("second");
        },
    );

    let response = harness.engine.serve(request("/filtered")).await;
    assert_eq!(response.status, 403);
    assert_eq!(
        *order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec!["first", "second"]
    );
}

struct StubOnlyFilter {
    name: ExtensionName,
}

impl Extension for StubOnlyFilter {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_stub_request_filter(&self) -> Option<&dyn StubRequestFilter> {
        Some(self)
    }
}

impl RequestFilter for StubOnlyFilter {
    fn filter(&self, request: &Request) -> Result<RequestFilterAction, ExtensionError> {
        Ok(RequestFilterAction::Continue(
            request.clone().with_header("X-Stub-Only", "yes"),
        ))
    }
}

impl StubRequestFilter for StubOnlyFilter {}

#[tokio::test]
async fn marker_stub_filters_are_discovered() {
    let harness = harness(
        vec![json!({
            "request": { "urlPath": "/stub-only" },
            "response": { "status": 200, "body": "ok" }
        })],
        |registry| {
            registry
                .register(Arc::new(StubOnlyFilter {
                    name: name("stub-only"),
                }))
                .expect("filter");
        },
    );
    let response = harness.engine.serve(request("/stub-only")).await;
    assert_eq!(response.status, 200);
    assert_eq!(
        harness.journal.all()[0].request.header("X-Stub-Only"),
        Some("yes")
    );
}

struct GlobalListener {
    name: ExtensionName,
    phases: Arc<Mutex<Vec<String>>>,
}

impl Extension for GlobalListener {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_serve_event_listener(&self) -> Option<&dyn ServeEventListener> {
        Some(self)
    }
}

impl ServeEventListener for GlobalListener {
    fn on_event(
        &self,
        phase: ServeEventPhase,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        self.phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(phase.as_str().to_owned());
        Ok(())
    }
}

struct StubListener {
    name: ExtensionName,
    phases: Arc<Mutex<Vec<String>>>,
    parameters: Arc<Mutex<Vec<serde_json::Value>>>,
}

impl Extension for StubListener {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_serve_event_listener(&self) -> Option<&dyn ServeEventListener> {
        Some(self)
    }
}

impl ServeEventListener for StubListener {
    fn apply_globally(&self) -> bool {
        false
    }

    fn on_event(
        &self,
        phase: ServeEventPhase,
        _event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        self.phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(phase.as_str().to_owned());
        self.parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(parameters.as_value());
        Ok(())
    }
}

#[tokio::test]
async fn serve_event_listeners_fire_for_configured_phases() {
    let global_phases = Arc::new(Mutex::new(Vec::new()));
    let stub_phases = Arc::new(Mutex::new(Vec::new()));
    let stub_parameters = Arc::new(Mutex::new(Vec::new()));
    let harness = harness(
        vec![json!({
            "request": { "urlPath": "/phases" },
            "response": { "status": 200 },
            "serveEventListeners": [{
                "name": "stub-listener",
                "requestPhases": ["AFTER_MATCH", "AFTER_COMPLETE"],
                "parameters": { "key": "value" }
            }]
        })],
        |registry| {
            registry
                .register(Arc::new(GlobalListener {
                    name: name("global-listener"),
                    phases: Arc::clone(&global_phases),
                }))
                .expect("global");
            registry
                .register(Arc::new(StubListener {
                    name: name("stub-listener"),
                    phases: Arc::clone(&stub_phases),
                    parameters: Arc::clone(&stub_parameters),
                }))
                .expect("stub");
        },
    );

    harness.engine.serve(request("/phases")).await;
    assert_eq!(
        *global_phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![
            "BEFORE_MATCH",
            "AFTER_MATCH",
            "BEFORE_RESPONSE_SENT",
            "AFTER_COMPLETE"
        ]
    );
    assert_eq!(
        *stub_phases
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec!["AFTER_MATCH", "AFTER_COMPLETE"]
    );
    assert_eq!(
        *stub_parameters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![json!({ "key": "value" }), json!({ "key": "value" })]
    );
}

struct DefinitionTransformerV1 {
    name: ExtensionName,
    order: Arc<Mutex<Vec<String>>>,
}

impl Extension for DefinitionTransformerV1 {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_response_definition_transformer(&self) -> Option<&dyn ResponseDefinitionTransformer> {
        Some(self)
    }
}

impl ResponseDefinitionTransformer for DefinitionTransformerV1 {
    fn transform(
        &self,
        mut definition: ResponseDefinition,
        _request: &Request,
        _event: &ServeEvent,
    ) -> Result<ResponseDefinition, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("definition-v1".to_owned());
        definition.body = rm_core::Entity::text("definition-v1");
        Ok(definition)
    }
}

struct DefinitionTransformerV2 {
    name: ExtensionName,
    order: Arc<Mutex<Vec<String>>>,
}

impl Extension for DefinitionTransformerV2 {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_response_definition_transformer_v2(
        &self,
    ) -> Option<&dyn ResponseDefinitionTransformerV2> {
        Some(self)
    }
}

impl ResponseDefinitionTransformerV2 for DefinitionTransformerV2 {
    fn transform(
        &self,
        mut definition: ResponseDefinition,
        _request: &Request,
        _event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<ResponseDefinition, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!(
                "definition-v2:{}",
                parameters
                    .get("suffix")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            ));
        definition.body = rm_core::Entity::text("definition-v2");
        Ok(definition)
    }
}

struct TransformerV1 {
    name: ExtensionName,
    order: Arc<Mutex<Vec<String>>>,
}

impl Extension for TransformerV1 {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_response_transformer(&self) -> Option<&dyn ResponseTransformer> {
        Some(self)
    }
}

impl ResponseTransformer for TransformerV1 {
    fn transform(
        &self,
        mut response: Response,
        _event: &ServeEvent,
    ) -> Result<Response, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("response-v1".to_owned());
        response.body = rm_core::Entity::text("response-v1");
        Ok(response)
    }
}

struct TransformerV2 {
    name: ExtensionName,
    order: Arc<Mutex<Vec<String>>>,
}

impl Extension for TransformerV2 {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_response_transformer_v2(&self) -> Option<&dyn ResponseTransformerV2> {
        Some(self)
    }
}

impl ResponseTransformerV2 for TransformerV2 {
    fn transform(
        &self,
        mut response: Response,
        _event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<Response, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!(
                "response-v2:{}",
                parameters
                    .get("suffix")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            ));
        response.body = rm_core::Entity::text("response-v2");
        Ok(response)
    }
}

#[tokio::test]
async fn transformers_run_v1_then_v2_with_parameters() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let harness = harness(
        vec![json!({
            "request": { "urlPath": "/transform" },
            "response": {
                "status": 200,
                "body": "original",
                "transformers": ["definition-v1", "definition-v2", "response-v1", "response-v2"],
                "transformerParameters": { "suffix": "ok" }
            }
        })],
        |registry| {
            registry
                .register(Arc::new(DefinitionTransformerV1 {
                    name: name("definition-v1"),
                    order: Arc::clone(&order),
                }))
                .expect("definition-v1");
            registry
                .register(Arc::new(DefinitionTransformerV2 {
                    name: name("definition-v2"),
                    order: Arc::clone(&order),
                }))
                .expect("definition-v2");
            registry
                .register(Arc::new(TransformerV1 {
                    name: name("response-v1"),
                    order: Arc::clone(&order),
                }))
                .expect("response-v1");
            registry
                .register(Arc::new(TransformerV2 {
                    name: name("response-v2"),
                    order: Arc::clone(&order),
                }))
                .expect("response-v2");
        },
    );

    let response = harness.engine.serve(request("/transform")).await;
    assert_eq!(response.body.as_text(), Some("response-v2"));
    assert_eq!(
        *order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec![
            "definition-v1",
            "definition-v2:ok",
            "response-v1",
            "response-v2:ok"
        ]
    );
}

struct EvenMatcher {
    name: ExtensionName,
}

impl Extension for EvenMatcher {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_request_matcher(&self) -> Option<&dyn RequestMatcherExtension> {
        Some(self)
    }
}

impl RequestMatcherExtension for EvenMatcher {
    fn matches(&self, request: &Request, parameters: &Parameters) -> MatcherOutcome {
        let value = request
            .query_params
            .get_first("value")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(-1);
        let modulus = parameters
            .get("modulus")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(2);
        MatcherOutcome::of(value % modulus == 0)
    }
}

#[tokio::test]
async fn custom_matchers_use_registered_extensions_and_report_unknown_names() {
    let subject = harness(
        vec![json!({
            "request": { "customMatcher": { "name": "even", "parameters": { "modulus": 2 } } },
            "response": { "status": 200, "body": "even" }
        })],
        |registry| {
            registry
                .register(Arc::new(EvenMatcher { name: name("even") }))
                .expect("even");
        },
    );

    assert_eq!(
        subject
            .engine
            .serve(request("/x?value=2"))
            .await
            .body
            .as_text(),
        Some("even")
    );
    assert_eq!(
        subject.engine.serve(request("/x?value=3")).await.status,
        404
    );

    let unknown = harness(
        vec![json!({
            "request": { "customMatcher": { "name": "missing" } },
            "response": { "status": 200 }
        })],
        |_| {},
    );
    assert_eq!(unknown.engine.serve(request("/x")).await.status, 404);
}

struct GlobalAction {
    name: ExtensionName,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Extension for GlobalAction {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_post_serve_action(&self) -> Option<&dyn PostServeAction> {
        Some(self)
    }
}

impl PostServeAction for GlobalAction {
    fn apply_globally(&self) -> bool {
        true
    }

    fn do_action(
        &self,
        _event: &ServeEvent,
        _parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        Ok(())
    }

    fn do_global_action(&self, _event: &ServeEvent) -> Result<(), ExtensionError> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("global".to_owned());
        Ok(())
    }
}

struct StubAction {
    name: ExtensionName,
    calls: Arc<Mutex<Vec<String>>>,
}

impl Extension for StubAction {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_post_serve_action(&self) -> Option<&dyn PostServeAction> {
        Some(self)
    }
}

impl PostServeAction for StubAction {
    fn do_action(
        &self,
        _event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        self.calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(format!(
                "stub:{}",
                parameters
                    .get("key")
                    .and_then(|value| value.as_str())
                    .unwrap_or("")
            ));
        Ok(())
    }
}

#[tokio::test]
async fn post_serve_actions_run_globally_and_per_stub() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let harness = harness(
        vec![json!({
            "request": { "urlPath": "/action" },
            "response": { "status": 200 },
            "postServeActions": [{ "name": "stub-action", "parameters": { "key": "value" } }]
        })],
        |registry| {
            registry
                .register(Arc::new(GlobalAction {
                    name: name("global-action"),
                    calls: Arc::clone(&calls),
                }))
                .expect("global");
            registry
                .register(Arc::new(StubAction {
                    name: name("stub-action"),
                    calls: Arc::clone(&calls),
                }))
                .expect("stub");
        },
    );

    harness.engine.serve(request("/action")).await;
    assert_eq!(
        *calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec!["global", "stub:value"]
    );
}

struct FailingDefinitionTransformer {
    name: ExtensionName,
}

impl Extension for FailingDefinitionTransformer {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_response_definition_transformer(&self) -> Option<&dyn ResponseDefinitionTransformer> {
        Some(self)
    }
}

impl ResponseDefinitionTransformer for FailingDefinitionTransformer {
    fn transform(
        &self,
        _definition: ResponseDefinition,
        _request: &Request,
        _event: &ServeEvent,
    ) -> Result<ResponseDefinition, ExtensionError> {
        Err(ExtensionError::new("boom"))
    }
}

#[tokio::test]
async fn transformer_errors_are_isolated_and_journaled() {
    let harness = harness(
        vec![
            json!({
                "request": { "urlPath": "/boom" },
                "response": { "status": 200, "transformers": ["failing"] }
            }),
            json!({
                "request": { "urlPath": "/safe" },
                "response": { "status": 200, "body": "safe" }
            }),
        ],
        |registry| {
            registry
                .register(Arc::new(FailingDefinitionTransformer {
                    name: name("failing"),
                }))
                .expect("failing");
        },
    );

    let response = harness.engine.serve(request("/boom")).await;
    assert_eq!(response.status, 500);
    assert!(
        harness.journal.all()[0]
            .sub_events
            .iter()
            .any(|event| event.kind == "ERROR")
    );

    let response = harness.engine.serve(request("/safe")).await;
    assert_eq!(response.body.as_text(), Some("safe"));
}
