// SPDX-License-Identifier: Apache-2.0

//! Shared data types for the public extension API.

use std::{fmt, path::PathBuf, sync::Arc};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{
    DelayDistribution, Entity, Headers, Metadata, Request, Response, ResponseDefinition,
    RmockConfig, Timing,
    ports::{Clock, HttpClient, IdGenerator, Notifier, Rng},
    url::AbsoluteUrl,
};
use rm_store::{StubMapping, StubMappingService};
use rm_template::TemplateEngine;
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Version of the extension API contract.
///
/// The major component changes when a source-incompatible change is made to
/// one of the public traits or data types.
pub const EXTENSION_API_VERSION: &str = "1.0.0";

/// The name of an extension. Names are unique within a registry.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExtensionName(String);

impl ExtensionName {
    /// Creates an extension name.
    pub fn new(name: impl Into<String>) -> Result<Self, ExtensionError> {
        let name = name.into();
        if name.trim().is_empty() {
            return Err(ExtensionError::Message(
                "extension name must not be empty".to_owned(),
            ));
        }
        Ok(Self(name))
    }

    /// Returns the name as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ExtensionName {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::ops::Deref for ExtensionName {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl From<&str> for ExtensionName {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for ExtensionName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

/// Errors produced by extensions and the extension registry.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExtensionError {
    /// Two extensions used the same name.
    #[error("duplicate extension name: {0}")]
    DuplicateName(String),
    /// A requested extension is not registered.
    #[error("unknown extension: {0}")]
    UnknownExtension(String),
    /// An extension failed while starting.
    #[error("extension '{name}' failed to start: {message}")]
    Start {
        /// Extension name.
        name: String,
        /// Failure detail.
        message: String,
    },
    /// An extension failed while executing a hook.
    #[error("extension '{name}' failed: {message}")]
    Failure {
        /// Extension name.
        name: String,
        /// Failure detail.
        message: String,
    },
    /// A generic extension error.
    #[error("{0}")]
    Message(String),
}

impl ExtensionError {
    /// Creates a generic extension error.
    pub fn new(message: impl Into<String>) -> Self {
        Self::Message(message.into())
    }

    /// Creates a hook failure attributed to an extension.
    pub fn failure(name: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Failure {
            name: name.into(),
            message: message.into(),
        }
    }

    /// Returns a short message suitable for an admin error body.
    pub fn response_message(&self) -> String {
        self.to_string()
    }
}

/// Feature capabilities exposed to extensions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExtensionCapabilities {
    /// Webhooks are available.
    pub webhooks: bool,
    /// Messaging (WebSocket/SSE/fixed channels) is available.
    pub messaging: bool,
    /// Response templating is available.
    pub templating: bool,
    /// Network address rules are enforced for outbound requests.
    pub network_rules: bool,
}

/// Services and environment made available to extensions.
pub struct ExtensionServices {
    /// Effective server configuration.
    pub config: Arc<RmockConfig>,
    /// Clock used by deterministic helpers.
    pub clock: Arc<dyn Clock>,
    /// Random source.
    pub rng: Arc<dyn Rng>,
    /// Identifier generator.
    pub ids: Arc<dyn IdGenerator>,
    /// User-facing event sink.
    pub notifier: Arc<dyn Notifier>,
    /// Stub mapping store.
    pub stub_service: Arc<StubMappingService>,
    /// Shared template engine, when templating is enabled.
    pub template_engine: Option<Arc<TemplateEngine>>,
    /// Directory containing `__files`.
    pub files_root: PathBuf,
    /// Outbound HTTP client, when configured.
    pub http: Option<Arc<dyn HttpClient>>,
    /// Additional capabilities.
    pub capabilities: ExtensionCapabilities,
}

impl std::fmt::Debug for ExtensionServices {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExtensionServices")
            .field("files_root", &self.files_root)
            .field("template_engine", &self.template_engine.is_some())
            .field("http", &self.http.is_some())
            .field("capabilities", &self.capabilities)
            .finish_non_exhaustive()
    }
}

/// A sub-event attached to a serve event.
#[derive(Clone, Debug, PartialEq)]
pub struct SubEvent {
    /// Event type, for example `WEBHOOK_REQUEST`.
    pub kind: String,
    /// Optional time offset from the start of the serve event.
    pub time_offset_nanos: Option<u64>,
    /// Arbitrary event data.
    pub data: Value,
}

