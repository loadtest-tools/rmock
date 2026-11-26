// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_trait::async_trait;
use rm_core::{Entity, Request, Response, RmockConfig};
use rm_extension_api::{
    AdminApiContext, AdminApiExtension, AdminRequestFilter, AdminRoute, Extension, ExtensionError,
    ExtensionFactory, ExtensionName, ExtensionServices, GlobalSettingsListener,
    MappingsLoaderExtension, RequestFilter, RequestFilterAction, StubLifecycleListener,
    TemplateHelperProvider, TemplateModelDataProvider, handlebars,
};
use rm_http::{Handler, HttpServerOptions, ServerHandle};
use rm_messaging::{
    ChannelProvider, ChannelProviderDriver, InboundMessageSink, Message, MessageAction,
    MessageActionContext, MessageActionTransformer, MessageBody, MessagingError,
};
use rm_server::{RmockServerBuilder, ServerError};
use rm_store::StubMapping;
use serde_json::{Value, json};

fn config() -> RmockConfig {
    RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config")
}

fn name(value: &str) -> ExtensionName {
    ExtensionName::new(value).expect("name")
}

struct RecordingTarget {
    requests: Mutex<Vec<Request>>,
}

#[async_trait]
impl Handler for RecordingTarget {
    async fn handle(&self, request: Request) -> Response {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request);
        Response::ok().with_body(Entity::text("target-ok"))
    }
}

async fn start_target() -> (
    String,
    Arc<RecordingTarget>,
    ServerHandle,
    tokio::sync::watch::Sender<bool>,
) {
    let (shutdown, _) = tokio::sync::watch::channel(false);
    let target = Arc::new(RecordingTarget {
        requests: Mutex::new(Vec::new()),
    });
    let handle = rm_http::start_with_shutdown(
        HttpServerOptions {
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            http_port: Some(0),
            https_port: None,
            tls_config: None,
            max_request_body_size: 10 * 1024 * 1024,
            max_header_size: 64 * 1024,
            header_read_timeout: None,
            disable_http2_plain: false,
            shutdown_timeout: Duration::from_secs(5),
            browser_proxy: None,
        },
        Arc::clone(&target),
        shutdown.clone(),
    )
    .await
    .expect("target server");
    let url = format!("http://127.0.0.1:{}", handle.http_port().expect("port"));
    (url, target, handle, shutdown)
}

struct DemoAdminRoute;

impl Extension for DemoAdminRoute {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("demo-admin"))
    }

    fn as_admin_api_extension(&self) -> Option<&dyn AdminApiExtension> {
        Some(self)
    }
}

impl AdminApiExtension for DemoAdminRoute {
    fn routes(&self) -> Vec<AdminRoute> {
        vec![AdminRoute::new(
            "GET",
            "/demo",
            Arc::new(|_request: &Request, context: &AdminApiContext| {
                Ok(Response::ok().with_body(Entity::json(json!({
                    "version": context.version,
                    "ok": true
                }))))
            }),
        )]
    }
}

struct ConflictingAdminRoute;

impl Extension for ConflictingAdminRoute {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("conflicting-admin"))
    }

    fn as_admin_api_extension(&self) -> Option<&dyn AdminApiExtension> {
        Some(self)
    }
}

impl AdminApiExtension for ConflictingAdminRoute {
    fn routes(&self) -> Vec<AdminRoute> {
        vec![AdminRoute::new(
            "GET",
            "/requests",
            Arc::new(|_request: &Request, _context: &AdminApiContext| Ok(Response::ok())),
        )]
    }
}

