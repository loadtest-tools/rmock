// SPDX-License-Identifier: Apache-2.0

//! The built-in `webhook` extension.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use rm_core::{
    Entity, Headers, Parameters, Request, RequestMethod, ResponseDefinition, UpstreamErrorKind,
    logging::{logged_request_json, logged_response_json_truncated},
    ports::{HttpClient, HttpError, Notifier, Rng},
    url::AbsoluteUrl,
};
use rm_extension_api::{
    Extension, ExtensionError, ExtensionName, PostServeAction, ServeEvent, ServeEventListener,
    ServeEventPhase, ServeEventSink, SubEvent, WebhookDefinition,
};
use rm_template::TemplateEngine;

use crate::runtime::WebhookRuntime;

/// The name of the built-in webhook extension.
pub const WEBHOOK_EXTENSION_NAME: &str = "webhook";

/// Resource limits applied to webhook delivery.
#[derive(Clone, Debug)]
pub struct WebhookLimits {
    /// Maximum inline or file request body size in bytes.
    pub max_request_body_size: usize,
    /// Maximum response body bytes retained in a sub-event.
    pub max_response_body_size: usize,
    /// Maximum time to wait for a webhook response.
    pub timeout: Duration,
}

impl Default for WebhookLimits {
    fn default() -> Self {
        Self {
            max_request_body_size: 10 * 1024 * 1024,
            max_response_body_size: 1024 * 1024,
            timeout: Duration::from_secs(30),
        }
    }
}

/// Options for the built-in webhook extension.
#[derive(Clone)]
pub struct WebhookOptions {
    /// Outbound HTTP client. Its network rules are enforced by the client.
    pub http: Arc<dyn HttpClient>,
    /// Shared template engine. `None` disables webhook templating.
    pub template_engine: Option<Arc<TemplateEngine>>,
    /// Directory containing `__files`.
    pub files_root: PathBuf,
    /// Journal sink used for asynchronous sub-events.
    pub sink: Arc<dyn ServeEventSink>,
    /// Notifier used for success and failure messages.
    pub notifier: Arc<dyn Notifier>,
    /// Random source used by delay distributions.
    pub rng: Arc<dyn Rng>,
    /// Extensions that provide the webhook transformer facet.
    pub transformers: Vec<Arc<dyn Extension>>,
    /// Maximum pending and in-flight webhooks.
    pub threadpool_size: usize,
    /// Request/response limits.
    pub limits: WebhookLimits,
}

impl WebhookOptions {
    /// Creates options with default limits.
    pub fn new(
        http: Arc<dyn HttpClient>,
        sink: Arc<dyn ServeEventSink>,
        notifier: Arc<dyn Notifier>,
        rng: Arc<dyn Rng>,
        files_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            http,
            template_engine: None,
            files_root: files_root.into(),
            sink,
            notifier,
            rng,
            transformers: Vec::new(),
            threadpool_size: 10,
            limits: WebhookLimits::default(),
        }
    }
}

impl std::fmt::Debug for WebhookOptions {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebhookOptions")
            .field("files_root", &self.files_root)
            .field("template_engine", &self.template_engine.is_some())
            .field("transformers", &self.transformers.len())
            .field("threadpool_size", &self.threadpool_size)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

/// The built-in webhook extension.
///
/// It implements both the legacy `PostServeAction` and the newer
/// `ServeEventListener` (`afterComplete`) contracts, matching Java Rmock.
pub struct Webhooks {
    name: ExtensionName,
    options: Arc<WebhookOptions>,
    runtime: WebhookRuntime,
}

impl Webhooks {
    /// Creates the webhook extension.
    pub fn new(options: WebhookOptions) -> Arc<Self> {
        let runtime = WebhookRuntime::new(options.threadpool_size);
        Arc::new(Self {
            name: ExtensionName::new(WEBHOOK_EXTENSION_NAME).expect("static extension name"),
            options: Arc::new(options),
            runtime,
        })
    }

    /// Returns the shared runtime.
    pub fn runtime(&self) -> &WebhookRuntime {
        &self.runtime
    }

