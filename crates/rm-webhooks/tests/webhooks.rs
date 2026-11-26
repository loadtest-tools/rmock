// SPDX-License-Identifier: Apache-2.0

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use async_trait::async_trait;
use rm_core::{
    Entity, NetworkAddressRules, Parameters, Request, RequestMethod, Response, UpstreamError,
    UpstreamErrorKind,
    ports::{CapturingNotifier, HttpClient, HttpError, Notifier, SystemRng},
    url::PathAndQuery,
};
use rm_extension_api::{
    Extension, ExtensionError, ExtensionName, ServeEvent, ServeEventListener, ServeEventSink,
    SubEvent, WebhookDefinition, WebhookTransformer,
};
use rm_http::{HttpClientOptions, UpstreamHttpClient};
use rm_template::{TemplateEngine, TemplateOptions};
use rm_webhooks::{WebhookLimits, WebhookOptions, Webhooks};
use serde_json::json;
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Default)]
struct RecordingSink {
    events: Mutex<HashMap<Uuid, Vec<SubEvent>>>,
}

impl RecordingSink {
    fn events(&self, id: Uuid) -> Vec<SubEvent> {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&id)
            .cloned()
            .unwrap_or_default()
    }
}

impl ServeEventSink for RecordingSink {
    fn append_sub_event(&self, event_id: Uuid, sub_event: SubEvent) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(event_id)
            .or_default()
            .push(sub_event);
    }
}

struct FakeClient {
    requests: Mutex<Vec<Request>>,
    response: Response,
    delay: Duration,
    block: Option<Arc<Notify>>,
    started: Option<Arc<Notify>>,
    failure: Option<(UpstreamErrorKind, String)>,
    deadline_failure: bool,
}

impl FakeClient {
    fn new(response: Response) -> Arc<Self> {
        Arc::new(Self {
            requests: Mutex::new(Vec::new()),
            response,
            delay: Duration::ZERO,
            block: None,
            started: None,
            failure: None,
            deadline_failure: false,
        })
    }

    fn requests(&self) -> Vec<Request> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn len(&self) -> usize {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[async_trait]
impl HttpClient for FakeClient {
    async fn execute(&self, request: Request) -> Result<Response, HttpError> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request);
        if let Some(started) = &self.started {
            started.notify_waiters();
        }
        if let Some(block) = &self.block {
            block.notified().await;
        }
        if !self.delay.is_zero() {
            tokio::time::sleep(self.delay).await;
        }
        if let Some((kind, message)) = &self.failure {
            return Err(HttpError::Upstream(UpstreamError::new(
                *kind,
                message.clone(),
            )));
        }
        if self.deadline_failure {
            return Err(HttpError::Upstream(UpstreamError::new(
                UpstreamErrorKind::Timeout,
                "timed out",
            )));
        }
        Ok(self.response.clone())
    }
}

fn event_with_path(path: &str) -> ServeEvent {
    let request = Request::new(
        RequestMethod::post(),
        PathAndQuery::parse(path).expect("path"),
    );
    ServeEvent::new(request)
}

fn options(
    http: Arc<dyn HttpClient>,
    sink: Arc<RecordingSink>,
    notifier: Arc<dyn Notifier>,
    threadpool_size: usize,
) -> WebhookOptions {
    WebhookOptions {
        http,
        template_engine: None,
        files_root: std::env::temp_dir(),
        sink,
        notifier,
        rng: Arc::new(SystemRng::new()),
        transformers: Vec::new(),
        threadpool_size,
        limits: WebhookLimits::default(),
    }
}

async fn wait_for<F>(mut predicate: F)
where
    F: FnMut() -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "condition was not met before the deadline"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn webhook_params(url: &str) -> Parameters {
    Parameters::from_value(json!({
        "method": "POST",
        "url": url,
        "headers": { "X-Test": "yes" },
        "body": "{ \"result\": \"SUCCESS\" }"
    }))
    .expect("parameters")
}

#[tokio::test]
async fn fires_webhook_and_records_sub_events_in_order() {
    let client = FakeClient::new(Response::new(200));
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let webhooks = Webhooks::new(options(
        client.clone(),
        Arc::clone(&sink),
        notifier.clone(),
        4,
    ));
    let event = event_with_path("/something");

    webhooks
        .after_complete(&event, &webhook_params("http://localhost/callback"))
        .expect("webhook");

    wait_for(|| sink.events(event.id).len() == 2).await;
    let sub_events = sink.events(event.id);
    assert_eq!(sub_events[0].kind, "WEBHOOK_REQUEST");
    assert_eq!(sub_events[1].kind, "WEBHOOK_RESPONSE");
    assert_eq!(sub_events[1].data["status"], 200);
    assert_eq!(client.len(), 1);
    let request = &client.requests()[0];
    assert_eq!(request.method, RequestMethod::post());
    assert_eq!(request.path().as_str(), "/callback");
    assert_eq!(request.body.as_text(), Some("{ \"result\": \"SUCCESS\" }"));
    assert_eq!(request.header("X-Test"), Some("yes"));
    webhooks.shutdown();
}