impl SubEvent {
    /// Creates a sub-event.
    pub fn new(kind: impl Into<String>, data: Value) -> Self {
        Self {
            kind: kind.into(),
            time_offset_nanos: None,
            data,
        }
    }

    /// Creates an error sub-event with a `message` field.
    pub fn error(message: impl Into<String>) -> Self {
        Self::new("ERROR", json!({ "message": message.into() }))
    }

    /// Serialises the sub-event in admin API form.
    pub fn to_json(&self) -> Value {
        json!({
            "type": self.kind,
            "timeOffsetNanos": self.time_offset_nanos,
            "data": self.data
        })
    }
}

/// A serve event as seen by extension hooks.
///
/// This is a data-transfer view of the engine's journal event. The engine
/// adapts its internal event to this type before invoking extensions.
#[derive(Clone, Debug)]
pub struct ServeEvent {
    /// Event ID.
    pub id: Uuid,
    /// Served request.
    pub request: Request,
    /// Matched stub, when any.
    pub stub_mapping: Option<StubMapping>,
    /// Response definition, when any.
    pub response_definition: Option<ResponseDefinition>,
    /// Sent response, when available.
    pub response: Option<Response>,
    /// Whether the request matched a stub exactly.
    pub was_matched: bool,
    /// Timing data.
    pub timing: Timing,
    /// Sub-events.
    pub sub_events: Vec<SubEvent>,
}

impl ServeEvent {
    /// Creates a phase event that has not matched a stub.
    pub fn new(request: Request) -> Self {
        Self {
            id: Uuid::new_v4(),
            request,
            stub_mapping: None,
            response_definition: None,
            response: None,
            was_matched: false,
            timing: Timing::default(),
            sub_events: Vec::new(),
        }
    }

    /// Returns the name or ID of the matched stub, or a placeholder.
    pub fn stub_display_name(&self) -> String {
        self.stub_mapping
            .as_ref()
            .and_then(|mapping| {
                mapping
                    .name
                    .clone()
                    .or_else(|| Some(mapping.id.to_string()))
            })
            .unwrap_or_else(|| "<no name or id>".to_owned())
    }
}

/// Sink used by asynchronous extensions to append sub-events to the journal.
pub trait ServeEventSink: Send + Sync {
    /// Appends a sub-event to the serve event with the supplied ID.
    fn append_sub_event(&self, event_id: Uuid, sub_event: SubEvent);
}

/// Serve event lifecycle phases.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ServeEventPhase {
    /// Before request matching.
    BeforeMatch,
    /// After a stub was selected.
    AfterMatch,
    /// Before the response is sent.
    BeforeResponseSent,
    /// After the response has been fully served.
    AfterComplete,
}

impl ServeEventPhase {
    /// Parses the Java `RequestPhase` spelling.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().replace('-', "_").to_ascii_uppercase().as_str() {
            "BEFORE_MATCH" => Some(Self::BeforeMatch),
            "AFTER_MATCH" => Some(Self::AfterMatch),
            "BEFORE_RESPONSE_SENT" => Some(Self::BeforeResponseSent),
            "AFTER_COMPLETE" => Some(Self::AfterComplete),
            _ => None,
        }
    }

    /// Returns the Java spelling of the phase.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::BeforeMatch => "BEFORE_MATCH",
            Self::AfterMatch => "AFTER_MATCH",
            Self::BeforeResponseSent => "BEFORE_RESPONSE_SENT",
            Self::AfterComplete => "AFTER_COMPLETE",
        }
    }
}

/// Result of a custom request matcher.
#[derive(Clone, Debug, PartialEq)]
pub struct MatcherOutcome {
    /// Distance from an exact match. `0.0` is exact, `1.0` is no match.
    pub distance: f64,
    /// Optional human-readable difference.
    pub detail: Option<String>,
}

impl MatcherOutcome {
    /// Creates an exact match.
    pub fn exact() -> Self {
        Self {
            distance: 0.0,
            detail: None,
        }
    }

    /// Creates a complete miss.
    pub fn no_match() -> Self {
        Self {
            distance: 1.0,
            detail: None,
        }
    }

    /// Creates a partial match with a clamped distance.
    pub fn partial(distance: f64) -> Self {
        Self {
            distance: distance.clamp(0.0, 1.0),
            detail: None,
        }
    }

    /// Adds a detail message.
    #[must_use]
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Converts a boolean into an exact/no-match outcome.
    pub fn of(matches: bool) -> Self {
        if matches {
            Self::exact()
        } else {
            Self::no_match()
        }
    }