    /// Stops the scheduler. Idempotent.
    pub fn shutdown(&self) {
        self.runtime.shutdown();
    }

    fn trigger(&self, event: &ServeEvent, parameters: &Parameters) {
        if self.runtime.is_shutdown() {
            return;
        }

        let mut definition = match WebhookDefinition::from_parameters(parameters) {
            Ok(definition) => definition,
            Err(error) => {
                self.record_error(
                    event,
                    format!("Exception thrown while configuring webhook: {error}"),
                );
                return;
            }
        };

        for extension in &self.options.transformers {
            let Some(transformer) = extension.as_webhook_transformer() else {
                continue;
            };
            match transformer.transform(event, definition) {
                Ok(transformed) => definition = transformed,
                Err(error) => {
                    self.record_error(
                        event,
                        format!("Exception thrown while configuring webhook: {error}"),
                    );
                    return;
                }
            }
        }

        let definition = match self.render(event, definition) {
            Ok(definition) => definition,
            Err(error) => {
                self.record_error(
                    event,
                    format!("Exception thrown while configuring webhook: {error}"),
                );
                return;
            }
        };

        let request = match self.build_request(&definition) {
            Ok(request) => request,
            Err(error) => {
                self.record_error(
                    event,
                    format!("Exception thrown while configuring webhook: {error}"),
                );
                return;
            }
        };

        self.options.sink.append_sub_event(
            event.id,
            SubEvent::new("WEBHOOK_REQUEST", logged_request_json(&request)),
        );

        let delay = definition.delay_sample_millis(self.options.rng.as_ref());
        let target = sanitized_target(&definition);
        let method = definition.method.clone();
        let stub_name = event.stub_display_name();
        let event_id = event.id;

        let Some(permit) = self.runtime.try_reserve() else {
            let message = format!(
                "Webhook queue is full while scheduling {method} {target} for stub {stub_name}"
            );
            self.record_error(event, message);
            return;
        };

        let schedule_error =
            format!("Failed to schedule webhook {method} {target} for stub {stub_name}");
        let options = Arc::clone(&self.options);
        let sink = Arc::clone(&self.options.sink);
        let mut shutdown = self.runtime.subscribe();
        let scheduled = self.runtime.spawn(async move {
            let _permit = permit;
            if delay > 0 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                    _ = WebhookRuntime::cancelled(&mut shutdown) => return,
                }
            } else if *shutdown.borrow() {
                return;
            }

            let result = tokio::time::timeout(options.limits.timeout, options.http.execute(request))
                .await;

            match result {
                Ok(Ok(response)) => {
                    let data = logged_response_json_truncated(
                        &response,
                        options.limits.max_response_body_size,
                    );
                    sink.append_sub_event(event_id, SubEvent::new("WEBHOOK_RESPONSE", data));
                    options.notifier.info(&format!(
                        "Webhook {method} request to {target} returned status {}",
                        response.status
                    ));
                }
                Ok(Err(HttpError::Upstream(error)))
                    if error.kind == UpstreamErrorKind::Prohibited =>
                {
                    let message = format!(
                        "The target webhook address {target} specified by stub {stub_name} is denied in Rmock's configuration."
                    );
                    options.notifier.error(&message, None);
                    sink.append_sub_event(event_id, SubEvent::error(message));
                }
                Ok(Err(error)) => {
                    let message = format!("Failed to fire webhook {method} {target}");
                    options.notifier.error(&message, Some(&error));
                    sink.append_sub_event(
                        event_id,
                        SubEvent::error(format!("{message}: {error}")),
                    );
                }
                Err(_) => {
                    let message = format!(
                        "Failed to fire webhook {method} {target}: timed out after {}ms",
                        options.limits.timeout.as_millis()
                    );
                    options.notifier.error(&message, None);
                    sink.append_sub_event(event_id, SubEvent::error(message));
                }
            }
        });

