// SPDX-License-Identifier: Apache-2.0

//! Recording: request capture, stub generation, scenarios and persistence.

use std::{
    collections::{BTreeMap, HashMap},
    fs,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex},
};

use rm_core::{Entity, Metadata, Request, ResponseDefinition, url::PathAndQuery};
use rm_matching::{
    MultiValuePattern, RegexSource, RequestPattern, StringValuePattern, UrlPattern, XmlOptions,
};
use rm_store::{StubMapping, StubMappingService};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::journal::{Journal, ServeEvent};

/// Recording lifecycle status.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum RecordingStatus {
    /// Recording has never been started.
    #[default]
    NeverStarted,
    /// Recording is in progress.
    Recording,
    /// Recording was stopped.
    Stopped,
}

impl RecordingStatus {
    /// Returns the Java-compatible status name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NeverStarted => "NeverStarted",
            Self::Recording => "Recording",
            Self::Stopped => "Stopped",
        }
    }
}

/// Header capture configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CaptureHeadersSpec {
    /// Compare header values case-insensitively.
    pub case_insensitive: bool,
}

/// Request body pattern selection for recorded stubs.
#[derive(Clone, Debug, PartialEq)]
pub enum RequestBodyPatternFactory {
    /// Detect JSON, XML and binary bodies automatically.
    Auto {
        /// Ignore array order.
        ignore_array_order: bool,
        /// Ignore extra object properties.
        ignore_extra_elements: bool,
        /// Compare plain text case-insensitively.
        case_insensitive: bool,
    },
    /// Plain text equality.
    EqualTo {
        /// Compare case-insensitively.
        case_insensitive: bool,
    },
    /// JSON equality.
    EqualToJson {
        /// Ignore array order.
        ignore_array_order: bool,
        /// Ignore extra object properties.
        ignore_extra_elements: bool,
    },
    /// XML equality.
    EqualToXml,
}

impl Default for RequestBodyPatternFactory {
    fn default() -> Self {
        Self::Auto {
            ignore_array_order: true,
            ignore_extra_elements: true,
            case_insensitive: false,
        }
    }
}

/// Snapshot output format.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SnapshotOutputFormat {
    /// Return full stub mappings.
    #[default]
    Full,
    /// Return generated stub IDs.
    Ids,
}

/// Criteria controlling when a response body is written to a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResponseDefinitionBodyMatcher {
    /// Text body threshold in bytes.
    pub text_size_threshold: u64,
    /// Binary body threshold in bytes.
    pub binary_size_threshold: u64,
}

impl Default for ResponseDefinitionBodyMatcher {
    fn default() -> Self {
        Self {
            text_size_threshold: 10_240,
            binary_size_threshold: 0,
        }
    }
}

impl ResponseDefinitionBodyMatcher {
    /// Returns true when the response body should be extracted.
    pub fn matches(&self, definition: &ResponseDefinition) -> bool {
        if matches!(definition.body, Entity::File(_) | Entity::BlobRef(_)) {
            return false;
        }
        let text = is_text_mime(content_type(&definition.headers));
        if text {
            let length = inline_text(&definition.body)
                .map(|text| text.chars().count() as u64)
                .unwrap_or(0);
            length > self.text_size_threshold
        } else {
            let length = inline_bytes(&definition.body)
                .map(|bytes| bytes.len() as u64)
                .unwrap_or(0);
            length > self.binary_size_threshold
        }
    }
}

/// Request filters applied to recorded serve events.
#[derive(Clone, Debug, Default)]
pub struct ProxiedServeEventFilters {
    /// Request pattern filter.
    pub filters: Option<RequestPattern>,
    /// Serve event IDs to include.
    pub ids: Option<Vec<Uuid>>,
    /// Include non-proxied serve events.
    pub allow_non_proxied: bool,
}

impl ProxiedServeEventFilters {
    /// Returns true when the serve event should be recorded.
    pub fn matches(&self, event: &ServeEvent) -> bool {
        if !self.allow_non_proxied
            && !event
                .response_definition
                .as_ref()
                .is_some_and(ResponseDefinition::is_proxy_response)
        {
            return false;
        }
        if let Some(pattern) = &self.filters
            && !pattern.matches(&event.request)
        {
            return false;
        }
        if let Some(ids) = &self.ids
            && !ids.contains(&event.id)
        {
            return false;
        }
        true
    }
}

/// Recording options, mirroring the Java `RecordSpec`.
#[derive(Clone, Debug)]
pub struct RecordSpec {
    /// Upstream base URL used when recording starts.
    pub target_base_url: Option<String>,
    /// Serve event filters.
    pub filters: ProxiedServeEventFilters,
    /// Request headers to capture.
    pub capture_headers: BTreeMap<String, CaptureHeadersSpec>,
    /// Request body pattern factory.
    pub request_body_pattern: RequestBodyPatternFactory,
    /// Response body extraction criteria.
    pub extract_body_criteria: Option<ResponseDefinitionBodyMatcher>,
    /// Snapshot output format.
    pub output_format: SnapshotOutputFormat,
    /// Persist generated mappings.
    pub persist: bool,
    /// Record repeated requests as scenarios.
    pub repeats_as_scenarios: bool,
    /// Stub mapping transformers to run.
    pub transformers: Vec<String>,
    /// Transformer parameters.
    pub transformer_parameters: Metadata,
}

impl Default for RecordSpec {
    fn default() -> Self {
        Self {
            target_base_url: None,
            filters: ProxiedServeEventFilters::default(),
            capture_headers: BTreeMap::new(),
            request_body_pattern: RequestBodyPatternFactory::default(),
            extract_body_criteria: None,
            output_format: SnapshotOutputFormat::Full,
            persist: true,
            repeats_as_scenarios: true,
            transformers: Vec::new(),
            transformer_parameters: Metadata::new(),
        }
    }
}