    /// Returns true when the outcome is exact.
    pub fn is_exact(&self) -> bool {
        self.distance == 0.0
    }
}

/// Action returned by request filters.
#[allow(clippy::large_enum_variant)]
pub enum RequestFilterAction {
    /// Continue processing with the supplied request.
    Continue(Request),
    /// Stop processing and send the supplied response.
    Stop(Response),
}

/// A parsed serve event listener reference from a stub mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct ServeEventListenerDefinition {
    /// Listener name.
    pub name: String,
    /// Phases the listener should fire for. `None` means all phases.
    pub request_phases: Option<Vec<ServeEventPhase>>,
    /// Listener parameters.
    pub parameters: Metadata,
}

impl ServeEventListenerDefinition {
    /// Parses a listener definition.
    pub fn from_json(value: &Value) -> Result<Self, ExtensionError> {
        let object = value
            .as_object()
            .ok_or_else(|| ExtensionError::new("serve event listener must be an object"))?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ExtensionError::new("serve event listener name is required"))?;
        let request_phases = object
            .get("requestPhases")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter_map(ServeEventPhase::parse)
                    .collect::<Vec<_>>()
            });
        let parameters = object
            .get("parameters")
            .cloned()
            .map(Metadata::from_value)
            .transpose()
            .map_err(|error| ExtensionError::new(error.to_string()))?
            .unwrap_or_default();
        Ok(Self {
            name: name.to_owned(),
            request_phases,
            parameters,
        })
    }

    /// Returns true when the listener should fire for the phase.
    pub fn should_fire_for(&self, phase: ServeEventPhase) -> bool {
        self.request_phases
            .as_ref()
            .is_none_or(|phases| phases.contains(&phase))
    }
}

/// A parsed post-serve action reference from a stub mapping.
#[derive(Clone, Debug, PartialEq)]
pub struct PostServeActionDefinition {
    /// Action name.
    pub name: String,
    /// Action parameters.
    pub parameters: Metadata,
}

impl PostServeActionDefinition {
    /// Parses a post-serve action definition.
    pub fn from_json(value: &Value) -> Result<Self, ExtensionError> {
        let object = value
            .as_object()
            .ok_or_else(|| ExtensionError::new("post-serve action must be an object"))?;
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| ExtensionError::new("post-serve action name is required"))?;
        let parameters = object
            .get("parameters")
            .cloned()
            .map(Metadata::from_value)
            .transpose()
            .map_err(|error| ExtensionError::new(error.to_string()))?
            .unwrap_or_default();
        Ok(Self {
            name: name.to_owned(),
            parameters,
        })
    }
}

/// A webhook request definition, JSON-compatible with Java Rmock.
#[derive(Clone, Debug, PartialEq)]
pub struct WebhookDefinition {
    /// HTTP method. Defaults to `POST`.
    pub method: String,
    /// Absolute webhook URL.
    pub url: String,
    /// Request headers.
    pub headers: Headers,
    /// Request body.
    pub body: Entity,
    /// Delay distribution before the request is sent.
    pub delay: Option<DelayDistribution>,
    /// Extra parameters made available to templates.
    pub parameters: Metadata,
}

impl WebhookDefinition {
    /// Creates an empty definition.
    pub fn new() -> Self {
        Self {
            method: "POST".to_owned(),
            url: String::new(),
            headers: Headers::new(),
            body: Entity::empty(),
            delay: None,
            parameters: Metadata::new(),
        }
    }

    /// Parses a webhook definition from listener parameters.
    pub fn from_parameters(parameters: &Metadata) -> Result<Self, ExtensionError> {
        Self::from_json(&parameters.as_value())
    }

    /// Parses a webhook definition from JSON.
    pub fn from_json(value: &Value) -> Result<Self, ExtensionError> {
        let object = value
            .as_object()
            .ok_or_else(|| ExtensionError::new("webhook definition must be an object"))?;
        let method = object
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or("POST")
            .to_owned();
        let url = object
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| ExtensionError::new("webhook url is required"))?
            .to_owned();
        if url.is_empty() {
            return Err(ExtensionError::new("webhook url must not be empty"));
        }