#[tokio::test]
async fn extension_admin_routes_respect_auth_and_detect_conflicts() {
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(DemoAdminRoute))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    let response = client
        .get(format!("{url}/__admin/demo"))
        .send()
        .await
        .expect("demo");
    assert_eq!(response.status(), 200);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["ok"], true);
    server.stop().await.expect("stop");

    let server = RmockServerBuilder::new()
        .config(
            RmockConfig::builder()
                .port(0)
                .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .admin_basic_auth("user", "pass")
                .build()
                .expect("config"),
        )
        .extension(Arc::new(DemoAdminRoute))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let unauthorized = client
        .get(format!("{url}/__admin/demo"))
        .send()
        .await
        .expect("unauthorized");
    assert_eq!(unauthorized.status(), 401);
    let authorized = client
        .get(format!("{url}/__admin/demo"))
        .basic_auth("user", Some("pass"))
        .send()
        .await
        .expect("authorized");
    assert_eq!(authorized.status(), 200);
    server.stop().await.expect("stop");

    let error = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(ConflictingAdminRoute))
        .start()
        .await
        .expect_err("conflict");
    assert!(matches!(error, ServerError::AdminRoute(_)));
}

#[tokio::test]
async fn webhook_fires_and_sub_events_appear_in_admin_journal() {
    let (target_url, target, target_handle, target_shutdown) = start_target().await;
    let server = RmockServerBuilder::new()
        .config(
            RmockConfig::builder()
                .port(0)
                .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .webhook_threadpool_size(4)
                .build()
                .expect("config"),
        )
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let created = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "request": { "method": "POST", "urlPath": "/trigger" },
            "response": { "status": 204 },
            "serveEventListeners": [{
                "name": "webhook",
                "parameters": {
                    "method": "POST",
                    "url": format!("{target_url}/callback"),
                    "headers": { "Content-Type": "application/json" },
                    "body": "{\"result\":\"SUCCESS\"}"
                }
            }]
        }))
        .send()
        .await
        .expect("create");
    assert_eq!(created.status(), 201);

    let trigger = client
        .post(format!("{url}/trigger"))
        .send()
        .await
        .expect("trigger");
    assert_eq!(trigger.status(), 204);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let requests: Value = client
            .get(format!("{url}/__admin/requests"))
            .send()
            .await
            .expect("requests")
            .json()
            .await
            .expect("json");
        let sub_events = requests["requests"][0]["subEvents"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if sub_events
            .iter()
            .any(|event| event["type"] == "WEBHOOK_RESPONSE")
        {
            let kinds: Vec<_> = sub_events
                .iter()
                .map(|event| event["type"].as_str().unwrap_or_default())
                .collect();
            assert_eq!(kinds, vec!["WEBHOOK_REQUEST", "WEBHOOK_RESPONSE"]);
            assert_eq!(sub_events[0]["data"]["method"], "POST");
            assert_eq!(sub_events[0]["data"]["url"], "/callback");
            assert_eq!(sub_events[1]["data"]["status"], 200);
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "webhook sub-events did not appear: {requests}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let recorded = target
        .requests
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].path().as_str(), "/callback");
    assert_eq!(
        rm_core::logging::entity_bytes(&recorded[0].body).unwrap_or_default(),
        b"{\"result\":\"SUCCESS\"}"
    );

    server.stop().await.expect("stop");
    let _ = target_shutdown.send(true);
    target_handle.shutdown().await.expect("target stop");
}

struct Lifecycle {
    created: AtomicUsize,
    removed: AtomicUsize,
    reject_remove: AtomicBool,
}

impl Lifecycle {
    fn new(reject_remove: bool) -> Self {
        Self {
            created: AtomicUsize::new(0),
            removed: AtomicUsize::new(0),
            reject_remove: AtomicBool::new(reject_remove),
        }
    }
}

impl Extension for Lifecycle {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("lifecycle"))
    }

    fn as_stub_lifecycle_listener(&self) -> Option<&dyn StubLifecycleListener> {
        Some(self)
    }
}

impl StubLifecycleListener for Lifecycle {
    fn before_create(&self, mut mapping: StubMapping) -> Result<StubMapping, ExtensionError> {
        mapping.name = Some("modified".to_owned());
        Ok(mapping)
    }

    fn after_create(&self, _mapping: &StubMapping) {
        self.created.fetch_add(1, Ordering::SeqCst);
    }

    fn before_remove(&self, mapping: &StubMapping) -> Result<(), ExtensionError> {
        if self.reject_remove.load(Ordering::SeqCst) && mapping.name.as_deref() == Some("modified")
        {
            return Err(ExtensionError::new("cannot remove this stub"));
        }
        Ok(())
    }