impl RecordSpec {
    /// Parses a record specification.
    pub fn from_json(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "record spec must be a JSON object".to_owned())?;
        let mut spec = Self {
            target_base_url: object
                .get("targetBaseUrl")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            ..Self::default()
        };

        if let Some(filters) = object.get("filters")
            && !filters.is_null()
        {
            spec.filters = parse_filters(filters)?;
        }

        if let Some(capture) = object.get("captureHeaders").and_then(Value::as_object) {
            for (name, value) in capture {
                let case_insensitive = json_bool(value.get("caseInsensitive")).unwrap_or(false);
                spec.capture_headers
                    .insert(name.clone(), CaptureHeadersSpec { case_insensitive });
            }
        }

        if let Some(pattern) = object.get("requestBodyPattern")
            && !pattern.is_null()
        {
            spec.request_body_pattern = parse_body_pattern_factory(pattern)?;
        }

        if let Some(criteria) = object.get("extractBodyCriteria")
            && !criteria.is_null()
        {
            let criteria = criteria
                .as_object()
                .ok_or_else(|| "extractBodyCriteria must be an object".to_owned())?;
            spec.extract_body_criteria = Some(ResponseDefinitionBodyMatcher {
                text_size_threshold: parse_threshold(criteria.get("textSizeThreshold"))?,
                binary_size_threshold: parse_threshold(criteria.get("binarySizeThreshold"))?,
            });
        }

        if let Some(format) = object.get("outputFormat").and_then(Value::as_str) {
            spec.output_format = match format.to_ascii_lowercase().as_str() {
                "full" => SnapshotOutputFormat::Full,
                "ids" => SnapshotOutputFormat::Ids,
                _ => return Err("Invalid output format".to_owned()),
            };
        }
        if let Some(persist) = json_bool(object.get("persist")) {
            spec.persist = persist;
        }
        if let Some(repeats) = json_bool(object.get("repeatsAsScenarios")) {
            spec.repeats_as_scenarios = repeats;
        }
        if let Some(transformers) = object.get("transformers").and_then(Value::as_array) {
            spec.transformers = transformers
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect();
        }
        if let Some(parameters) = object.get("transformerParameters") {
            spec.transformer_parameters =
                Metadata::from_value(parameters.clone()).map_err(|error| error.to_string())?;
        }

        Ok(spec)
    }
}

fn parse_filters(value: &Value) -> Result<ProxiedServeEventFilters, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "filters must be an object".to_owned())?;
    let filters = RequestPattern::from_json(value).map_err(|error| error.to_string())?;
    let ids = object
        .get("ids")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(|value| {
                    Uuid::parse_str(value).map_err(|_| format!("{value} is not a valid UUID"))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    Ok(ProxiedServeEventFilters {
        filters: Some(filters),
        ids,
        allow_non_proxied: json_bool(object.get("allowNonProxied")).unwrap_or(false),
    })
}

fn json_bool(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(value) => Some(*value),
        Value::String(value) => value.parse().ok(),
        _ => None,
    }
}

fn parse_body_pattern_factory(value: &Value) -> Result<RequestBodyPatternFactory, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "requestBodyPattern must be an object".to_owned())?;
    let matcher = object
        .get("matcher")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    let case_insensitive = json_bool(object.get("caseInsensitive")).unwrap_or(false);

    Ok(match matcher.to_ascii_lowercase().as_str() {
        "auto" => RequestBodyPatternFactory::Auto {
            ignore_array_order: json_bool(object.get("ignoreArrayOrder")).unwrap_or(true),
            ignore_extra_elements: json_bool(object.get("ignoreExtraElements")).unwrap_or(true),
            case_insensitive,
        },
        "equalto" => RequestBodyPatternFactory::EqualTo { case_insensitive },
        "equaltojson" => RequestBodyPatternFactory::EqualToJson {
            ignore_array_order: json_bool(object.get("ignoreArrayOrder")).unwrap_or(false),
            ignore_extra_elements: json_bool(object.get("ignoreExtraElements")).unwrap_or(false),
        },
        "equaltoxml" => RequestBodyPatternFactory::EqualToXml,
        other => return Err(format!("Invalid request body pattern matcher {other}")),
    })
}

fn parse_threshold(value: Option<&Value>) -> Result<u64, String> {
    match value {
        None | Some(Value::Null) => Ok(u64::MAX),
        Some(Value::Number(number)) => number
            .as_u64()
            .ok_or_else(|| "body size threshold must be a non-negative integer".to_owned()),
        Some(Value::String(value)) => parse_filesize(value),
        Some(other) => Err(format!("invalid body size threshold {other}")),
    }
}

fn parse_filesize(input: &str) -> Result<u64, String> {
    let cleaned = input.trim().replace(',', ".").to_ascii_lowercase();
    let cleaned = cleaned.trim_end_matches('b').trim();
    let (number, unit) = cleaned.split_at(
        cleaned
            .find(|character: char| !character.is_ascii_digit() && character != '.')
            .unwrap_or(cleaned.len()),
    );
    let value: f64 = number
        .parse()
        .map_err(|_| format!("Invalid size string: \"{input}\""))?;
    let scale: f64 = match unit.trim() {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1024.0 * 1024.0,
        "g" => 1024.0 * 1024.0 * 1024.0,
        other => return Err(format!("Invalid size unit: {other}")),
    };
    Ok((value * scale).round() as u64)
}

/// A recorded error.
#[derive(Clone, Debug)]
pub enum RecordError {
    /// Stub generation or transformation failed for an event.
    StubGenerationFailure {
        /// Failure reason.
        reason: String,
        /// Original serve event.
        original_serve_event: Box<ServeEvent>,
    },
}

impl RecordError {
    /// Serialises the error.
    pub fn to_json(&self) -> Value {
        match self {
            Self::StubGenerationFailure {
                reason,
                original_serve_event,
            } => json!({
                "errorType": "stub-generation-failure",
                "reason": reason,
                "originalServeEvent": original_serve_event.to_json()
            }),
        }
    }
}

