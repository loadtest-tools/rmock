// SPDX-License-Identifier: Apache-2.0

use rm_core::{Metadata, ResponseDefinition};
use rm_matching::RequestPattern;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};
use uuid::Uuid;

/// Default stub priority.
pub const DEFAULT_PRIORITY: i32 = 5;

/// Errors produced while parsing stub mappings.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum StubMappingError {
    /// The mapping is structurally invalid.
    #[error("{0}")]
    Invalid(String),
}

impl StubMappingError {
    /// Creates an invalid-mapping error.
    pub fn new(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

/// A stub mapping.
#[derive(Clone, Debug)]
pub struct StubMapping {
    /// Unique identifier.
    pub id: Uuid,
    /// Optional human-readable name.
    pub name: Option<String>,
    /// Whether the mapping should be persisted.
    pub persistent: Option<bool>,
    /// Request pattern.
    pub request: RequestPattern,
    /// Response definition.
    pub response: ResponseDefinition,
    /// Priority; lower values are considered first.
    pub priority: Option<i32>,
    /// Scenario name.
    pub scenario_name: Option<String>,
    /// Required scenario state.
    pub required_scenario_state: Option<String>,
    /// New scenario state after serving.
    pub new_scenario_state: Option<String>,
    /// Post-serve actions.
    pub post_serve_actions: Vec<Value>,
    /// Serve event listeners.
    pub serve_event_listeners: Vec<Value>,
    /// Metadata.
    pub metadata: Metadata,
    /// Internal insertion index.
    pub insertion_index: i64,
}

impl Default for StubMapping {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: None,
            persistent: None,
            request: RequestPattern::default(),
            response: ResponseDefinition::default(),
            priority: None,
            scenario_name: None,
            required_scenario_state: None,
            new_scenario_state: None,
            post_serve_actions: Vec::new(),
            serve_event_listeners: Vec::new(),
            metadata: Metadata::new(),
            insertion_index: 0,
        }
    }
}

impl StubMapping {
    /// Creates a mapping with a generated ID.
    pub fn new(request: RequestPattern, response: ResponseDefinition) -> Self {
        Self {
            request,
            response,
            ..Self::default()
        }
    }

    /// Returns the effective priority.
    pub fn priority_value(&self) -> i32 {
        self.priority.unwrap_or(DEFAULT_PRIORITY)
    }

    /// Returns true when this mapping should be written to disk.
    pub fn should_be_persisted(&self) -> bool {
        self.persistent.unwrap_or(false)
    }

    /// Returns true when the mapping belongs to a scenario.
    pub fn is_in_scenario(&self) -> bool {
        self.scenario_name.is_some()
    }

    /// Returns true when serving this mapping changes scenario state.
    pub fn modifies_scenario_state(&self) -> bool {
        self.new_scenario_state.is_some()
    }