#[tokio::test]
async fn applies_fixed_delay_before_delivery() {
    let client = FakeClient::new(Response::new(204));
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let webhooks = Webhooks::new(options(client.clone(), Arc::clone(&sink), notifier, 4));
    let event = event_with_path("/delayed");
    let parameters = Parameters::from_value(json!({
        "method": "GET",
        "url": "http://localhost/callback",
        "delay": { "type": "fixed", "milliseconds": 80 }
    }))
    .expect("parameters");

    let started = tokio::time::Instant::now();
    webhooks
        .after_complete(&event, &parameters)
        .expect("webhook");
    wait_for(|| sink.events(event.id).len() == 2).await;
    assert!(started.elapsed() >= Duration::from_millis(60));
    assert_eq!(client.requests()[0].method, RequestMethod::get());
    webhooks.shutdown();
}

#[tokio::test]
async fn templates_url_method_headers_body_and_parameters() {
    let client = FakeClient::new(Response::new(200));
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let engine = Arc::new(TemplateEngine::new(TemplateOptions::default()).expect("engine"));
    let mut options = options(client.clone(), Arc::clone(&sink), notifier, 4);
    options.template_engine = Some(engine);
    let webhooks = Webhooks::new(options);

    let mut event = event_with_path("/templating");
    event.request.body = Entity::json(json!({
        "callbackPath": "/callback/123",
        "method": "POST",
        "name": "Tom"
    }));
    let parameters = Parameters::from_value(json!({
        "method": "{{jsonPath originalRequest.body '$.method'}}",
        "url": "http://localhost{{{jsonPath originalRequest.body '$.callbackPath'}}}",
        "headers": {
            "X-Single": "{{math 1 '+' 2}}",
            "X-Param": "{{parameters.one}}"
        },
        "body": "{{jsonPath originalRequest.body '$.name'}}",
        "one": "param-one-value"
    }))
    .expect("parameters");

    webhooks
        .after_complete(&event, &parameters)
        .expect("webhook");
    wait_for(|| client.len() == 1).await;
    let request = &client.requests()[0];
    assert_eq!(request.method, RequestMethod::post());
    assert_eq!(request.path().as_str(), "/callback/123");
    assert_eq!(request.header("X-Single"), Some("3"));
    assert_eq!(request.header("X-Param"), Some("param-one-value"));
    assert_eq!(request.body.as_text(), Some("Tom"));
    webhooks.shutdown();
}

struct UrlTransformer {
    name: ExtensionName,
    suffix: &'static str,
    order: Arc<Mutex<Vec<&'static str>>>,
}

impl Extension for UrlTransformer {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn as_webhook_transformer(&self) -> Option<&dyn WebhookTransformer> {
        Some(self)
    }
}

impl WebhookTransformer for UrlTransformer {
    fn transform(
        &self,
        _event: &ServeEvent,
        mut definition: WebhookDefinition,
    ) -> Result<WebhookDefinition, ExtensionError> {
        self.order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(self.suffix);
        definition.url.push_str(self.suffix);
        Ok(definition)
    }
}

fn transformer(
    name: &str,
    suffix: &'static str,
    order: &Arc<Mutex<Vec<&'static str>>>,
) -> Arc<dyn Extension> {
    Arc::new(UrlTransformer {
        name: ExtensionName::new(name).expect("name"),
        suffix,
        order: Arc::clone(order),
    })
}

#[tokio::test]
async fn applies_webhook_transformers_in_registration_order() {
    let client = FakeClient::new(Response::new(200));
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let order = Arc::new(Mutex::new(Vec::new()));
    let mut options = options(client.clone(), sink, notifier, 4);
    options.transformers = vec![
        transformer("first", "/one", &order),
        transformer("second", "/two", &order),
    ];
    let webhooks = Webhooks::new(options);
    let event = event_with_path("/hooked");

    webhooks
        .after_complete(&event, &webhook_params("http://localhost/callback"))
        .expect("webhook");
    wait_for(|| client.len() == 1).await;
    assert_eq!(client.requests()[0].path().as_str(), "/callback/one/two");
    assert_eq!(
        *order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec!["/one", "/two"]
    );
    webhooks.shutdown();
}