/// The result of a snapshot operation.
#[derive(Clone, Debug)]
pub enum SnapshotRecordResult {
    /// Full mappings output.
    Full {
        /// Generated mappings.
        mappings: Vec<StubMapping>,
        /// Generation errors.
        errors: Vec<RecordError>,
    },
    /// ID-only output.
    Ids {
        /// Generated mapping IDs.
        ids: Vec<Uuid>,
        /// Generation errors.
        errors: Vec<RecordError>,
    },
}

impl SnapshotRecordResult {
    /// Creates an empty full result.
    pub fn empty() -> Self {
        Self::Full {
            mappings: Vec::new(),
            errors: Vec::new(),
        }
    }

    /// Serialises the snapshot.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Full { mappings, errors } => json!({
                "mappings": mappings.iter().map(StubMapping::to_json).collect::<Vec<_>>(),
                "errors": errors.iter().map(RecordError::to_json).collect::<Vec<_>>()
            }),
            Self::Ids { ids, errors } => json!({
                "ids": ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                "errors": errors.iter().map(RecordError::to_json).collect::<Vec<_>>()
            }),
        }
    }
}

/// Errors produced by recorder operations.
#[derive(Debug, thiserror::Error)]
pub enum RecordingError {
    /// Recording is not in progress.
    #[error("Not currently recording.")]
    NotRecording,
    /// The mapping store rejected an operation.
    #[error("{0}")]
    Store(String),
}

/// Transformer applied to serve events before stub generation.
pub trait RecorderServeEventTransformer: Send + Sync {
    /// Returns the transformed event, or `None` to drop it.
    fn transform(&self, event: ServeEvent) -> Option<ServeEvent>;
}

/// Transformer applied to generated stub mappings.
pub trait RecordingStubMappingTransformer: Send + Sync {
    /// Returns the transformer name.
    fn name(&self) -> &str;

    /// Returns true when the transformer applies without being requested.
    fn apply_globally(&self) -> bool {
        false
    }

    /// Transforms a generated mapping.
    fn transform(
        &self,
        mapping: StubMapping,
        parameters: &Metadata,
        serve_event: &ServeEvent,
    ) -> Result<StubMapping, String>;
}

/// Registered recording transformer hooks.
#[derive(Clone, Default)]
pub struct RecordingTransformers {
    /// Serve event transformers.
    pub serve_event: Vec<Arc<dyn RecorderServeEventTransformer>>,
    /// Stub mapping transformers.
    pub stub_mapping: Vec<Arc<dyn RecordingStubMappingTransformer>>,
}

#[derive(Clone, Debug)]
struct RecorderState {
    status: RecordingStatus,
    proxy_mapping: Option<StubMapping>,
    spec: RecordSpec,
    starting_serve_event_id: Option<Uuid>,
    finishing_serve_event_id: Option<Uuid>,
}

impl Default for RecorderState {
    fn default() -> Self {
        Self {
            status: RecordingStatus::NeverStarted,
            proxy_mapping: None,
            spec: RecordSpec::default(),
            starting_serve_event_id: None,
            finishing_serve_event_id: None,
        }
    }
}

/// Captures serve events and generates stub mappings.
pub struct Recorder {
    service: Arc<StubMappingService>,
    journal: Arc<Journal>,
    files_root: PathBuf,
    transformers: RecordingTransformers,
    state: Mutex<RecorderState>,
}

impl Recorder {
    /// Creates a recorder.
    pub fn new(
        service: Arc<StubMappingService>,
        journal: Arc<Journal>,
        files_root: impl Into<PathBuf>,
        transformers: RecordingTransformers,
    ) -> Self {
        Self {
            service,
            journal,
            files_root: files_root.into(),
            transformers,
            state: Mutex::new(RecorderState::default()),
        }
    }

    /// Returns the current status.
    pub fn status(&self) -> RecordingStatus {
        self.state().status
    }

    /// Starts recording.
    pub fn start(&self, spec: RecordSpec) -> Result<(), RecordingError> {
        let mut state = self.state();
        if state.status == RecordingStatus::Recording {
            return Ok(());
        }

        let proxy_mapping = self.create_proxy_mapping(&spec)?;
        let starting_serve_event_id = self.journal.all().first().map(|event| event.id);
        *state = RecorderState {
            status: RecordingStatus::Recording,
            proxy_mapping,
            spec,
            starting_serve_event_id,
            finishing_serve_event_id: None,
        };
        Ok(())
    }

    /// Stops recording and returns the generated snapshot.
    pub fn stop(&self) -> Result<SnapshotRecordResult, RecordingError> {
        let (spec, proxy_mapping, starting) = {
            let state = self.state();
            if state.status != RecordingStatus::Recording {
                return Err(RecordingError::NotRecording);
            }
            (
                state.spec.clone(),
                state.proxy_mapping.clone(),
                state.starting_serve_event_id,
            )
        };

        let events = self.journal.all();
        let finishing = events.first().map(|event| event.id);

        {
            let mut state = self.state();
            state.status = RecordingStatus::Stopped;
            state.finishing_serve_event_id = finishing;
        }

        if let Some(mapping) = proxy_mapping
            && self.service.get(mapping.id).is_some()
        {
            self.service
                .remove(mapping.id)
                .map_err(|error| RecordingError::Store(error.to_string()))?;
        }

        if events.is_empty() {
            return Ok(SnapshotRecordResult::empty());
        }

        let end_index = finishing
            .and_then(|id| events.iter().position(|event| event.id == id))
            .unwrap_or(0);
        let start_index = starting
            .and_then(|id| events.iter().position(|event| event.id == id))
            .unwrap_or(events.len());
        let events = if end_index <= start_index {
            events[end_index..start_index].to_vec()
        } else {
            Vec::new()
        };

        self.take_snapshot(events, spec)
    }