    /// Parses a stub mapping.
    pub fn from_json(value: &Value) -> Result<Self, StubMappingError> {
        let object = value
            .as_object()
            .ok_or_else(|| StubMappingError::new("stub mapping must be a JSON object"))?;

        let id = match object.get("id") {
            Some(Value::String(value)) => Uuid::parse_str(value)
                .map_err(|error| StubMappingError::new(format!("invalid id: {error}")))?,
            Some(_) => return Err(StubMappingError::new("id must be a string")),
            None => Uuid::new_v4(),
        };

        let request = object
            .get("request")
            .map(RequestPattern::from_json)
            .transpose()
            .map_err(|error| StubMappingError::new(error.to_string()))?
            .unwrap_or_default();
        let response = object
            .get("response")
            .map(ResponseDefinition::from_json)
            .transpose()
            .map_err(StubMappingError::new)?
            .unwrap_or_default();
        let metadata = object
            .get("metadata")
            .cloned()
            .map(Metadata::from_value)
            .transpose()
            .map_err(|error| StubMappingError::new(error.to_string()))?
            .unwrap_or_default();

        Ok(Self {
            id,
            name: object
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            persistent: object.get("persistent").and_then(Value::as_bool),
            request,
            response,
            priority: object
                .get("priority")
                .and_then(Value::as_i64)
                .and_then(|value| i32::try_from(value).ok()),
            scenario_name: object
                .get("scenarioName")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            required_scenario_state: object
                .get("requiredScenarioState")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            new_scenario_state: object
                .get("newScenarioState")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            post_serve_actions: parse_action_list(object.get("postServeActions")),
            serve_event_listeners: parse_action_list(object.get("serveEventListeners")),
            metadata,
            insertion_index: object
                .get("insertionIndex")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
    }

    /// Serialises the mapping for the public admin API.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.to_string()));
        if let Some(name) = &self.name {
            object.insert("name".to_owned(), Value::String(name.clone()));
        }
        if let Some(persistent) = self.persistent {
            object.insert("persistent".to_owned(), Value::Bool(persistent));
        }
        object.insert("request".to_owned(), self.request.to_json());
        object.insert("response".to_owned(), self.response.to_json());
        if let Some(priority) = self.priority {
            object.insert("priority".to_owned(), json!(priority));
        }
        if let Some(scenario) = &self.scenario_name {
            object.insert("scenarioName".to_owned(), Value::String(scenario.clone()));
        }
        if let Some(state) = &self.required_scenario_state {
            object.insert(
                "requiredScenarioState".to_owned(),
                Value::String(state.clone()),
            );
        }
        if let Some(state) = &self.new_scenario_state {
            object.insert("newScenarioState".to_owned(), Value::String(state.clone()));
        }
        if !self.post_serve_actions.is_empty() {
            object.insert(
                "postServeActions".to_owned(),
                Value::Array(self.post_serve_actions.clone()),
            );
        }
        if !self.serve_event_listeners.is_empty() {
            object.insert(
                "serveEventListeners".to_owned(),
                Value::Array(self.serve_event_listeners.clone()),
            );
        }
        if !self.metadata.is_empty() {
            object.insert("metadata".to_owned(), self.metadata.as_value());
        }
        Value::Object(object)
    }
}

fn parse_action_list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(values)) => values.clone(),
        Some(value) => vec![value.clone()],
        None => Vec::new(),
    }
}

impl Serialize for StubMapping {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_json().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for StubMapping {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_json(&value).map_err(serde::de::Error::custom)
    }
}

/// A single mapping or a collection of mappings.
#[derive(Clone, Debug)]
pub enum StubMappingOrMappings {
    /// One mapping.
    Single(Box<StubMapping>),
    /// Multiple mappings.
    Multiple(Vec<StubMapping>),
}

impl StubMappingOrMappings {
    /// Parses a single mapping, an array, or `{ "mappings": [...] }`.
    pub fn from_json(value: &Value) -> Result<Self, StubMappingError> {
        match value {
            Value::Array(values) => Ok(Self::Multiple(parse_mapping_array(values)?)),
            Value::Object(object) if object.contains_key("mappings") => {
                let values = object
                    .get("mappings")
                    .and_then(Value::as_array)
                    .ok_or_else(|| StubMappingError::new("mappings must be an array"))?;
                Ok(Self::Multiple(parse_mapping_array(values)?))
            }
            Value::Object(_) => Ok(Self::Single(Box::new(StubMapping::from_json(value)?))),
            _ => Err(StubMappingError::new(
                "expected a stub mapping, an array, or a mappings object",
            )),
        }
    }

    /// Consumes the value into a list of mappings.
    pub fn into_mappings(self) -> Vec<StubMapping> {
        match self {
            Self::Single(mapping) => vec![*mapping],
            Self::Multiple(mappings) => mappings,
        }
    }

    /// Returns true for a collection.
    pub fn is_multi(&self) -> bool {
        matches!(self, Self::Multiple(_))
    }
}

fn parse_mapping_array(values: &[Value]) -> Result<Vec<StubMapping>, StubMappingError> {
    values
        .iter()
        .map(StubMapping::from_json)
        .collect::<Result<Vec<_>, _>>()
}

/// Duplicate handling policy for imports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DuplicatePolicy {
    /// Replace an existing mapping with the same ID.
    #[default]
    Overwrite,
    /// Keep the existing mapping.
    Ignore,
}

impl DuplicatePolicy {
    fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "OVERWRITE" => Some(Self::Overwrite),
            "IGNORE" => Some(Self::Ignore),
            _ => None,
        }
    }
}

/// Options for importing mappings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StubImportOptions {
    /// Duplicate policy.
    pub duplicate_policy: DuplicatePolicy,
    /// Remove mappings not present in the import.
    pub delete_all_not_in_import: bool,
}

