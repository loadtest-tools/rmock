// SPDX-License-Identifier: Apache-2.0

//! JSON models used by the admin client.
//!
//! The client deliberately defines its own lightweight models so that it does
//! not depend on the server-side engine or admin crates. Stub mappings and
//! request patterns are re-used from `rm-store` and `rm-matching` because they
//! are the wire format shared by both implementations.

use std::collections::BTreeMap;

use rm_store::StubMapping;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

/// A page of admin results.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Page {
    /// Maximum number of items to return.
    pub limit: Option<usize>,
    /// Number of items to skip.
    pub offset: usize,
}

impl Page {
    /// Creates an unbounded page.
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a page with a limit and no offset.
    pub fn first(limit: usize) -> Self {
        Self {
            limit: Some(limit),
            offset: 0,
        }
    }

    /// Sets the limit.
    #[must_use]
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets the offset.
    #[must_use]
    pub fn offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    /// Returns the next page after `total` items were reported.
    pub fn next(self, total: usize) -> Option<Self> {
        let limit = self.limit?;
        let offset = self.offset.saturating_add(limit);
        (offset < total).then_some(Self {
            limit: Some(limit),
            offset,
        })
    }

    pub(crate) fn query_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = Vec::new();
        if let Some(limit) = self.limit {
            pairs.push(("limit".to_owned(), limit.to_string()));
        }
        if self.offset > 0 {
            pairs.push(("offset".to_owned(), self.offset.to_string()));
        }
        pairs
    }
}

/// The result of listing stub mappings.
#[derive(Clone, Debug, Default)]
pub struct ListStubs {
    /// Mappings in this page.
    pub mappings: Vec<StubMapping>,
    /// Total number of mappings on the server.
    pub total: usize,
}

impl ListStubs {
    /// Returns true when another page is available.
    pub fn has_more(&self) -> bool {
        self.mappings.len() < self.total
    }

    /// Returns the number of mappings in this page.
    pub fn len(&self) -> usize {
        self.mappings.len()
    }

    /// Returns true when the page is empty.
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }
}

/// The result of counting requests.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Count {
    /// Number of matching requests, or `-1` when the journal is disabled.
    pub count: i64,
    /// Whether the request journal is disabled.
    #[serde(default)]
    pub request_journal_disabled: bool,
}

impl Count {
    /// Returns the count as an unsigned value, saturating negative counts.
    pub fn count_u64(self) -> u64 {
        u64::try_from(self.count).unwrap_or(0)
    }
}

/// A request captured by the journal.
///
/// The payload keeps the Java-compatible shape; helper accessors cover the
/// fields used by most tests.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LoggedRequest {
    value: Value,
}

impl LoggedRequest {
    /// Wraps a raw journal entry.
    pub fn new(value: Value) -> Self {
        Self { value }
    }

    /// Builds a logged request with the fields accepted by the near-miss API.
    pub fn from_parts(method: &str, url: &str, headers: BTreeMap<String, String>) -> Self {
        let headers = headers
            .into_iter()
            .map(|(name, value)| (name, Value::String(value)))
            .collect::<serde_json::Map<_, _>>();
        Self {
            value: serde_json::json!({
                "method": method,
                "url": url,
                "headers": headers
            }),
        }
    }

    /// Returns the raw JSON value.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Consumes the wrapper and returns the raw JSON value.
    pub fn into_value(self) -> Value {
        self.value
    }

    /// Returns the request ID when present.
    pub fn id(&self) -> Option<Uuid> {
        self.value
            .get("id")
            .and_then(Value::as_str)
            .and_then(|value| Uuid::parse_str(value).ok())
    }

    fn field(&self, name: &str) -> Option<&Value> {
        self.value.get(name).or_else(|| {
            self.value
                .get("request")
                .and_then(|request| request.get(name))
        })
    }

    /// Returns the HTTP method when present.
    pub fn method(&self) -> Option<&str> {
        self.field("method").and_then(Value::as_str)
    }

    /// Returns the request URL when present.
    pub fn url(&self) -> Option<&str> {
        self.field("url").and_then(Value::as_str)
    }

    /// Returns the textual body when present.
    pub fn body(&self) -> Option<&str> {
        self.field("body").and_then(Value::as_str)
    }