    /// Generates a snapshot from all journaled events.
    pub fn snapshot(&self, spec: RecordSpec) -> Result<SnapshotRecordResult, RecordingError> {
        self.take_snapshot(self.journal.all(), spec)
    }

    fn take_snapshot(
        &self,
        events: Vec<ServeEvent>,
        spec: RecordSpec,
    ) -> Result<SnapshotRecordResult, RecordingError> {
        let (generated, mut errors) = self.generate_stub_mappings(events, &spec);
        let transformed = self.apply_stub_transformers(generated, &spec, &mut errors);
        if !errors.is_empty() {
            tracing::error!(count = errors.len(), "recording snapshot produced errors");
        }
        let mut events_by_id = HashMap::new();
        for (event, mapping) in &transformed {
            events_by_id.insert(mapping.id, event.clone());
        }
        let generated = transformed
            .into_iter()
            .map(|(_, mapping)| mapping)
            .collect();
        let mut mappings = if !spec.repeats_as_scenarios {
            discard_repeated_requests(generated)
        } else {
            scenarios_from_repeats(generated)
        };

        if let Some(criteria) = &spec.extract_body_criteria {
            mappings = self.extract_bodies(mappings, criteria, &events_by_id, &mut errors);
        }

        let mut imported = Vec::with_capacity(mappings.len());
        for mapping in mappings {
            let mapping = self
                .service
                .add(mapping)
                .map_err(|error| RecordingError::Store(error.to_string()))?;
            imported.push(mapping);
        }

        Ok(match spec.output_format {
            SnapshotOutputFormat::Full => SnapshotRecordResult::Full {
                mappings: imported,
                errors,
            },
            SnapshotOutputFormat::Ids => SnapshotRecordResult::Ids {
                ids: imported.iter().map(|mapping| mapping.id).collect(),
                errors,
            },
        })
    }

    fn create_proxy_mapping(
        &self,
        spec: &RecordSpec,
    ) -> Result<Option<StubMapping>, RecordingError> {
        let Some(target) = spec
            .target_base_url
            .as_deref()
            .filter(|target| !target.is_empty())
        else {
            return Ok(None);
        };

        let url = UrlPattern::Regex(
            RegexSource::new(".*").map_err(|error| RecordingError::Store(error.to_string()))?,
        );
        let request = RequestPattern {
            method: Some(rm_core::RequestMethod::any()),
            url: Some(url),
            ..RequestPattern::default()
        };
        let response = ResponseDefinition {
            proxy_base_url: Some(target.to_owned()),
            ..ResponseDefinition::default()
        };
        let mapping = StubMapping::new(request, response);
        self.service
            .add(mapping.clone())
            .map(Some)
            .map_err(|error| RecordingError::Store(error.to_string()))
    }

    fn generate_stub_mappings(
        &self,
        events: Vec<ServeEvent>,
        spec: &RecordSpec,
    ) -> (Vec<(ServeEvent, StubMapping)>, Vec<RecordError>) {
        let mut generated = Vec::new();
        let mut errors = Vec::new();

        for event in events {
            if !spec.filters.matches(&event) {
                continue;
            }
            let Some(event) = self.apply_serve_event_transformers(event) else {
                continue;
            };
            match generate_stub_mapping(&event, spec) {
                Ok(mapping) => generated.push((event, mapping)),
                Err(reason) => errors.push(RecordError::StubGenerationFailure {
                    reason,
                    original_serve_event: Box::new(event),
                }),
            }
        }
        (generated, errors)
    }

    fn apply_serve_event_transformers(&self, mut event: ServeEvent) -> Option<ServeEvent> {
        for transformer in &self.transformers.serve_event {
            event = transformer.transform(event)?;
        }
        Some(event)
    }

    fn apply_stub_transformers(
        &self,
        generated: Vec<(ServeEvent, StubMapping)>,
        spec: &RecordSpec,
        errors: &mut Vec<RecordError>,
    ) -> Vec<(ServeEvent, StubMapping)> {
        let mut mappings = Vec::new();
        for (event, mapping) in generated {
            let mut current = Some(mapping);
            let mut failed = None;
            for transformer in &self.transformers.stub_mapping {
                if !transformer.apply_globally()
                    && !spec
                        .transformers
                        .iter()
                        .any(|name| name == transformer.name())
                {
                    continue;
                }
                let Some(mapping) = current.take() else {
                    break;
                };
                match transformer.transform(mapping, &spec.transformer_parameters, &event) {
                    Ok(transformed) => current = Some(transformed),
                    Err(reason) => {
                        failed = Some(reason);
                        break;
                    }
                }
            }
            if let Some(reason) = failed {
                errors.push(RecordError::StubGenerationFailure {
                    reason,
                    original_serve_event: Box::new(event),
                });
            } else if let Some(mapping) = current {
                mappings.push((event, mapping));
            }
        }
        mappings
    }

    fn extract_bodies(
        &self,
        mappings: Vec<StubMapping>,
        criteria: &ResponseDefinitionBodyMatcher,
        events: &HashMap<Uuid, ServeEvent>,
        errors: &mut Vec<RecordError>,
    ) -> Vec<StubMapping> {
        let mut result = Vec::with_capacity(mappings.len());
        for mut mapping in mappings {
            if !criteria.matches(&mapping.response) {
                result.push(mapping);
                continue;
            }
            match self.extract_body(&mut mapping) {
                Ok(()) => result.push(mapping),
                Err(reason) => {
                    let event = events
                        .get(&mapping.id)
                        .cloned()
                        .unwrap_or_else(synthetic_event);
                    errors.push(RecordError::StubGenerationFailure {
                        reason,
                        original_serve_event: Box::new(event),
                    });
                }
            }
        }
        result
    }