        let mut sanitized = value.clone();
        if let Some(object) = sanitized.as_object_mut() {
            object.retain(|_, value| !value.is_null());
        }
        let response = ResponseDefinition::from_json(&sanitized)
            .map_err(|error| ExtensionError::new(format!("invalid webhook definition: {error}")))?;
        let delay = object
            .get("delay")
            .filter(|value| !value.is_null())
            .map(|value| {
                serde_json::from_value::<DelayDistribution>(value.clone())
                    .map_err(|error| ExtensionError::new(format!("invalid webhook delay: {error}")))
            })
            .transpose()?
            .or(response.delay_distribution);

        let mut extra = Metadata::new();
        for (key, value) in object {
            if matches!(
                key.as_str(),
                "method"
                    | "url"
                    | "headers"
                    | "body"
                    | "jsonBody"
                    | "base64Body"
                    | "bodyFileName"
                    | "delay"
            ) {
                continue;
            }
            if key == "parameters" {
                if let Some(nested) = value.as_object() {
                    for (nested_key, nested_value) in nested {
                        extra.insert(nested_key.clone(), nested_value.clone());
                    }
                }
                continue;
            }
            extra.insert(key.clone(), value.clone());
        }

        Ok(Self {
            method,
            url,
            headers: response.headers,
            body: response.body,
            delay,
            parameters: extra,
        })
    }

    /// Serialises the definition to JSON.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("method".to_owned(), Value::String(self.method.clone()));
        object.insert("url".to_owned(), Value::String(self.url.clone()));
        if !self.headers.is_empty() {
            object.insert(
                "headers".to_owned(),
                serde_json::to_value(&self.headers).unwrap_or(Value::Null),
            );
        }
        match &self.body {
            Entity::Empty => {}
            Entity::Text { data, .. } => {
                object.insert("body".to_owned(), Value::String(data.clone()));
            }
            Entity::Json(value) => {
                object.insert("jsonBody".to_owned(), value.clone());
            }
            Entity::Binary(bytes) => {
                object.insert(
                    "base64Body".to_owned(),
                    Value::String(STANDARD.encode(bytes)),
                );
            }
            Entity::File(path) => {
                object.insert(
                    "bodyFileName".to_owned(),
                    Value::String(path.to_string_lossy().into_owned()),
                );
            }
            Entity::BlobRef(_) => {}
        }
        if let Some(delay) = &self.delay {
            object.insert(
                "delay".to_owned(),
                serde_json::to_value(delay).unwrap_or(Value::Null),
            );
        }
        for (key, value) in self.parameters.iter() {
            object.insert(key.clone(), value.clone());
        }
        Value::Object(object)
    }

    /// Returns the parsed absolute URL.
    pub fn absolute_url(&self) -> Result<AbsoluteUrl, ExtensionError> {
        let url = AbsoluteUrl::parse(self.url.clone())
            .map_err(|error| ExtensionError::new(format!("invalid webhook url: {error}")))?;
        if !url.scheme().is_http() && !url.scheme().is_https() {
            return Err(ExtensionError::new(format!(
                "webhook url must use http or https, got {}",
                url.scheme()
            )));
        }
        Ok(url)
    }

    /// Samples the configured delay in milliseconds.
    pub fn delay_sample_millis(&self, rng: &dyn Rng) -> u64 {
        let Some(delay) = &self.delay else {
            return 0;
        };
        match delay {
            DelayDistribution::Fixed { milliseconds } => u64::from(*milliseconds),
            DelayDistribution::Uniform { lower, upper } => {
                if upper <= lower {
                    u64::from(*lower)
                } else {
                    rng.gen_range(u64::from(*lower), u64::from(*upper) + 1)
                }
            }
            DelayDistribution::LogNormal {
                median,
                sigma,
                max_value,
            } => {
                let z = standard_normal(rng);
                let sample = f64::from(*median) * (sigma * z).exp();
                let sample = max_value.map_or(sample, |max_value| sample.min(max_value));
                sample.max(0.0) as u64
            }
        }
    }
}

impl Default for WebhookDefinition {
    fn default() -> Self {
        Self::new()
    }
}

fn standard_normal(rng: &dyn Rng) -> f64 {
    let u1 = rng.next_f64().max(f64::MIN_POSITIVE);
    let u2 = rng.next_f64();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// An admin API route contributed by an extension.
#[derive(Clone)]
pub struct AdminRoute {
    /// HTTP method name, for example `GET`.
    pub method: String,
    /// Path template relative to `/__admin`.
    pub path_template: String,
    /// Route handler.
    pub handler: Arc<dyn AdminRouteHandler>,
}

impl AdminRoute {
    /// Creates an admin route.
    pub fn new(
        method: impl Into<String>,
        path_template: impl Into<String>,
        handler: Arc<dyn AdminRouteHandler>,
    ) -> Self {
        Self {
            method: method.into(),
            path_template: path_template.into(),
            handler,
        }
    }
}

impl fmt::Debug for AdminRoute {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminRoute")
            .field("method", &self.method)
            .field("path_template", &self.path_template)
            .finish_non_exhaustive()
    }
}