        if !scheduled {
            self.record_error(event, schedule_error);
        }
    }

    fn record_error(&self, event: &ServeEvent, message: String) {
        let message = redact_secrets(&message);
        self.options.notifier.error(&message, None);
        self.options
            .sink
            .append_sub_event(event.id, SubEvent::error(message));
    }

    fn render(
        &self,
        event: &ServeEvent,
        definition: WebhookDefinition,
    ) -> Result<WebhookDefinition, ExtensionError> {
        let Some(engine) = &self.options.template_engine else {
            return Ok(definition);
        };
        let model_definition = ResponseDefinition {
            transformer_parameters: definition.parameters.clone(),
            ..ResponseDefinition::default()
        };
        let model = engine
            .build_model_with_original(&event.request, &event.request, &model_definition)
            .map_err(|error| {
                ExtensionError::new(format!("failed to build webhook model: {error}"))
            })?;

        let mut rendered = definition;
        rendered.url = render(engine, &rendered.url, &model)?;
        rendered.method = render(engine, &rendered.method, &model)?;
        let mut headers = Headers::new();
        for header in rendered.headers.iter() {
            for value in header.values() {
                let value = render(engine, value, &model)?;
                if value.contains('\r') || value.contains('\n') {
                    return Err(ExtensionError::new(format!(
                        "webhook header {} contains a newline",
                        header.name()
                    )));
                }
                headers.append(header.name(), value);
            }
        }
        rendered.headers = headers;
        match &rendered.body {
            Entity::Text { .. } => {
                if let Some(source) = rendered.body.as_text() {
                    rendered.body = Entity::text(render(engine, source, &model)?);
                }
            }
            Entity::Json(value) => {
                let source = serde_json::to_string(value).unwrap_or_default();
                if source.contains("{{") {
                    rendered.body = Entity::text(render(engine, &source, &model)?);
                }
            }
            Entity::Empty | Entity::Binary(_) | Entity::File(_) | Entity::BlobRef(_) => {}
        }
        Ok(rendered)
    }

    fn build_request(&self, definition: &WebhookDefinition) -> Result<Request, ExtensionError> {
        let absolute = definition.absolute_url()?;
        let method = RequestMethod::parse(definition.method.clone())
            .map_err(|error| ExtensionError::new(error.to_string()))?;
        let mut request = Request::new(method.clone(), absolute.path_and_query().clone());
        request.absolute_url = Some(absolute.clone());
        request.scheme = absolute.scheme().clone();
        request.host = absolute.host().clone();
        request.port = absolute
            .resolved_port()
            .unwrap_or_else(|| absolute.scheme().default_port().unwrap_or(80));
        request.headers = definition.headers.clone();
        if !matches!(method.as_str(), "GET" | "HEAD") {
            request.body = self.resolve_body(&definition.body)?;
        }
        Ok(request)
    }

    fn resolve_body(&self, body: &Entity) -> Result<Entity, ExtensionError> {
        let limit = self.options.limits.max_request_body_size;
        match body {
            Entity::Empty => Ok(Entity::empty()),
            Entity::Text { .. } => {
                let text = body.as_text().unwrap_or_default();
                if text.len() > limit {
                    return Err(ExtensionError::new(format!(
                        "webhook request body exceeds {limit} bytes"
                    )));
                }
                Ok(Entity::text(text))
            }
            Entity::Json(value) => {
                let size = serde_json::to_vec(value)
                    .map(|bytes| bytes.len())
                    .unwrap_or(0);
                if size > limit {
                    return Err(ExtensionError::new(format!(
                        "webhook request body exceeds {limit} bytes"
                    )));
                }
                Ok(Entity::json(value.clone()))
            }
            Entity::Binary(bytes) => {
                if bytes.len() > limit {
                    return Err(ExtensionError::new(format!(
                        "webhook request body exceeds {limit} bytes"
                    )));
                }
                Ok(Entity::binary(bytes.clone()))
            }
            Entity::File(path) => {
                let bytes = read_body_file(&self.options.files_root, path, limit)?;
                Ok(Entity::binary(bytes))
            }
            Entity::BlobRef(_) => Err(ExtensionError::new(
                "webhook request bodies cannot reference blob stores in v1",
            )),
        }
    }
}