    fn extract_body(&self, mapping: &mut StubMapping) -> Result<(), String> {
        let body = inline_bytes(&mapping.response.body)
            .ok_or_else(|| "recorded response body is not inline".to_owned())?;
        let extension = body_extension(&mapping.request, &mapping.response.headers, &body);
        let filename = filename_for(mapping, extension);
        let path = self.files_root.join(&filename);
        atomic_write(&path, &body).map_err(|error| {
            format!(
                "failed to write recorded body file {}: {error}",
                path.display()
            )
        })?;
        mapping.response.body = Entity::file(filename);
        Ok(())
    }

    fn state(&self) -> std::sync::MutexGuard<'_, RecorderState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl std::fmt::Debug for Recorder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Recorder")
            .field("status", &self.status())
            .finish()
    }
}

fn synthetic_event() -> ServeEvent {
    ServeEvent::unmatched(
        Request::new(
            rm_core::RequestMethod::get(),
            PathAndQuery::parse("/").unwrap_or_default(),
        ),
        rm_core::Response::not_found(),
        rm_core::Timing::default(),
    )
}

fn generate_stub_mapping(event: &ServeEvent, spec: &RecordSpec) -> Result<StubMapping, String> {
    let response = event
        .response
        .as_ref()
        .ok_or_else(|| "serve event has no recorded response".to_owned())?;
    let request_pattern = request_pattern(&event.request, spec)?;
    let body = response_body(response);
    let mut response_definition = ResponseDefinition {
        status: response.status,
        body,
        ..ResponseDefinition::default()
    };
    for header in response.headers.iter() {
        let lower = header.name().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "content-encoding" | "content-length" | "transfer-encoding"
        ) {
            continue;
        }
        for value in header.values() {
            response_definition
                .headers
                .append(canonical_header_name(header.name()), value.clone());
        }
    }

    Ok(StubMapping {
        name: Some(sanitize_url(event.request.path().as_str())),
        persistent: spec.persist.then_some(true),
        request: request_pattern,
        response: response_definition,
        ..StubMapping::default()
    })
}

fn request_pattern(request: &Request, spec: &RecordSpec) -> Result<RequestPattern, String> {
    let mut pattern = RequestPattern {
        method: Some(request.method.clone()),
        ..RequestPattern::default()
    };

    if request.query_params.is_empty() {
        pattern.url = Some(UrlPattern::Exact(
            request.path_and_query.as_str().to_owned(),
        ));
    } else {
        pattern.url = Some(UrlPattern::PathExact(request.path().as_str().to_owned()));
        for (name, values) in request.query_params.iter() {
            let pattern_value = if values.len() == 1 {
                MultiValuePattern::Single(Box::new(StringValuePattern::EqualTo {
                    value: values[0].clone(),
                    case_insensitive: false,
                }))
            } else {
                MultiValuePattern::HasExactly(
                    values
                        .iter()
                        .map(|value| StringValuePattern::EqualTo {
                            value: value.clone(),
                            case_insensitive: false,
                        })
                        .collect(),
                )
            };
            pattern
                .query_parameters
                .insert(name.to_owned(), pattern_value);
        }
    }

    for (name, capture) in &spec.capture_headers {
        if let Some(value) = request.headers.get_first(name) {
            pattern.headers.insert(
                name.clone(),
                MultiValuePattern::Single(Box::new(StringValuePattern::EqualTo {
                    value: value.to_owned(),
                    case_insensitive: capture.case_insensitive,
                })),
            );
        }
    }

    if let Some(bytes) = entity_bytes(&request.body)
        && !bytes.is_empty()
    {
        pattern.body_patterns.push(body_pattern(
            &request.headers,
            &bytes,
            &spec.request_body_pattern,
        )?);
    }

    Ok(pattern)
}

fn body_pattern(
    headers: &rm_core::Headers,
    bytes: &[u8],
    factory: &RequestBodyPatternFactory,
) -> Result<StringValuePattern, String> {
    let mime = mime_type(headers);
    match factory {
        RequestBodyPatternFactory::Auto {
            ignore_array_order,
            ignore_extra_elements,
            case_insensitive,
        } => {
            if mime.contains("json") {
                if let Ok(expected) = serde_json::from_slice::<Value>(bytes) {
                    return Ok(StringValuePattern::EqualToJson {
                        expected,
                        ignore_array_order: *ignore_array_order,
                        ignore_extra_elements: *ignore_extra_elements,
                    });
                }
            } else if mime.contains("xml") {
                if let Ok(text) = std::str::from_utf8(bytes)
                    && roxmltree::Document::parse(text).is_ok()
                {
                    return Ok(StringValuePattern::EqualToXml {
                        expected: text.to_owned(),
                        options: XmlOptions::default(),
                    });
                }
            } else if mime == "multipart/form-data" {
                return Ok(StringValuePattern::Anything);
            } else if !mime.is_empty() && !is_text_mime(&mime) {
                return Ok(StringValuePattern::BinaryEqualTo {
                    bytes: bytes.to_vec(),
                });
            }
            Ok(StringValuePattern::EqualTo {
                value: String::from_utf8_lossy(bytes).into_owned(),
                case_insensitive: *case_insensitive,
            })
        }
        RequestBodyPatternFactory::EqualTo { case_insensitive } => {
            Ok(StringValuePattern::EqualTo {
                value: String::from_utf8_lossy(bytes).into_owned(),
                case_insensitive: *case_insensitive,
            })
        }
        RequestBodyPatternFactory::EqualToJson {
            ignore_array_order,
            ignore_extra_elements,
        } => {
            let expected = serde_json::from_slice::<Value>(bytes)
                .map_err(|error| format!("request body is not valid JSON: {error}"))?;
            Ok(StringValuePattern::EqualToJson {
                expected,
                ignore_array_order: *ignore_array_order,
                ignore_extra_elements: *ignore_extra_elements,
            })
        }
        RequestBodyPatternFactory::EqualToXml => Ok(StringValuePattern::EqualToXml {
            expected: String::from_utf8_lossy(bytes).into_owned(),
            options: XmlOptions::default(),
        }),
    }
}