    /// Returns `wasMatched` when present.
    pub fn was_matched(&self) -> Option<bool> {
        self.value.get("wasMatched").and_then(Value::as_bool)
    }

    /// Returns the nested serve-event request object, when present.
    pub fn request(&self) -> Option<&Value> {
        self.value.get("request")
    }
}

/// A near-miss candidate returned by the admin API.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NearMiss {
    value: Value,
}

impl NearMiss {
    /// Wraps a raw near-miss entry.
    pub fn new(value: Value) -> Self {
        Self { value }
    }

    /// Returns the raw JSON value.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Consumes the wrapper and returns the raw JSON value.
    pub fn into_value(self) -> Value {
        self.value
    }

    /// Returns the match distance when present.
    pub fn distance(&self) -> Option<f64> {
        self.value
            .get("matchResult")
            .and_then(|result| result.get("distance"))
            .and_then(Value::as_f64)
    }

    /// Returns the diff descriptions for this candidate.
    pub fn diffs(&self) -> Vec<String> {
        self.value
            .get("matchResult")
            .and_then(|result| result.get("diffDescriptions"))
            .and_then(Value::as_array)
            .map(|diffs| {
                diffs
                    .iter()
                    .map(|diff| {
                        let expected = diff.get("expected").and_then(Value::as_str);
                        let actual = diff.get("actual").and_then(Value::as_str);
                        let message = diff.get("errorMessage").and_then(Value::as_str);
                        match (expected, actual, message) {
                            (Some(expected), Some(actual), _) => {
                                format!("expected {expected}, got {actual}")
                            }
                            (_, _, Some(message)) => message.to_owned(),
                            _ => serde_json::to_string(diff).unwrap_or_default(),
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Renders a compact human-readable description.
    pub fn summary(&self) -> String {
        let url = self
            .value
            .get("request")
            .and_then(|request| request.get("url"))
            .and_then(Value::as_str)
            .or_else(|| self.value.get("request").and_then(Value::as_str))
            .unwrap_or("<unknown request>");
        let mut summary = url.to_owned();
        if let Some(distance) = self.distance() {
            summary.push_str(&format!(" (distance {distance})"));
        }
        for diff in self.diffs() {
            summary.push_str("\n  - ");
            summary.push_str(&diff);
        }
        summary
    }
}

/// A scenario reported by the admin API.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Scenario {
    /// Scenario identifier (usually equal to the name).
    #[serde(default)]
    pub id: String,
    /// Scenario name.
    #[serde(default)]
    pub name: String,
    /// Current state.
    #[serde(default)]
    pub state: String,
    /// States reachable from the scenario mappings.
    #[serde(default)]
    pub possible_states: Vec<String>,
    /// Mappings belonging to this scenario.
    #[serde(default)]
    pub mappings: Vec<Value>,
}

/// Header capture configuration for recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureHeadersSpec {
    /// Compare header values case-insensitively.
    #[serde(default)]
    pub case_insensitive: bool,
}

/// A recording specification compatible with the Java admin API.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RecordSpec {
    /// Upstream base URL used when recording starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_base_url: Option<String>,
    /// Proxied serve-event filters (request pattern plus optional IDs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub filters: Option<Value>,
    /// Request headers to capture.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub capture_headers: BTreeMap<String, CaptureHeadersSpec>,
    /// Request body pattern factory configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_body_pattern: Option<Value>,
    /// Response body extraction criteria.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extract_body_criteria: Option<Value>,
    /// Snapshot output format: `FULL` or `IDS`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_format: Option<String>,
    /// Persist generated mappings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub persist: Option<bool>,
    /// Record repeated requests as scenarios.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeats_as_scenarios: Option<bool>,
    /// Stub mapping transformers to run.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub transformers: Vec<String>,
    /// Transformer parameters.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub transformer_parameters: Value,
}

impl RecordSpec {
    /// Sets the upstream base URL.
    #[must_use]
    pub fn target_base_url(mut self, url: impl Into<String>) -> Self {
        self.target_base_url = Some(url.into());
        self
    }

    /// Sets the recording request filters.
    #[must_use]
    pub fn filters(mut self, filters: Value) -> Self {
        self.filters = Some(filters);
        self
    }

    /// Captures a request header.
    #[must_use]
    pub fn capture_header(mut self, name: impl Into<String>, case_insensitive: bool) -> Self {
        self.capture_headers
            .insert(name.into(), CaptureHeadersSpec { case_insensitive });
        self
    }

    /// Sets the request body pattern factory.
    #[must_use]
    pub fn request_body_pattern(mut self, pattern: Value) -> Self {
        self.request_body_pattern = Some(pattern);
        self
    }

    /// Sets body extraction thresholds in bytes.
    #[must_use]
    pub fn extract_body_criteria(mut self, text: u64, binary: u64) -> Self {
        self.extract_body_criteria = Some(serde_json::json!({
            "textSizeThreshold": text,
            "binarySizeThreshold": binary
        }));
        self
    }

    /// Sets the snapshot output format.
    #[must_use]
    pub fn output_format(mut self, format: impl Into<String>) -> Self {
        self.output_format = Some(format.into());
        self
    }

    /// Sets whether generated mappings are persisted.
    #[must_use]
    pub fn persist(mut self, persist: bool) -> Self {
        self.persist = Some(persist);
        self
    }

    /// Sets whether repeated requests become scenarios.
    #[must_use]
    pub fn repeats_as_scenarios(mut self, repeats: bool) -> Self {
        self.repeats_as_scenarios = Some(repeats);
        self
    }

    /// Adds a stub mapping transformer.
    #[must_use]
    pub fn transformer(mut self, name: impl Into<String>) -> Self {
        self.transformers.push(name.into());
        self
    }

    /// Sets a transformer parameter.
    #[must_use]
    pub fn transformer_parameter(mut self, name: impl Into<String>, value: Value) -> Self {
        if !self.transformer_parameters.is_object() {
            self.transformer_parameters = Value::Object(serde_json::Map::new());
        }
        if let Value::Object(object) = &mut self.transformer_parameters {
            object.insert(name.into(), value);
        }
        self
    }
}

/// The result of a recording snapshot.
#[derive(Clone, Debug, Default)]
pub struct SnapshotRecordResult {
    /// Generated mappings for full snapshots.
    pub mappings: Vec<StubMapping>,
    /// Generated mapping IDs for ID-only snapshots.
    pub ids: Vec<Uuid>,
    /// Per-event generation errors.
    pub errors: Vec<Value>,
}

impl SnapshotRecordResult {
    /// Parses a snapshot response.
    pub fn from_json(value: &Value) -> Result<Self, serde_json::Error> {
        let mappings = match value.get("mappings") {
            Some(Value::Array(values)) => values
                .iter()
                .map(|value| serde_json::from_value::<StubMapping>(value.clone()))
                .collect::<Result<Vec<_>, _>>()?,
            _ => Vec::new(),
        };
        let ids = match value.get("ids") {
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|value| Uuid::parse_str(value).ok())
                .collect(),
            _ => Vec::new(),
        };
        let errors = value
            .get("errors")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(Self {
            mappings,
            ids,
            errors,
        })
    }

    /// Serialises the snapshot response shape.
    pub fn to_json(&self) -> Value {
        if !self.ids.is_empty() || self.mappings.is_empty() && !self.errors.is_empty() {
            serde_json::json!({
                "ids": self.ids.iter().map(ToString::to_string).collect::<Vec<_>>(),
                "errors": self.errors
            })
        } else {
            serde_json::json!({
                "mappings": self.mappings.iter().map(StubMapping::to_json).collect::<Vec<_>>(),
                "errors": self.errors
            })
        }
    }

    /// Returns true when the snapshot produced no mappings and no ids.
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty() && self.ids.is_empty()
    }
}

/// Recording status name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordingStatus {
    /// One of `NeverStarted`, `Recording` or `Stopped`.
    pub status: String,
}

/// Health response returned by `/__admin/health`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Health {
    /// Status string.
    pub status: String,
    /// Human-readable message.
    #[serde(default)]
    pub message: String,
    /// Server version.
    #[serde(default)]
    pub version: String,
    /// ISO-8601 timestamp.
    #[serde(default)]
    pub timestamp: String,
    /// Uptime in seconds.
    #[serde(default)]
    pub uptime_in_seconds: u64,
}

/// Version response returned by `/__admin/version`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Version {
    /// Version string.
    pub version: String,
}