/// Context supplied to extension admin route handlers.
pub struct AdminApiContext {
    /// Server version.
    pub version: String,
    /// Extension services.
    pub services: Arc<ExtensionServices>,
}

impl fmt::Debug for AdminApiContext {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AdminApiContext")
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Handler for an extension-contributed admin route.
pub trait AdminRouteHandler: Send + Sync {
    /// Handles the request and returns a response.
    fn handle(
        &self,
        request: &Request,
        context: &AdminApiContext,
    ) -> Result<Response, ExtensionError>;
}

impl<F> AdminRouteHandler for F
where
    F: Fn(&Request, &AdminApiContext) -> Result<Response, ExtensionError> + Send + Sync,
{
    fn handle(
        &self,
        request: &Request,
        context: &AdminApiContext,
    ) -> Result<Response, ExtensionError> {
        self(request, context)
    }
}

#[cfg(test)]
mod tests {
    use rm_core::DelayDistribution;
    use serde_json::json;

    use super::{ExtensionName, ServeEventPhase, WebhookDefinition};

    #[test]
    fn extension_names_reject_empty_values() {
        assert!(ExtensionName::new("").is_err());
        assert_eq!(ExtensionName::new("demo").expect("name").as_str(), "demo");
    }

    #[test]
    fn webhook_definition_roundtrips_extra_parameters() {
        let definition = WebhookDefinition::from_json(&json!({
            "method": "POST",
            "url": "http://localhost/callback",
            "headers": { "X-Multi": ["one", "two"] },
            "body": "hello",
            "delay": { "type": "fixed", "milliseconds": 25 },
            "one": "two"
        }))
        .expect("definition");

        assert_eq!(definition.method, "POST");
        assert_eq!(definition.body.as_text(), Some("hello"));
        assert_eq!(definition.parameters.get("one"), Some(&json!("two")));
        let value = definition.to_json();
        assert_eq!(value["one"], "two");
        assert_eq!(value["url"], "http://localhost/callback");
    }

    #[test]
    fn webhook_definition_parses_java_body_sources_and_delay() {
        let body = WebhookDefinition::from_json(&json!({
            "url": "http://localhost/callback",
            "method": "POST",
            "body": "text"
        }))
        .expect("body");
        assert_eq!(body.body.as_text(), Some("text"));

        let json_body = WebhookDefinition::from_json(&json!({
            "url": "http://localhost/callback",
            "jsonBody": { "key": "value" }
        }))
        .expect("json body");
        assert_eq!(json_body.body.as_json(), Some(&json!({ "key": "value" })));

        let binary = WebhookDefinition::from_json(&json!({
            "url": "http://localhost/callback",
            "base64Body": "aGVsbG8="
        }))
        .expect("binary body");
        assert_eq!(binary.body.as_bytes(), Some(b"hello".as_slice()));

        let file = WebhookDefinition::from_json(&json!({
            "url": "http://localhost/callback",
            "bodyFileName": "webhooks/body.json"
        }))
        .expect("file body");
        assert!(file.body.as_text().is_none());

        let delay = WebhookDefinition::from_json(&json!({
            "url": "http://localhost/callback",
            "delay": { "type": "uniform", "lower": 10, "upper": 20 }
        }))
        .expect("delay");
        assert_eq!(
            delay.delay,
            Some(DelayDistribution::Uniform {
                lower: 10,
                upper: 20
            })
        );
        assert_eq!(delay.to_json()["delay"]["type"], "uniform");
    }

    #[test]
    fn webhook_definition_rejects_non_http_urls() {
        let definition = WebhookDefinition::from_json(&json!({
            "url": "file:///etc/passwd"
        }))
        .expect("definition");
        assert!(definition.absolute_url().is_err());
    }

    #[test]
    fn parses_serve_event_phases() {
        assert_eq!(
            ServeEventPhase::parse("BEFORE_MATCH"),
            Some(ServeEventPhase::BeforeMatch)
        );
        assert_eq!(
            ServeEventPhase::parse("after-complete"),
            Some(ServeEventPhase::AfterComplete)
        );
    }
}