fn response_body(response: &rm_core::Response) -> Entity {
    let Some(bytes) = entity_bytes(&response.body) else {
        return Entity::empty();
    };
    if bytes.is_empty() {
        return Entity::empty();
    }
    let bytes = decompress_gzip(bytes);
    if is_text_mime(&mime_type(&response.headers)) {
        Entity::text(String::from_utf8_lossy(&bytes).into_owned())
    } else {
        Entity::binary(bytes)
    }
}

fn decompress_gzip(bytes: Vec<u8>) -> Vec<u8> {
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return bytes;
    }
    let mut decoder = flate2::read::GzDecoder::new(bytes.as_slice());
    let mut decompressed = Vec::new();
    match std::io::Read::read_to_end(&mut decoder, &mut decompressed) {
        Ok(_) => decompressed,
        Err(_) => bytes,
    }
}

fn discard_repeated_requests(mappings: Vec<StubMapping>) -> Vec<StubMapping> {
    let mut seen = HashMap::new();
    let mut result = Vec::new();
    for mapping in mappings {
        let key = pattern_key(&mapping.request);
        let count = seen.entry(key).or_insert(0usize);
        *count += 1;
        if *count == 1 {
            result.push(mapping);
        }
    }
    result
}

fn scenarios_from_repeats(mappings: Vec<StubMapping>) -> Vec<StubMapping> {
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    let mut index_by_key: HashMap<String, usize> = HashMap::new();
    for (index, mapping) in mappings.iter().enumerate() {
        let key = pattern_key(&mapping.request);
        if let Some(group_index) = index_by_key.get(&key).copied() {
            groups[group_index].1.push(index);
        } else {
            index_by_key.insert(key.clone(), groups.len());
            groups.push((key, vec![index]));
        }
    }

    let mut replacements: HashMap<Uuid, StubMapping> = HashMap::new();
    let mut scenario_index = 0;
    for (_, indices) in groups.into_iter().filter(|(_, indices)| indices.len() > 1) {
        scenario_index += 1;
        let mut batch: Vec<StubMapping> = indices
            .iter()
            .map(|index| mappings[*index].clone())
            .collect();
        batch.reverse();
        let scenario_name = format!(
            "scenario-{scenario_index}-{}",
            url_pattern_path_parts(&batch[0].request)
        );
        let count = batch.len();
        for (position, mut mapping) in batch.into_iter().enumerate() {
            let state = position + 1;
            mapping.scenario_name = Some(scenario_name.clone());
            mapping.required_scenario_state = Some(if state == 1 {
                crate::scenarios::STARTED.to_owned()
            } else {
                format!("{scenario_name}-{state}")
            });
            if state < count {
                mapping.new_scenario_state = Some(format!("{scenario_name}-{}", state + 1));
            }
            replacements.insert(mapping.id, mapping);
        }
    }

    mappings
        .into_iter()
        .map(|mapping| replacements.get(&mapping.id).cloned().unwrap_or(mapping))
        .collect()
}

fn pattern_key(pattern: &RequestPattern) -> String {
    serde_json::to_string(&pattern.to_json()).unwrap_or_default()
}

fn url_pattern_path_parts(pattern: &RequestPattern) -> String {
    let expected = match &pattern.url {
        Some(UrlPattern::Exact(value)) => value.as_str(),
        Some(UrlPattern::PathExact(value)) => value.as_str(),
        Some(UrlPattern::Regex(regex)) => regex.as_str(),
        Some(UrlPattern::PathRegex(regex)) => regex.as_str(),
        Some(UrlPattern::PathTemplate(template)) => template.as_str(),
        None => "",
    };
    let path = expected
        .split_once('?')
        .map_or(expected, |(path, _)| path)
        .replace("\\?", "");
    path.split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn body_extension(
    request: &RequestPattern,
    headers: &rm_core::Headers,
    body: &[u8],
) -> &'static str {
    let mime = mime_type(headers);
    if mime.contains("json") {
        return "json";
    }
    if mime.contains("xml") {
        return "xml";
    }
    if mime.contains("text") {
        return "txt";
    }
    match mime.as_str() {
        "image/jpeg" => return "jpeg",
        "image/gif" => return "gif",
        "image/tiff" => return "tiff",
        "image/png" => return "png",
        "image/x-icon" => return "ico",
        "image/svg+xml" => return "svg",
        "audio/x-aiff" => return "aiff",
        "video/x-ms-asf" => return "asf",
        "video/mpeg" => return "mp2",
        "audio/mpeg" => return "mp3",
        "video/quicktime" => return "mov",
        "application/pdf" => return "pdf",
        _ => {}
    }
    if let Some(extension) = last_path_extension(request) {
        return extension;
    }
    if serde_json::from_slice::<Value>(body).is_ok() {
        "json"
    } else if std::str::from_utf8(body)
        .ok()
        .is_some_and(|text| roxmltree::Document::parse(text).is_ok())
    {
        "xml"
    } else {
        "txt"
    }
}

fn last_path_extension(request: &RequestPattern) -> Option<&'static str> {
    let expected = match &request.url {
        Some(UrlPattern::Exact(value)) => value.as_str(),
        Some(UrlPattern::PathExact(value)) => value.as_str(),
        _ => return None,
    };
    let last = expected
        .split('?')
        .next()
        .unwrap_or(expected)
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let extension = last.rsplit_once('.')?.1;
    Some(match extension {
        "json" => "json",
        "xml" => "xml",
        "txt" => "txt",
        "html" | "htm" => "html",
        "yaml" => "yaml",
        "csv" => "csv",
        _ => return None,
    })
}