fn render(
    engine: &TemplateEngine,
    source: &str,
    model: &rm_template::TemplateModel,
) -> Result<String, ExtensionError> {
    if !source.contains("{{") {
        return Ok(source.to_owned());
    }
    engine
        .render_uncached(source, model)
        .map_err(|error| ExtensionError::new(format!("webhook templating failed: {error}")))
}

fn read_body_file(root: &Path, relative: &Path, limit: usize) -> Result<Vec<u8>, ExtensionError> {
    if relative.is_absolute()
        || relative.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(ExtensionError::new(format!(
            "invalid webhook body file path: {}",
            relative.display()
        )));
    }
    let root = root.canonicalize().map_err(|error| {
        ExtensionError::new(format!(
            "could not resolve files root {}: {error}",
            root.display()
        ))
    })?;
    let resolved = root.join(relative).canonicalize().map_err(|error| {
        ExtensionError::new(format!(
            "could not read webhook body file {}: {error}",
            relative.display()
        ))
    })?;
    if !resolved.starts_with(&root) {
        return Err(ExtensionError::new(format!(
            "webhook body file escapes the files root: {}",
            relative.display()
        )));
    }
    let bytes = std::fs::read(&resolved).map_err(|error| {
        ExtensionError::new(format!(
            "could not read webhook body file {}: {error}",
            relative.display()
        ))
    })?;
    if bytes.len() > limit {
        return Err(ExtensionError::new(format!(
            "webhook request body exceeds {limit} bytes"
        )));
    }
    Ok(bytes)
}

fn redact_secrets(message: &str) -> String {
    message
        .split_whitespace()
        .map(|token| {
            let is_url = token.starts_with("http://") || token.starts_with("https://");
            if is_url && let Some(index) = token.find(['?', '#']) {
                return format!("{}?<redacted>", &token[..index]);
            }
            token.to_owned()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn sanitized_target(definition: &WebhookDefinition) -> String {
    let Ok(url) = AbsoluteUrl::parse(definition.url.clone()) else {
        return "invalid-url".to_owned();
    };
    let mut target = format!("{}://{}", url.scheme(), url.host());
    if let Some(port) = url.resolved_port()
        && Some(port) != url.scheme().default_port()
    {
        target.push(':');
        target.push_str(&port.to_string());
    }
    target.push_str(url.path().as_str());
    target
}

impl Extension for Webhooks {
    fn name(&self) -> &ExtensionName {
        &self.name
    }

    fn stop(&self) {
        self.shutdown();
    }

    fn as_serve_event_listener(&self) -> Option<&dyn ServeEventListener> {
        Some(self)
    }

    fn as_post_serve_action(&self) -> Option<&dyn PostServeAction> {
        Some(self)
    }
}

impl ServeEventListener for Webhooks {
    fn apply_globally(&self) -> bool {
        false
    }

    fn after_complete(
        &self,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        self.trigger(event, parameters);
        Ok(())
    }

    fn on_event(
        &self,
        phase: ServeEventPhase,
        event: &ServeEvent,
        parameters: &Parameters,
    ) -> Result<(), ExtensionError> {
        if phase == ServeEventPhase::AfterComplete {
            self.trigger(event, parameters);
        }
        Ok(())
    }
}

impl PostServeAction for Webhooks {
    fn apply_globally(&self) -> bool {
        false
    }

    fn do_action(&self, event: &ServeEvent, parameters: &Parameters) -> Result<(), ExtensionError> {
        self.trigger(event, parameters);
        Ok(())
    }
}

impl std::fmt::Debug for Webhooks {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Webhooks")
            .field("options", &self.options)
            .field("runtime", &self.runtime)
            .finish()
    }
}

#[cfg(test)]
impl Webhooks {
    /// Returns configured options for tests.
    pub fn options(&self) -> &Arc<WebhookOptions> {
        &self.options
    }
}