    fn after_remove(&self, _mapping: &StubMapping) {
        self.removed.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn stub_lifecycle_listeners_modify_and_guard_mappings() {
    let lifecycle = Arc::new(Lifecycle::new(true));
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::clone(&lifecycle) as Arc<dyn Extension>)
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    let created: Value = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "request": { "urlPath": "/lifecycle" },
            "response": { "status": 200 }
        }))
        .send()
        .await
        .expect("create")
        .json()
        .await
        .expect("json");
    let id = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["name"], "modified");
    assert_eq!(lifecycle.created.load(Ordering::SeqCst), 1);

    let rejected = client
        .delete(format!("{url}/__admin/mappings/{id}"))
        .send()
        .await
        .expect("delete");
    assert_eq!(rejected.status(), 422);
    let listed: Value = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("list")
        .json()
        .await
        .expect("json");
    assert_eq!(listed["meta"]["total"], 1);

    lifecycle.reject_remove.store(false, Ordering::SeqCst);
    let deleted = client
        .delete(format!("{url}/__admin/mappings/{id}"))
        .send()
        .await
        .expect("delete");
    assert_eq!(deleted.status(), 200);
    assert_eq!(lifecycle.removed.load(Ordering::SeqCst), 1);
    server.stop().await.expect("stop");
}

struct SettingsListener {
    events: Arc<Mutex<Vec<String>>>,
}

impl Extension for SettingsListener {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("settings-listener"))
    }

    fn as_global_settings_listener(&self) -> Option<&dyn GlobalSettingsListener> {
        Some(self)
    }
}

impl GlobalSettingsListener for SettingsListener {
    fn before_settings_updated(
        &self,
        _old: &rm_core::GlobalSettings,
        _new: &rm_core::GlobalSettings,
    ) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("before".to_owned());
    }

    fn after_settings_updated(
        &self,
        _old: &rm_core::GlobalSettings,
        _new: &rm_core::GlobalSettings,
    ) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push("after".to_owned());
    }
}

#[tokio::test]
async fn global_settings_listeners_receive_updates() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(SettingsListener {
            events: Arc::clone(&events),
        }))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    let response = client
        .put(format!("{url}/__admin/settings"))
        .json(&json!({ "fixedDelay": 1 }))
        .send()
        .await
        .expect("settings");
    assert_eq!(response.status(), 200);
    assert_eq!(
        *events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        vec!["before", "after"]
    );
    server.stop().await.expect("stop");
}

struct Loader;

impl Extension for Loader {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("loader"))
    }

    fn as_mappings_loader(&self) -> Option<&dyn MappingsLoaderExtension> {
        Some(self)
    }
}

impl MappingsLoaderExtension for Loader {
    fn load(&self) -> Result<Vec<StubMapping>, ExtensionError> {
        Ok(vec![
            StubMapping::from_json(&json!({
                "request": { "urlPath": "/loaded" },
                "response": { "status": 200, "body": "loaded" }
            }))
            .expect("mapping"),
        ])
    }
}

#[tokio::test]
async fn mappings_loader_extensions_load_at_startup() {
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(Loader))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let response = reqwest::Client::new()
        .get(format!("{url}/loaded"))
        .send()
        .await
        .expect("loaded");
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.expect("body"), "loaded");
    server.stop().await.expect("stop");
}

struct DemoHelper;

impl handlebars::HelperDef for DemoHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        _h: &handlebars::Helper<'rc>,
        _r: &'reg handlebars::Handlebars<'reg>,
        _ctx: &'rc handlebars::Context,
        _rc: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<handlebars::ScopedJson<'rc>, handlebars::RenderError> {
        Ok(handlebars::ScopedJson::Derived(serde_json::Value::String(
            "from-helper".to_owned(),
        )))
    }
}

struct TemplateExtension;

impl Extension for TemplateExtension {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("template-extension"))
    }

    fn as_template_helper_provider(&self) -> Option<&dyn TemplateHelperProvider> {
        Some(self)
    }

    fn as_template_model_data_provider(&self) -> Option<&dyn TemplateModelDataProvider> {
        Some(self)
    }
}