fn filename_for(mapping: &StubMapping, extension: &str) -> String {
    let base = if let Some(name) = &mapping.name {
        name.clone()
    } else {
        let method = mapping
            .request
            .method
            .as_ref()
            .map_or("GET", |method| method.as_str());
        let url = match &mapping.request.url {
            Some(UrlPattern::Exact(value)) => value.as_str(),
            Some(UrlPattern::PathExact(value)) => value.as_str(),
            _ => "",
        };
        format!("{method}-{url}")
    };
    sanitize_filename(&format!("{base}-{}", mapping.id)) + "." + extension
}

fn sanitize_url(path: &str) -> String {
    let replaced = path.replace('/', "_");
    let replaced: String = replaced
        .chars()
        .map(|character| {
            if character.is_whitespace() {
                '-'
            } else {
                character
            }
        })
        .collect();
    let sanitized = sanitize_filename(&replaced);
    let trimmed = sanitized.trim_matches('_');
    trimmed.chars().take(200).collect()
}

fn sanitize_filename(value: &str) -> String {
    let mut sanitized = String::new();
    for (index, part) in value.split(' ').enumerate() {
        if index > 0 {
            sanitized.push('-');
        }
        sanitized.push_str(part);
    }
    sanitized
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
        })
        .flat_map(char::to_lowercase)
        .collect()
}

fn atomic_write(path: &FsPath, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp = path.with_file_name(format!(
        ".{}.tmp-{}",
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "body".to_owned()),
        Uuid::new_v4()
    ));
    if let Err(error) = fs::write(&temp, data) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    if path.exists() {
        fs::remove_file(path)?;
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    Ok(())
}