#[tokio::test]
async fn denied_network_target_records_error_without_body_secrets() {
    let rules =
        NetworkAddressRules::from_expressions(Vec::<String>::new(), vec!["127.0.0.1".to_owned()])
            .expect("rules");
    let http: Arc<dyn HttpClient> = Arc::new(
        UpstreamHttpClient::new(HttpClientOptions {
            network_rules: rules,
            ..HttpClientOptions::default()
        })
        .expect("client"),
    );
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let webhooks = Webhooks::new(options(http, Arc::clone(&sink), notifier.clone(), 4));
    let event = event_with_path("/denied");
    let parameters = Parameters::from_value(json!({
        "method": "POST",
        "url": "http://127.0.0.1:9/callback?token=super-secret",
        "headers": { "X-Secret": "header-secret" },
        "body": "body-secret"
    }))
    .expect("parameters");

    webhooks
        .after_complete(&event, &parameters)
        .expect("webhook");
    wait_for(|| {
        sink.events(event.id)
            .iter()
            .any(|event| event.kind == "ERROR")
    })
    .await;
    let error = sink
        .events(event.id)
        .into_iter()
        .find(|event| event.kind == "ERROR")
        .expect("error event");
    let message = error.data["message"].as_str().expect("message");
    assert!(message.contains("denied"), "{message}");
    let rendered = format!("{message} {:?}", notifier.events());
    assert!(!rendered.contains("header-secret"));
    assert!(!rendered.contains("body-secret"));
    assert!(!rendered.contains("super-secret"));
    webhooks.shutdown();
}

#[tokio::test]
async fn timeout_records_error() {
    let mut client = FakeClient::new(Response::new(200));
    Arc::get_mut(&mut client).expect("unique").delay = Duration::from_millis(200);
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let mut options = options(client, Arc::clone(&sink), notifier, 4);
    options.limits.timeout = Duration::from_millis(20);
    let webhooks = Webhooks::new(options);
    let event = event_with_path("/timeout");

    webhooks
        .after_complete(&event, &webhook_params("http://localhost/callback"))
        .expect("webhook");
    wait_for(|| {
        sink.events(event.id)
            .iter()
            .any(|event| event.kind == "ERROR")
    })
    .await;
    let error = sink
        .events(event.id)
        .into_iter()
        .find(|event| event.kind == "ERROR")
        .expect("error");
    assert!(
        error.data["message"]
            .as_str()
            .expect("message")
            .contains("timed out")
    );
    webhooks.shutdown();
}

#[tokio::test]
async fn bounded_scheduler_reports_backpressure() {
    let block = Arc::new(Notify::new());
    let started = Arc::new(Notify::new());
    let mut client = FakeClient::new(Response::new(200));
    {
        let client = Arc::get_mut(&mut client).expect("unique");
        client.block = Some(Arc::clone(&block));
        client.started = Some(Arc::clone(&started));
    }
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let webhooks = Webhooks::new(options(client, Arc::clone(&sink), notifier, 1));

    let first = event_with_path("/first");
    let second = event_with_path("/second");
    webhooks
        .after_complete(&first, &webhook_params("http://localhost/first"))
        .expect("first");
    tokio::time::timeout(Duration::from_secs(2), started.notified())
        .await
        .expect("first request started");
    webhooks
        .after_complete(&second, &webhook_params("http://localhost/second"))
        .expect("second");

    wait_for(|| {
        sink.events(second.id)
            .iter()
            .any(|event| event.kind == "ERROR")
    })
    .await;
    let error = sink
        .events(second.id)
        .into_iter()
        .find(|event| event.kind == "ERROR")
        .expect("error");
    assert!(
        error.data["message"]
            .as_str()
            .expect("message")
            .contains("queue is full")
    );
    block.notify_waiters();
    wait_for(|| sink.events(first.id).len() == 2).await;
    webhooks.shutdown();
}

#[tokio::test]
async fn soak_many_webhooks() {
    let client = FakeClient::new(Response::new(200));
    let sink = Arc::new(RecordingSink::default());
    let notifier = Arc::new(CapturingNotifier::new());
    let webhooks = Webhooks::new(options(client.clone(), Arc::clone(&sink), notifier, 128));
    let mut events = Vec::new();
    for index in 0..64 {
        let event = event_with_path(&format!("/soak/{index}"));
        webhooks
            .after_complete(&event, &webhook_params("http://localhost/callback"))
            .expect("webhook");
        events.push(event);
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let complete = events.iter().all(|event| sink.events(event.id).len() == 2);
        if complete {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "soak did not complete before the deadline"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(client.len(), 64);
    assert!(
        events
            .iter()
            .all(|event| !sink.events(event.id).iter().any(|sub| sub.kind == "ERROR"))
    );
    webhooks.shutdown();
}