impl TemplateHelperProvider for TemplateExtension {
    fn register(&self, handlebars: &mut handlebars::Handlebars<'static>) -> Result<(), String> {
        handlebars.register_helper("demoHelper", Box::new(DemoHelper));
        Ok(())
    }
}

impl TemplateModelDataProvider for TemplateExtension {
    fn provide(
        &self,
        event: &rm_extension_api::ServeEvent,
    ) -> Result<serde_json::Map<String, serde_json::Value>, ExtensionError> {
        let mut data = serde_json::Map::new();
        data.insert(
            "customData".to_owned(),
            json!({ "path": event.request.path().as_str() }),
        );
        Ok(data)
    }
}

#[tokio::test]
async fn template_helpers_and_model_providers_are_available() {
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(TemplateExtension))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    let created = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "request": { "urlPath": "/templated" },
            "response": {
                "status": 200,
                "body": "{{demoHelper}} {{customData.path}}",
                "transformers": ["response-template"]
            }
        }))
        .send()
        .await
        .expect("create");
    assert_eq!(created.status(), 201);

    let response = client
        .get(format!("{url}/templated"))
        .send()
        .await
        .expect("templated");
    assert_eq!(
        response.text().await.expect("body"),
        "from-helper /templated"
    );
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn unknown_configured_extensions_fail_fast() {
    let error = RmockServerBuilder::new()
        .config(
            RmockConfig::builder()
                .port(0)
                .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .extensions(["missing-extension"])
                .build()
                .expect("config"),
        )
        .start()
        .await
        .expect_err("unknown extension");
    assert!(matches!(
        error,
        ServerError::Extension(ExtensionError::UnknownExtension(name))
            if name == "missing-extension"
    ));

    let server = RmockServerBuilder::new()
        .config(
            RmockConfig::builder()
                .port(0)
                .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .extensions(["webhook", "response-template"])
                .build()
                .expect("config"),
        )
        .start()
        .await
        .expect("known built-ins");
    server.stop().await.expect("stop");
}

struct RecordingDriver {
    sent: Mutex<Vec<Message>>,
}