fn mime_type(headers: &rm_core::Headers) -> String {
    headers
        .get_first("content-type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn is_text_mime(mime: &str) -> bool {
    mime.contains("text")
        || mime.contains("json")
        || mime.contains("xml")
        || mime.contains("html")
        || mime.contains("yaml")
        || mime.contains("csv")
        || mime.contains("x-www-form-urlencoded")
}

fn canonical_header_name(name: &str) -> String {
    match name.to_ascii_lowercase().as_str() {
        "etag" => "ETag".to_owned(),
        "www-authenticate" => "WWW-Authenticate".to_owned(),
        "te" => "TE".to_owned(),
        "dnt" => "DNT".to_owned(),
        "x-xss-protection" => "X-XSS-Protection".to_owned(),
        _ => name
            .split('-')
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut characters = part.chars();
                match characters.next() {
                    Some(first) => {
                        first.to_ascii_uppercase().to_string()
                            + &characters.as_str().to_ascii_lowercase()
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join("-"),
    }
}

fn content_type(headers: &rm_core::Headers) -> &str {
    headers.get_first("content-type").unwrap_or_default()
}

fn inline_text(entity: &Entity) -> Option<String> {
    match entity {
        Entity::Text { data, .. } => Some(data.clone()),
        Entity::Json(value) => serde_json::to_string(value).ok(),
        Entity::Binary(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Entity::Empty | Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

fn inline_bytes(entity: &Entity) -> Option<Vec<u8>> {
    entity_bytes(entity)
}

fn entity_bytes(entity: &Entity) -> Option<Vec<u8>> {
    match entity {
        Entity::Empty => Some(Vec::new()),
        Entity::Text { data, .. } => Some(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value).ok(),
        Entity::Binary(bytes) => Some(bytes.clone()),
        Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

/// Returns true when a response is a proxy response.
pub fn is_recordable_proxy_response(definition: &ResponseDefinition) -> bool {
    definition.is_proxy_response()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rm_core::{Entity, Request, RequestMethod, Response, Timing, url::PathAndQuery};
    use rm_extension_api::{
        Extension, ExtensionError, ExtensionName, RecorderServeEventTransformer as ApiRecorder,
        ServeEvent as ApiServeEvent, StubMappingTransformer as ApiStubTransformer,
    };
    use serde_json::json;

    use super::{RecordSpec, Recorder, RecordingStatus, SnapshotOutputFormat, parse_filesize};
    use crate::{
        extensions::{ExtensionRecorderServeEventTransformer, ExtensionStubMappingTransformer},
        journal::{Journal, JournalOptions, ServeEvent},
        recording::RecordingTransformers,
    };

    struct DropRecorder;

    impl Extension for DropRecorder {
        fn name(&self) -> &ExtensionName {
            static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
            NAME.get_or_init(|| ExtensionName::new("drop-recorder").expect("name"))
        }

        fn as_recorder_serve_event_transformer(
            &self,
        ) -> Option<&dyn rm_extension_api::RecorderServeEventTransformer> {
            Some(self)
        }
    }

    impl ApiRecorder for DropRecorder {
        fn transform(
            &self,
            _event: ApiServeEvent,
        ) -> Result<Option<ApiServeEvent>, ExtensionError> {
            Ok(None)
        }
    }

    struct RenameStub;

    impl Extension for RenameStub {
        fn name(&self) -> &ExtensionName {
            static NAME: std::sync::OnceLock<ExtensionName> = std::sync::OnceLock::new();
            NAME.get_or_init(|| ExtensionName::new("rename-stub").expect("name"))
        }

        fn as_stub_mapping_transformer(
            &self,
        ) -> Option<&dyn rm_extension_api::StubMappingTransformer> {
            Some(self)
        }
    }

    impl ApiStubTransformer for RenameStub {
        fn apply_globally(&self) -> bool {
            false
        }

        fn transform(
            &self,
            mut mapping: rm_store::StubMapping,
            _parameters: &rm_core::Parameters,
            _event: Option<&ApiServeEvent>,
        ) -> Result<rm_store::StubMapping, ExtensionError> {
            mapping.name = Some("renamed".to_owned());
            Ok(mapping)
        }
    }

    fn event(path: &str, body: &str) -> ServeEvent {
        let request = Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        );
        let definition = rm_core::ResponseDefinition {
            proxy_base_url: Some("http://upstream.test".to_owned()),
            ..rm_core::ResponseDefinition::default()
        };
        let mut event = ServeEvent::matched(
            request,
            rm_stub(),
            definition,
            Response::ok()
                .with_header("Content-Type", "text/plain")
                .with_body(Entity::text(body)),
            Timing::default(),
        );
        event.was_matched = false;
        event
    }

    fn rm_stub() -> rm_store::StubMapping {
        rm_store::StubMapping::default()
    }

    fn recorder() -> Recorder {
        let dir = tempfile::tempdir().expect("temp dir");
        let service = std::sync::Arc::new(rm_store::StubMappingService::in_memory());
        let journal = std::sync::Arc::new(Journal::new(JournalOptions::default()));
        journal.add(event("/hello", "Hello"));
        Recorder::new(
            service,
            journal,
            dir.keep(),
            RecordingTransformers::default(),
        )
    }

    #[test]
    fn extension_recorder_transformers_can_drop_events() {
        let mut recorder = recorder();
        recorder.transformers.serve_event.push(Arc::new(
            ExtensionRecorderServeEventTransformer::new(Arc::new(DropRecorder)),
        ));
        assert!(
            recorder
                .apply_serve_event_transformers(event("/dropped", "Hello"))
                .is_none()
        );
    }

    #[test]
    fn extension_stub_mapping_transformers_apply_to_recorded_stubs() {
        let mut recorder = recorder();
        recorder
            .transformers
            .stub_mapping
            .push(Arc::new(ExtensionStubMappingTransformer::new(Arc::new(
                RenameStub,
            ))));
        let spec = RecordSpec {
            transformers: vec!["rename-stub".to_owned()],
            ..RecordSpec::default()
        };
        let mut errors = Vec::new();
        let transformed = recorder.apply_stub_transformers(
            vec![(event("/renamed", "Hello"), rm_stub())],
            &spec,
            &mut errors,
        );
        assert!(errors.is_empty());
        assert_eq!(transformed[0].1.name.as_deref(), Some("renamed"));
    }

    #[test]
    fn parses_defaults_and_thresholds() {
        let spec = RecordSpec::from_json(&json!({
            "targetBaseUrl": "http://upstream.test",
            "outputFormat": "ids",
            "persist": false,
            "extractBodyCriteria": {
                "textSizeThreshold": "10 KB",
                "binarySizeThreshold": 0
            }
        }))
        .expect("spec");

        assert_eq!(
            spec.target_base_url.as_deref(),
            Some("http://upstream.test")
        );
        assert_eq!(spec.output_format, SnapshotOutputFormat::Ids);
        assert!(!spec.persist);
        assert!(spec.repeats_as_scenarios);
        assert_eq!(
            spec.extract_body_criteria
                .expect("criteria")
                .text_size_threshold,
            10 * 1024
        );
        assert_eq!(parse_filesize("1,5 MB").expect("size"), 1_572_864);
    }

    #[test]
    fn reports_status_lifecycle() {
        let recorder = recorder();
        assert_eq!(recorder.status(), RecordingStatus::NeverStarted);
        recorder.start(RecordSpec::default()).expect("start");
        assert_eq!(recorder.status(), RecordingStatus::Recording);
        assert!(recorder.start(RecordSpec::default()).is_ok());
        recorder.journal.add(event("/recorded", "Recorded body"));
        let snapshot = recorder.stop().expect("stop");
        assert_eq!(recorder.status(), RecordingStatus::Stopped);
        let value = snapshot.to_json();
        assert_eq!(value["mappings"].as_array().expect("mappings").len(), 1);
    }

    #[test]
    fn stop_without_start_is_an_error() {
        let recorder = recorder();
        assert!(matches!(
            recorder.stop(),
            Err(super::RecordingError::NotRecording)
        ));
    }

    #[test]
    fn snapshot_filters_and_output_formats() {
        let recorder = recorder();
        let spec = RecordSpec::from_json(&json!({
            "outputFormat": "FULL"
        }))
        .expect("spec");
        let snapshot = recorder.snapshot(spec).expect("snapshot");
        assert_eq!(
            snapshot.to_json()["mappings"]
                .as_array()
                .expect("mappings")
                .len(),
            1
        );

        let ids = recorder
            .snapshot(RecordSpec::from_json(&json!({ "outputFormat": "IDS" })).expect("spec"))
            .expect("snapshot");
        assert_eq!(ids.to_json()["ids"].as_array().expect("ids").len(), 1);
    }

    struct ParameterisedTransformer;

    impl super::RecordingStubMappingTransformer for ParameterisedTransformer {
        fn name(&self) -> &str {
            "parameterised"
        }

        fn transform(
            &self,
            mut mapping: rm_store::StubMapping,
            parameters: &rm_core::Metadata,
            _: &crate::journal::ServeEvent,
        ) -> Result<rm_store::StubMapping, String> {
            let name = parameters
                .get("name")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("missing");
            mapping.name = Some(name.to_owned());
            Ok(mapping)
        }
    }

    #[test]
    fn transformers_receive_parameters() {
        let dir = tempfile::tempdir().expect("temp dir");
        let service = std::sync::Arc::new(rm_store::StubMappingService::in_memory());
        let journal = std::sync::Arc::new(Journal::new(JournalOptions::default()));
        let recorder = Recorder::new(
            service,
            journal.clone(),
            dir.keep(),
            RecordingTransformers {
                serve_event: Vec::new(),
                stub_mapping: vec![std::sync::Arc::new(ParameterisedTransformer)],
            },
        );
        recorder
            .start(
                RecordSpec::from_json(&json!({
                    "transformers": ["parameterised"],
                    "transformerParameters": { "name": "from-parameters" }
                }))
                .expect("spec"),
            )
            .expect("start");
        journal.add(event("/parameters", "body"));
        let snapshot = recorder.stop().expect("stop").to_json();
        assert_eq!(snapshot["mappings"][0]["name"], "from-parameters");
    }
}