impl Default for StubImportOptions {
    fn default() -> Self {
        Self {
            duplicate_policy: DuplicatePolicy::Overwrite,
            delete_all_not_in_import: false,
        }
    }
}

/// A stub import document.
#[derive(Clone, Debug, Default)]
pub struct StubImport {
    /// Mappings to import.
    pub mappings: Vec<StubMapping>,
    /// Import options.
    pub import_options: StubImportOptions,
}

impl StubImport {
    /// Parses an import document.
    pub fn from_json(value: &Value) -> Result<Self, StubMappingError> {
        let object = value
            .as_object()
            .ok_or_else(|| StubMappingError::new("import must be a JSON object"))?;
        let mappings = object
            .get("mappings")
            .and_then(Value::as_array)
            .ok_or_else(|| StubMappingError::new("import.mappings must be an array"))?;
        let mappings = parse_mapping_array(mappings)?;

        let import_options = object
            .get("importOptions")
            .and_then(Value::as_object)
            .map(|options| StubImportOptions {
                duplicate_policy: options
                    .get("duplicatePolicy")
                    .and_then(Value::as_str)
                    .and_then(DuplicatePolicy::parse)
                    .unwrap_or_default(),
                delete_all_not_in_import: options
                    .get("deleteAllNotInImport")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            })
            .unwrap_or_default();

        Ok(Self {
            mappings,
            import_options,
        })
    }
}

impl Serialize for StubImport {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        json!({
            "mappings": self.mappings.iter().map(StubMapping::to_json).collect::<Vec<_>>(),
            "importOptions": {
                "duplicatePolicy": match self.import_options.duplicate_policy {
                    DuplicatePolicy::Overwrite => "OVERWRITE",
                    DuplicatePolicy::Ignore => "IGNORE",
                },
                "deleteAllNotInImport": self.import_options.delete_all_not_in_import
            }
        })
        .serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{StubImport, StubMapping, StubMappingOrMappings};

    #[test]
    fn parses_single_mapping_and_generates_id() {
        let mapping = StubMapping::from_json(&json!({
            "request": { "method": "GET", "urlPath": "/hello" },
            "response": { "status": 200, "body": "Hello" }
        }))
        .expect("mapping");

        assert_eq!(mapping.priority_value(), 5);
        assert_eq!(mapping.response.body.as_text(), Some("Hello"));
        assert!(!mapping.id.is_nil());
    }

    #[test]
    fn parses_collections_and_arrays() {
        let single = json!({
            "request": { "urlPath": "/a" },
            "response": { "status": 200 }
        });
        let collection = json!({ "mappings": [single.clone()] });
        assert_eq!(
            StubMappingOrMappings::from_json(&collection)
                .expect("collection")
                .into_mappings()
                .len(),
            1
        );
        assert_eq!(
            StubMappingOrMappings::from_json(&json!([single]))
                .expect("array")
                .into_mappings()
                .len(),
            1
        );
    }

    #[test]
    fn roundtrips_stub_json() {
        let value = json!({
            "name": "hello",
            "priority": 1,
            "persistent": true,
            "request": { "method": "GET", "urlPath": "/hello" },
            "response": { "status": 201, "jsonBody": { "ok": true } },
            "metadata": { "team": "payments" }
        });
        let mapping = StubMapping::from_json(&value).expect("mapping");
        let serialised = mapping.to_json();
        assert_eq!(serialised["name"], "hello");
        assert_eq!(serialised["priority"], 1);
        assert_eq!(serialised["persistent"], true);
        assert_eq!(serialised["metadata"]["team"], "payments");
        assert!(serialised.get("insertionIndex").is_none());
    }

    #[test]
    fn parses_import_options() {
        let import = StubImport::from_json(&json!({
            "mappings": [{
                "request": { "urlPath": "/a" },
                "response": { "status": 200 }
            }],
            "importOptions": {
                "duplicatePolicy": "IGNORE",
                "deleteAllNotInImport": true
            }
        }))
        .expect("import");

        assert_eq!(import.mappings.len(), 1);
        assert_eq!(
            import.import_options.duplicate_policy,
            super::DuplicatePolicy::Ignore
        );
        assert!(import.import_options.delete_all_not_in_import);
    }
}