impl RecordingDriver {
    fn new() -> Self {
        Self {
            sent: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ChannelProviderDriver for RecordingDriver {
    fn driver_type(&self) -> &str {
        "recording"
    }

    async fn create_channel(
        &self,
        _provider: &ChannelProvider,
        _channel_name: &str,
        _sink: Arc<dyn InboundMessageSink>,
    ) -> Result<(), MessagingError> {
        Ok(())
    }

    async fn send(
        &self,
        _provider: &ChannelProvider,
        _channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError> {
        self.sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(message);
        Ok(())
    }

    async fn delete_channel(
        &self,
        _provider: &ChannelProvider,
        _channel_name: &str,
    ) -> Result<(), MessagingError> {
        Ok(())
    }
}

struct MessagingExtension {
    driver: Arc<RecordingDriver>,
}

impl Extension for MessagingExtension {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("recording-messaging"))
    }

    fn as_channel_provider_driver(&self) -> Option<&dyn ChannelProviderDriver> {
        Some(self.driver.as_ref())
    }

    fn as_message_action_transformer(&self) -> Option<&dyn MessageActionTransformer> {
        Some(self)
    }
}

impl MessageActionTransformer for MessagingExtension {
    fn name(&self) -> &str {
        "recording-messaging"
    }

    fn transform(&self, action: MessageAction, _context: &MessageActionContext) -> MessageAction {
        let MessageAction::Send(mut send) = action;
        if let MessageBody::Text { data, .. } = &mut send.message.body {
            data.push_str("-x");
        }
        MessageAction::Send(send)
    }
}

#[tokio::test]
async fn message_transformers_and_custom_channel_drivers_are_registered() {
    let driver = Arc::new(RecordingDriver::new());
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(MessagingExtension {
            driver: Arc::clone(&driver),
        }))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let provider = client
        .post(format!("{url}/__admin/channel-providers"))
        .json(&json!({ "name": "events", "driverType": "recording" }))
        .send()
        .await
        .expect("provider");
    assert_eq!(provider.status(), 201);
    let channel = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "orders" }))
        .send()
        .await
        .expect("channel");
    assert_eq!(channel.status(), 201);

    let stub = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "request": { "method": "GET", "urlPath": "/message-trigger" },
            "response": { "status": 200, "body": "ok" }
        }))
        .send()
        .await
        .expect("stub")
        .json::<Value>()
        .await
        .expect("stub json");
    let stub_id = stub["id"].as_str().expect("id").to_owned();
    let message_stub = client
        .post(format!("{url}/__admin/message-mappings"))
        .json(&json!({
            "trigger": { "type": "http-stub", "stubId": stub_id },
            "actions": [{
                "type": "send",
                "message": { "body": "original" },
                "channelTarget": {
                    "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }))
        .send()
        .await
        .expect("message stub");
    assert_eq!(message_stub.status(), 201);

    let trigger = client
        .get(format!("{url}/message-trigger"))
        .send()
        .await
        .expect("trigger");
    assert_eq!(trigger.status(), 200);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let sent = driver
            .sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        if sent == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "message was not sent through the custom driver"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let body = {
        let sent = driver
            .sent
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sent[0].body.as_text().expect("body")
    };
    assert_eq!(body, "original-x");
    server.stop().await.expect("stop");
}

struct DemoFactory;

impl ExtensionFactory for DemoFactory {
    fn create(
        &self,
        _services: &ExtensionServices,
    ) -> Result<Vec<Arc<dyn Extension>>, ExtensionError> {
        Ok(vec![Arc::new(DemoAdminRoute)])
    }
}

#[tokio::test]
async fn extension_factories_create_extensions_from_services() {
    let server = RmockServerBuilder::new()
        .config(config())
        .extension_factory(Arc::new(DemoFactory))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let response = reqwest::Client::new()
        .get(format!("{url}/__admin/demo"))
        .send()
        .await
        .expect("demo");
    assert_eq!(response.status(), 200);
    server.stop().await.expect("stop");
}

struct DenyAdminFilter;

impl Extension for DenyAdminFilter {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("deny-admin-filter"))
    }

    fn as_admin_request_filter(&self) -> Option<&dyn AdminRequestFilter> {
        Some(self)
    }
}

impl RequestFilter for DenyAdminFilter {
    fn filter(&self, request: &Request) -> Result<RequestFilterAction, ExtensionError> {
        if request.path().as_str() == "/__admin/mappings" {
            Ok(RequestFilterAction::Stop(Response::new(403)))
        } else {
            Ok(RequestFilterAction::Continue(request.clone()))
        }
    }
}

impl AdminRequestFilter for DenyAdminFilter {}

#[tokio::test]
async fn admin_request_filters_run_before_routing() {
    let server = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(DenyAdminFilter))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    let blocked = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("blocked");
    assert_eq!(blocked.status(), 403);
    let allowed = client
        .get(format!("{url}/__admin/health"))
        .send()
        .await
        .expect("allowed");
    assert_eq!(allowed.status(), 200);
    server.stop().await.expect("stop");
}

struct StopProbe {
    stopped: Arc<AtomicBool>,
}

impl Extension for StopProbe {
    fn name(&self) -> &ExtensionName {
        static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
        NAME.get_or_init(|| name("stop-probe"))
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
    }

    fn as_admin_api_extension(&self) -> Option<&dyn AdminApiExtension> {
        Some(self)
    }
}

impl AdminApiExtension for StopProbe {
    fn routes(&self) -> Vec<AdminRoute> {
        vec![AdminRoute::new(
            "GET",
            "/requests",
            Arc::new(|_request: &Request, _context: &AdminApiContext| Ok(Response::ok())),
        )]
    }
}

#[tokio::test]
async fn startup_failure_stops_started_extensions() {
    let stopped = Arc::new(AtomicBool::new(false));
    let error = RmockServerBuilder::new()
        .config(config())
        .extension(Arc::new(StopProbe {
            stopped: Arc::clone(&stopped),
        }))
        .start()
        .await
        .expect_err("route conflict");
    assert!(matches!(error, ServerError::AdminRoute(_)));
    assert!(stopped.load(Ordering::SeqCst));
}
