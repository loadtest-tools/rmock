// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{Entity, MultipartPart, url::Path, url::PathTemplate};
use serde_json::{Map, Value, json};

use crate::{
    datetime::{DateTimeKind, DateTimeOptions, DateTimeTruncation, DateTimeUnit, match_datetime},
    json_equal::json_equal,
    match_result::{DiffDescription, MatchResult},
    multipart::parse_multipart,
    regex::RegexSource,
    xml::{XmlOptions, evaluate_xpath, xml_equal},
};

const MAX_EXPRESSION_LENGTH: usize = 4096;

/// Error produced while parsing a request pattern.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct PatternError {
    /// Human-readable error message.
    pub message: String,
}

impl PatternError {
    /// Creates a pattern error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// A string or value matcher used by headers, parameters and bodies.
#[derive(Clone, Debug)]
pub enum StringValuePattern {
    /// Exact string equality.
    EqualTo {
        /// Expected value.
        value: String,
        /// Ignore case.
        case_insensitive: bool,
    },
    /// Numeric equality.
    EqualToNumber {
        /// Expected value.
        value: f64,
    },
    /// Greater than.
    GreaterThanNumber {
        /// Value.
        value: f64,
    },
    /// Greater than or equal.
    GreaterThanEqualNumber {
        /// Value.
        value: f64,
    },
    /// Less than.
    LessThanNumber {
        /// Value.
        value: f64,
    },
    /// Less than or equal.
    LessThanEqualNumber {
        /// Value.
        value: f64,
    },
    /// Substring match.
    Contains {
        /// Substring.
        value: String,
    },
    /// Negated substring match.
    DoesNotContain {
        /// Substring.
        value: String,
    },
    /// Regular expression match.
    MatchesRegex {
        /// Compiled regex.
        regex: RegexSource,
    },
    /// Negated regular expression match.
    DoesNotMatchRegex {
        /// Compiled regex.
        regex: RegexSource,
    },
    /// Logical negation.
    Not(Box<Self>),
    /// Logical AND.
    And(Vec<Self>),
    /// Logical OR.
    Or(Vec<Self>),
    /// Matches anything.
    Anything,
    /// Matches only an absent value.
    Absent,
    /// Base64-encoded binary equality.
    BinaryEqualTo {
        /// Expected bytes.
        bytes: Vec<u8>,
    },
    /// JSON equality.
    EqualToJson {
        /// Expected JSON.
        expected: Value,
        /// Ignore array order.
        ignore_array_order: bool,
        /// Ignore extra object properties.
        ignore_extra_elements: bool,
    },
    /// JSONPath expression.
    MatchesJsonPath {
        /// JSONPath expression.
        expression: String,
        /// Optional pattern applied to the selected value.
        nested: Option<Box<Self>>,
    },
    /// JSON Schema validation.
    MatchesJsonSchema {
        /// Schema document.
        schema: Value,
        /// Optional schema version hint.
        schema_version: Option<String>,
    },
    /// XML equality.
    EqualToXml {
        /// Expected XML.
        expected: String,
        /// XML comparison options.
        options: XmlOptions,
    },
    /// XPath expression.
    MatchesXPath {
        /// XPath expression.
        expression: String,
        /// Namespace prefix to URI map.
        namespaces: BTreeMap<String, String>,
        /// Optional pattern applied to the selected value.
        nested: Option<Box<Self>>,
    },
    /// Path template match.
    MatchesPathTemplate {
        /// Parsed template.
        template: PathTemplate,
    },
    /// Before a date/time.
    BeforeDateTime {
        /// Expected date/time.
        expected: String,
        /// Date/time options.
        options: DateTimeOptions,
    },
    /// After a date/time.
    AfterDateTime {
        /// Expected date/time.
        expected: String,
        /// Date/time options.
        options: DateTimeOptions,
    },
    /// Equal to a date/time.
    EqualToDateTime {
        /// Expected date/time.
        expected: String,
        /// Date/time options.
        options: DateTimeOptions,
    },
}

impl StringValuePattern {
    /// Matches a string value.
    pub fn match_value(&self, actual: Option<&str>) -> MatchResult {
        match self {
            Self::Anything => MatchResult::exact(),
            Self::Absent => MatchResult::of(actual.is_none()),
            _ if actual.is_none() => MatchResult::no_match().with_diff(
                DiffDescription::new("value").detail("expected a value but none was present"),
            ),
            Self::EqualTo {
                value,
                case_insensitive,
            } => {
                let actual = actual.unwrap_or_default();
                let matches = if *case_insensitive {
                    actual.eq_ignore_ascii_case(value)
                } else {
                    actual == value
                };
                MatchResult::of(matches).with_diff(
                    DiffDescription::new("equalTo").values(value.clone(), actual.to_owned()),
                )
            }
            Self::EqualToNumber { value } => {
                numeric_match(actual, *value, |actual, expected| actual == expected)
            }
            Self::GreaterThanNumber { value } => {
                numeric_match(actual, *value, |actual, expected| actual > expected)
            }
            Self::GreaterThanEqualNumber { value } => {
                numeric_match(actual, *value, |actual, expected| actual >= expected)
            }
            Self::LessThanNumber { value } => {
                numeric_match(actual, *value, |actual, expected| actual < expected)
            }
            Self::LessThanEqualNumber { value } => {
                numeric_match(actual, *value, |actual, expected| actual <= expected)
            }
            Self::Contains { value } => {
                let actual = actual.unwrap_or_default();
                MatchResult::of(actual.contains(value)).with_diff(
                    DiffDescription::new("contains").values(value.clone(), actual.to_owned()),
                )
            }
            Self::DoesNotContain { value } => {
                let actual = actual.unwrap_or_default();
                MatchResult::of(!actual.contains(value)).with_diff(
                    DiffDescription::new("doesNotContain").values(value.clone(), actual.to_owned()),
                )
            }
            Self::MatchesRegex { regex } => {
                let actual = actual.unwrap_or_default();
                MatchResult::of(regex.is_match(actual)).with_diff(
                    DiffDescription::new("matches")
                        .values(regex.as_str().to_owned(), actual.to_owned()),
                )
            }
            Self::DoesNotMatchRegex { regex } => {
                let actual = actual.unwrap_or_default();
                MatchResult::of(!regex.is_match(actual)).with_diff(
                    DiffDescription::new("doesNotMatch")
                        .values(regex.as_str().to_owned(), actual.to_owned()),
                )
            }
            Self::Not(pattern) => {
                let nested = pattern.match_value(actual);
                if nested.is_exact() {
                    MatchResult::no_match().with_diff(DiffDescription::new("not"))
                } else {
                    MatchResult::exact()
                }
            }
            Self::And(patterns) => MatchResult::aggregate(
                &patterns
                    .iter()
                    .map(|p| p.match_value(actual))
                    .collect::<Vec<_>>(),
            ),
            Self::Or(patterns) => patterns
                .iter()
                .map(|pattern| pattern.match_value(actual))
                .min_by(|left, right| left.distance.total_cmp(&right.distance))
                .unwrap_or_else(MatchResult::no_match),
            Self::BinaryEqualTo { bytes } => {
                MatchResult::of(actual.is_some_and(|actual| actual.as_bytes() == bytes.as_slice()))
            }
            Self::EqualToJson {
                expected,
                ignore_array_order,
                ignore_extra_elements,
            } => match serde_json::from_str::<Value>(actual.unwrap_or_default()) {
                Ok(actual) => MatchResult::of(json_equal(
                    expected,
                    &actual,
                    *ignore_array_order,
                    *ignore_extra_elements,
                ))
                .with_diff(DiffDescription::new("equalToJson")),
                Err(error) => MatchResult::no_match().with_diff(
                    DiffDescription::new("equalToJson").detail(format!("invalid JSON: {error}")),
                ),
            },
            Self::MatchesJsonPath { expression, nested } => {
                match_json_path(actual.unwrap_or_default(), expression, nested.as_deref())
            }
            Self::MatchesJsonSchema { schema, .. } => {
                match serde_json::from_str::<Value>(actual.unwrap_or_default()) {
                    Ok(actual) => match jsonschema::validator_for(schema) {
                        Ok(validator) => MatchResult::of(validator.is_valid(&actual))
                            .with_diff(DiffDescription::new("matchesJsonSchema")),
                        Err(error) => MatchResult::no_match().with_diff(
                            DiffDescription::new("matchesJsonSchema")
                                .detail(format!("invalid schema: {error}")),
                        ),
                    },
                    Err(error) => MatchResult::no_match().with_diff(
                        DiffDescription::new("matchesJsonSchema")
                            .detail(format!("invalid JSON: {error}")),
                    ),
                }
            }
            Self::EqualToXml { expected, options } => {
                MatchResult::of(xml_equal(expected, actual.unwrap_or_default(), options))
                    .with_diff(DiffDescription::new("equalToXml"))
            }
            Self::MatchesXPath {
                expression,
                namespaces,
                nested,
            } => match evaluate_xpath(actual.unwrap_or_default(), expression, namespaces) {
                Some(value) => match nested {
                    Some(pattern) => match value.as_match_string() {
                        Some(value) => pattern.match_value(Some(&value)),
                        None => MatchResult::no_match(),
                    },
                    None => MatchResult::of(value.is_truthy()),
                },
                None => MatchResult::no_match().with_diff(
                    DiffDescription::new("matchesXPath").detail("XPath evaluation failed"),
                ),
            },
            Self::MatchesPathTemplate { template } => match Path::parse(actual.unwrap_or_default())
            {
                Ok(path) => MatchResult::of(template.matches(&path)),
                Err(_) => MatchResult::no_match(),
            },
            Self::BeforeDateTime { expected, options } => MatchResult::of(match_datetime(
                DateTimeKind::Before,
                expected,
                actual.unwrap_or_default(),
                options,
            )),
            Self::AfterDateTime { expected, options } => MatchResult::of(match_datetime(
                DateTimeKind::After,
                expected,
                actual.unwrap_or_default(),
                options,
            )),
            Self::EqualToDateTime { expected, options } => MatchResult::of(match_datetime(
                DateTimeKind::Equal,
                expected,
                actual.unwrap_or_default(),
                options,
            )),
        }
    }

    /// Matches raw bytes, using UTF-8 lossy conversion for textual patterns.
    pub fn match_bytes(&self, actual: Option<&[u8]>) -> MatchResult {
        match self {
            Self::BinaryEqualTo { bytes } => MatchResult::of(actual == Some(bytes.as_slice())),
            _ => {
                let text = actual.map(|bytes| String::from_utf8_lossy(bytes).into_owned());
                self.match_value(text.as_deref())
            }
        }
    }

    /// Serialises the pattern to Rmock JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::EqualTo {
                value,
                case_insensitive,
            } => {
                let mut object = Map::new();
                object.insert("equalTo".to_owned(), Value::String(value.clone()));
                if *case_insensitive {
                    object.insert("caseInsensitive".to_owned(), Value::Bool(true));
                }
                Value::Object(object)
            }
            Self::EqualToNumber { value } => json!({ "equalToNumber": value }),
            Self::GreaterThanNumber { value } => json!({ "greaterThanNumber": value }),
            Self::GreaterThanEqualNumber { value } => json!({ "greaterThanEqualNumber": value }),
            Self::LessThanNumber { value } => json!({ "lessThanNumber": value }),
            Self::LessThanEqualNumber { value } => json!({ "lessThanEqualNumber": value }),
            Self::Contains { value } => json!({ "contains": value }),
            Self::DoesNotContain { value } => json!({ "doesNotContain": value }),
            Self::MatchesRegex { regex } => json!({ "matches": regex.as_str() }),
            Self::DoesNotMatchRegex { regex } => json!({ "doesNotMatch": regex.as_str() }),
            Self::Not(pattern) => json!({ "not": pattern.as_json() }),
            Self::And(patterns) => {
                json!({ "and": patterns.iter().map(Self::as_json).collect::<Vec<_>>() })
            }
            Self::Or(patterns) => {
                json!({ "or": patterns.iter().map(Self::as_json).collect::<Vec<_>>() })
            }
            Self::Anything => json!({ "anything": true }),
            Self::Absent => json!({ "absent": true }),
            Self::BinaryEqualTo { bytes } => json!({ "binaryEqualTo": STANDARD.encode(bytes) }),
            Self::EqualToJson {
                expected,
                ignore_array_order,
                ignore_extra_elements,
            } => {
                let mut object = Map::new();
                object.insert(
                    "equalToJson".to_owned(),
                    Value::String(expected.to_string()),
                );
                if *ignore_array_order {
                    object.insert("ignoreArrayOrder".to_owned(), Value::Bool(true));
                }
                if *ignore_extra_elements {
                    object.insert("ignoreExtraElements".to_owned(), Value::Bool(true));
                }
                Value::Object(object)
            }
            Self::MatchesJsonPath { expression, nested } => match nested {
                Some(nested) => {
                    let mut object = Map::new();
                    object.insert("expression".to_owned(), Value::String(expression.clone()));
                    if let Value::Object(nested) = nested.as_json() {
                        object.extend(nested);
                    }
                    json!({ "matchesJsonPath": object })
                }
                None => json!({ "matchesJsonPath": expression }),
            },
            Self::MatchesJsonSchema {
                schema,
                schema_version,
            } => {
                let mut object = Map::new();
                object.insert("matchesJsonSchema".to_owned(), schema.clone());
                if let Some(version) = schema_version {
                    object.insert("schemaVersion".to_owned(), Value::String(version.clone()));
                }
                Value::Object(object)
            }
            Self::EqualToXml { expected, options } => {
                let mut object = Map::new();
                object.insert("equalToXml".to_owned(), Value::String(expected.clone()));
                object.insert(
                    "enablePlaceholders".to_owned(),
                    Value::Bool(options.enable_placeholders),
                );
                object.insert(
                    "placeholderOpeningDelimiterRegex".to_owned(),
                    Value::String(options.placeholder_opening.clone()),
                );
                object.insert(
                    "placeholderClosingDelimiterRegex".to_owned(),
                    Value::String(options.placeholder_closing.clone()),
                );
                object.insert(
                    "exemptedComparisons".to_owned(),
                    Value::Array(
                        options
                            .exempted_comparisons
                            .iter()
                            .map(|value| Value::String(value.clone()))
                            .collect(),
                    ),
                );
                object.insert(
                    "ignoreOrderOfSameNode".to_owned(),
                    Value::Bool(options.ignore_order_of_same_node),
                );
                Value::Object(object)
            }
            Self::MatchesXPath {
                expression,
                namespaces,
                nested,
            } => {
                let mut object = Map::new();
                object.insert("expression".to_owned(), Value::String(expression.clone()));
                if !namespaces.is_empty() {
                    object.insert(
                        "xPathNamespaces".to_owned(),
                        Value::Object(
                            namespaces
                                .iter()
                                .map(|(prefix, uri)| (prefix.clone(), Value::String(uri.clone())))
                                .collect(),
                        ),
                    );
                }
                if let Some(nested) = nested
                    && let Value::Object(nested) = nested.as_json()
                {
                    object.extend(nested);
                }
                json!({ "matchesXPath": object })
            }
            Self::MatchesPathTemplate { template } => {
                json!({ "matchesPathTemplate": template.as_str() })
            }
            Self::BeforeDateTime { expected, options } => {
                date_pattern_json("before", expected, options)
            }
            Self::AfterDateTime { expected, options } => {
                date_pattern_json("after", expected, options)
            }
            Self::EqualToDateTime { expected, options } => {
                date_pattern_json("equalToDateTime", expected, options)
            }
        }
    }
}

fn numeric_match(
    actual: Option<&str>,
    expected: f64,
    predicate: impl FnOnce(f64, f64) -> bool,
) -> MatchResult {
    let Some(actual) = actual.and_then(|value| value.parse::<f64>().ok()) else {
        return MatchResult::no_match()
            .with_diff(DiffDescription::new("number").detail("actual value is not numeric"));
    };
    MatchResult::of(predicate(actual, expected))
        .with_diff(DiffDescription::new("number").values(expected.to_string(), actual.to_string()))
}

fn match_json_path(
    actual: &str,
    expression: &str,
    nested: Option<&StringValuePattern>,
) -> MatchResult {
    let Ok(value) = serde_json::from_str::<Value>(actual) else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("matchesJsonPath").detail("actual body is not valid JSON"),
        );
    };
    let Ok(path) = serde_json_path::JsonPath::parse(expression) else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("matchesJsonPath").detail("invalid JSONPath expression"),
        );
    };
    let nodes = path.query(&value);
    if nodes.iter().next().is_none() {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("matchesJsonPath").detail("expression selected no values"),
        );
    }

    match nested {
        Some(pattern) => nodes
            .iter()
            .map(|node| pattern.match_value(Some(&json_value_to_string(node))))
            .min_by(|left, right| left.distance.total_cmp(&right.distance))
            .unwrap_or_else(MatchResult::no_match),
        None => MatchResult::exact(),
    }
}

fn json_value_to_string(value: &Value) -> String {
    match value {
        Value::String(value) => value.clone(),
        other => other.to_string(),
    }
}

fn date_pattern_json(key: &str, expected: &str, options: &DateTimeOptions) -> Value {
    let mut object = Map::new();
    object.insert(key.to_owned(), Value::String(expected.to_owned()));
    if let Some(format) = &options.actual_format {
        object.insert("actualFormat".to_owned(), Value::String(format.clone()));
    }
    if let Some(truncation) = options.truncate_expected {
        object.insert(
            "truncateExpected".to_owned(),
            Value::String(truncation.as_str().to_owned()),
        );
    }
    if let Some(truncation) = options.truncate_actual {
        object.insert(
            "truncateActual".to_owned(),
            Value::String(truncation.as_str().to_owned()),
        );
    }
    if options.apply_truncation_last {
        object.insert("applyTruncationLast".to_owned(), Value::Bool(true));
    }
    if let Some(offset) = options.expected_offset {
        object.insert("expectedOffset".to_owned(), json!(offset));
    }
    if let Some(unit) = options.expected_offset_unit {
        object.insert(
            "expectedOffsetUnit".to_owned(),
            Value::String(unit.as_str().to_owned()),
        );
    }
    Value::Object(object)
}

/// Multi-value matcher used for headers, query/form parameters and cookies.
#[derive(Clone, Debug)]
pub enum MultiValuePattern {
    /// At least one value must match.
    Single(Box<StringValuePattern>),
    /// Exactly this multiset of values must match.
    HasExactly(Vec<StringValuePattern>),
    /// Every pattern must match at least one value.
    Includes(Vec<StringValuePattern>),
}

impl MultiValuePattern {
    /// Matches a list of values.
    pub fn match_values(&self, values: &[&str]) -> MatchResult {
        match self {
            Self::Single(pattern) => {
                if values.is_empty() {
                    return pattern.match_value(None);
                }
                values
                    .iter()
                    .map(|value| pattern.match_value(Some(value)))
                    .min_by(|left, right| left.distance.total_cmp(&right.distance))
                    .unwrap_or_else(MatchResult::no_match)
            }
            Self::HasExactly(patterns) => {
                if patterns.len() != values.len() {
                    return MatchResult::no_match();
                }
                let mut used = vec![false; values.len()];
                if match_all_patterns(patterns, values, &mut used, 0) {
                    MatchResult::exact()
                } else {
                    MatchResult::no_match()
                }
            }
            Self::Includes(patterns) => {
                if patterns.iter().all(|pattern| {
                    values
                        .iter()
                        .any(|value| pattern.match_value(Some(value)).is_exact())
                }) {
                    MatchResult::exact()
                } else {
                    MatchResult::no_match()
                }
            }
        }
    }

    /// Serialises the multi-value pattern.
    pub fn as_json(&self) -> Value {
        match self {
            Self::Single(pattern) => pattern.as_json(),
            Self::HasExactly(patterns) => json!({
                "hasExactly": patterns.iter().map(StringValuePattern::as_json).collect::<Vec<_>>()
            }),
            Self::Includes(patterns) => json!({
                "includes": patterns.iter().map(StringValuePattern::as_json).collect::<Vec<_>>()
            }),
        }
    }
}

fn match_all_patterns(
    patterns: &[StringValuePattern],
    values: &[&str],
    used: &mut [bool],
    index: usize,
) -> bool {
    if index == patterns.len() {
        return true;
    }
    for (value_index, value) in values.iter().enumerate() {
        if used[value_index] || !patterns[index].match_value(Some(value)).is_exact() {
            continue;
        }
        used[value_index] = true;
        if match_all_patterns(patterns, values, used, index + 1) {
            return true;
        }
        used[value_index] = false;
    }
    false
}

/// Multipart matching type.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MultipartMatchingType {
    /// At least one part must match.
    #[default]
    Any,
    /// Every part must match.
    All,
}

/// A multipart part pattern.
#[derive(Clone, Debug, Default)]
pub struct MultipartPattern {
    /// Expected field name.
    pub name: Option<String>,
    /// Expected file name.
    pub file_name: Option<String>,
    /// Matching type.
    pub matching_type: MultipartMatchingType,
    /// Header patterns.
    pub headers: BTreeMap<String, MultiValuePattern>,
    /// Body patterns.
    pub body_patterns: Vec<StringValuePattern>,
}

impl MultipartPattern {
    /// Matches the request parts.
    pub fn match_parts(&self, parts: &[MultipartPart]) -> MatchResult {
        match self.matching_type {
            MultipartMatchingType::Any => {
                if parts.iter().any(|part| self.match_part(part).is_exact()) {
                    MatchResult::exact()
                } else {
                    MatchResult::no_match()
                }
            }
            MultipartMatchingType::All => {
                if parts.iter().all(|part| self.match_part(part).is_exact()) {
                    MatchResult::exact()
                } else {
                    MatchResult::no_match()
                }
            }
        }
    }

    fn match_part(&self, part: &MultipartPart) -> MatchResult {
        if let Some(name) = &self.name
            && part.name.as_deref() != Some(name.as_str())
        {
            return MatchResult::no_match();
        }
        if let Some(file_name) = &self.file_name
            && part.file_name.as_deref() != Some(file_name.as_str())
        {
            return MatchResult::no_match();
        }

        let header_results: Vec<MatchResult> = self
            .headers
            .iter()
            .map(|(name, pattern)| {
                let values = part.headers.get_all(name);
                pattern.match_values(&values)
            })
            .collect();
        let body_bytes = part
            .body
            .as_bytes()
            .or_else(|| part.body.as_text().map(str::as_bytes));
        let body_results: Vec<MatchResult> = self
            .body_patterns
            .iter()
            .map(|pattern| pattern.match_bytes(body_bytes))
            .collect();

        MatchResult::aggregate(
            &header_results
                .into_iter()
                .chain(body_results)
                .collect::<Vec<_>>(),
        )
    }

    /// Serialises the multipart pattern.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(name) = &self.name {
            object.insert("name".to_owned(), Value::String(name.clone()));
        }
        if let Some(file_name) = &self.file_name {
            object.insert("fileName".to_owned(), Value::String(file_name.clone()));
        }
        object.insert(
            "matchingType".to_owned(),
            Value::String(
                match self.matching_type {
                    MultipartMatchingType::Any => "ANY",
                    MultipartMatchingType::All => "ALL",
                }
                .to_owned(),
            ),
        );
        if !self.headers.is_empty() {
            object.insert(
                "headers".to_owned(),
                Value::Object(
                    self.headers
                        .iter()
                        .map(|(name, pattern)| (name.clone(), pattern.as_json()))
                        .collect(),
                ),
            );
        }
        if !self.body_patterns.is_empty() {
            object.insert(
                "bodyPatterns".to_owned(),
                Value::Array(
                    self.body_patterns
                        .iter()
                        .map(StringValuePattern::as_json)
                        .collect(),
                ),
            );
        }
        Value::Object(object)
    }
}

/// Basic auth credentials shorthand.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasicCredentials {
    /// Username.
    pub username: String,
    /// Password.
    pub password: String,
}

/// Custom matcher reference.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomMatcherDefinition {
    /// Matcher name.
    pub name: String,
    /// Matcher parameters.
    pub parameters: Value,
}

impl StringValuePattern {
    /// Parses a Rmock string-value pattern.
    pub fn from_json(value: &Value) -> Result<Self, PatternError> {
        let object = value
            .as_object()
            .ok_or_else(|| PatternError::new("pattern must be a JSON object"))?;

        if let Some(value) = object.get("and") {
            return Ok(Self::And(parse_pattern_array(value)?));
        }
        if let Some(value) = object.get("or") {
            return Ok(Self::Or(parse_pattern_array(value)?));
        }
        if let Some(value) = object.get("not") {
            return Ok(Self::Not(Box::new(Self::from_json(value)?)));
        }
        if object.get("anything").and_then(Value::as_bool) == Some(true) {
            return Ok(Self::Anything);
        }
        if object.get("absent").and_then(Value::as_bool) == Some(true) {
            return Ok(Self::Absent);
        }
        if let Some(value) = object.get("equalTo") {
            return Ok(Self::EqualTo {
                value: required_string(value, "equalTo")
                    .map_err(PatternError::new)?
                    .to_owned(),
                case_insensitive: object
                    .get("caseInsensitive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
        if let Some(value) = object.get("equalToNumber") {
            return Ok(Self::EqualToNumber {
                value: required_number(value, "equalToNumber")?,
            });
        }
        if let Some(value) = object.get("greaterThanNumber") {
            return Ok(Self::GreaterThanNumber {
                value: required_number(value, "greaterThanNumber")?,
            });
        }
        if let Some(value) = object.get("greaterThanEqualNumber") {
            return Ok(Self::GreaterThanEqualNumber {
                value: required_number(value, "greaterThanEqualNumber")?,
            });
        }
        if let Some(value) = object.get("lessThanNumber") {
            return Ok(Self::LessThanNumber {
                value: required_number(value, "lessThanNumber")?,
            });
        }
        if let Some(value) = object.get("lessThanEqualNumber") {
            return Ok(Self::LessThanEqualNumber {
                value: required_number(value, "lessThanEqualNumber")?,
            });
        }
        if let Some(value) = object.get("contains") {
            return Ok(Self::Contains {
                value: required_string(value, "contains")
                    .map_err(PatternError::new)?
                    .to_owned(),
            });
        }
        if let Some(value) = object.get("doesNotContain") {
            return Ok(Self::DoesNotContain {
                value: required_string(value, "doesNotContain")
                    .map_err(PatternError::new)?
                    .to_owned(),
            });
        }
        if let Some(value) = object.get("matches") {
            return Ok(Self::MatchesRegex {
                regex: RegexSource::new(
                    required_string(value, "matches").map_err(PatternError::new)?,
                )?,
            });
        }
        if let Some(value) = object.get("doesNotMatch") {
            return Ok(Self::DoesNotMatchRegex {
                regex: RegexSource::new(
                    required_string(value, "doesNotMatch").map_err(PatternError::new)?,
                )?,
            });
        }
        if let Some(value) = object.get("binaryEqualTo") {
            let encoded = required_string(value, "binaryEqualTo").map_err(PatternError::new)?;
            return Ok(Self::BinaryEqualTo {
                bytes: STANDARD
                    .decode(encoded)
                    .map_err(|error| PatternError::new(format!("invalid base64: {error}")))?,
            });
        }
        if let Some(value) = object.get("equalToJson") {
            let expected = match value {
                Value::String(value) => serde_json::from_str(value).map_err(|error| {
                    PatternError::new(format!("equalToJson is not valid JSON: {error}"))
                })?,
                other => other.clone(),
            };
            return Ok(Self::EqualToJson {
                expected,
                ignore_array_order: object
                    .get("ignoreArrayOrder")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                ignore_extra_elements: object
                    .get("ignoreExtraElements")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            });
        }
        if let Some(value) = object.get("matchesJsonPath") {
            return parse_json_path(value);
        }
        if let Some(value) = object.get("matchesJsonSchema") {
            let schema = match value {
                Value::String(value) => serde_json::from_str(value).map_err(|error| {
                    PatternError::new(format!("matchesJsonSchema is not valid JSON: {error}"))
                })?,
                other => other.clone(),
            };
            return Ok(Self::MatchesJsonSchema {
                schema,
                schema_version: object
                    .get("schemaVersion")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
            });
        }
        if let Some(value) = object.get("equalToXml") {
            return Ok(Self::EqualToXml {
                expected: required_string(value, "equalToXml")
                    .map_err(PatternError::new)?
                    .to_owned(),
                options: xml_options(object),
            });
        }
        if let Some(value) = object.get("matchesXPath") {
            return parse_xpath(value);
        }
        if let Some(value) = object.get("matchesPathTemplate") {
            return Ok(Self::MatchesPathTemplate {
                template: PathTemplate::parse(
                    required_string(value, "matchesPathTemplate").map_err(PatternError::new)?,
                )
                .map_err(|error| PatternError::new(error.to_string()))?,
            });
        }
        if let Some(value) = object.get("before") {
            return Ok(Self::BeforeDateTime {
                expected: required_string(value, "before")
                    .map_err(PatternError::new)?
                    .to_owned(),
                options: date_options(object)?,
            });
        }
        if let Some(value) = object.get("after") {
            return Ok(Self::AfterDateTime {
                expected: required_string(value, "after")
                    .map_err(PatternError::new)?
                    .to_owned(),
                options: date_options(object)?,
            });
        }
        if let Some(value) = object.get("equalToDateTime") {
            return Ok(Self::EqualToDateTime {
                expected: required_string(value, "equalToDateTime")
                    .map_err(PatternError::new)?
                    .to_owned(),
                options: date_options(object)?,
            });
        }

        Err(PatternError::new("unsupported string value pattern"))
    }
}

fn parse_pattern_array(value: &Value) -> Result<Vec<StringValuePattern>, PatternError> {
    value
        .as_array()
        .ok_or_else(|| PatternError::new("pattern list must be an array"))?
        .iter()
        .map(StringValuePattern::from_json)
        .collect()
}

fn parse_json_path(value: &Value) -> Result<StringValuePattern, PatternError> {
    match value {
        Value::String(expression) => {
            if expression.len() > MAX_EXPRESSION_LENGTH {
                return Err(PatternError::new("JSONPath expression is too long"));
            }
            Ok(StringValuePattern::MatchesJsonPath {
                expression: expression.clone(),
                nested: None,
            })
        }
        Value::Object(object) => {
            let expression = object
                .get("expression")
                .and_then(Value::as_str)
                .ok_or_else(|| PatternError::new("matchesJsonPath requires expression"))?;
            if expression.len() > MAX_EXPRESSION_LENGTH {
                return Err(PatternError::new("JSONPath expression is too long"));
            }
            let nested = nested_pattern(object, &["expression"])?;
            Ok(StringValuePattern::MatchesJsonPath {
                expression: expression.to_owned(),
                nested: nested.map(Box::new),
            })
        }
        _ => Err(PatternError::new(
            "matchesJsonPath must be a string or object",
        )),
    }
}

fn parse_xpath(value: &Value) -> Result<StringValuePattern, PatternError> {
    match value {
        Value::String(expression) => {
            if expression.len() > MAX_EXPRESSION_LENGTH {
                return Err(PatternError::new("XPath expression is too long"));
            }
            Ok(StringValuePattern::MatchesXPath {
                expression: expression.clone(),
                namespaces: BTreeMap::new(),
                nested: None,
            })
        }
        Value::Object(object) => {
            let expression = object
                .get("expression")
                .and_then(Value::as_str)
                .ok_or_else(|| PatternError::new("matchesXPath requires expression"))?;
            if expression.len() > MAX_EXPRESSION_LENGTH {
                return Err(PatternError::new("XPath expression is too long"));
            }
            let namespaces = object
                .get("xPathNamespaces")
                .and_then(Value::as_object)
                .map(|namespaces| {
                    namespaces
                        .iter()
                        .filter_map(|(prefix, uri)| {
                            uri.as_str().map(|uri| (prefix.clone(), uri.to_owned()))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let nested = nested_pattern(object, &["expression", "xPathNamespaces"])?;
            Ok(StringValuePattern::MatchesXPath {
                expression: expression.to_owned(),
                namespaces,
                nested: nested.map(Box::new),
            })
        }
        _ => Err(PatternError::new("matchesXPath must be a string or object")),
    }
}

fn nested_pattern(
    object: &Map<String, Value>,
    excluded: &[&str],
) -> Result<Option<StringValuePattern>, PatternError> {
    let mut nested = object.clone();
    for key in excluded {
        nested.remove(*key);
    }
    if nested.keys().any(|key| {
        matches!(
            key.as_str(),
            "equalTo"
                | "contains"
                | "matches"
                | "equalToJson"
                | "matchesJsonPath"
                | "matchesXPath"
                | "equalToXml"
                | "before"
                | "after"
                | "equalToDateTime"
        )
    }) {
        StringValuePattern::from_json(&Value::Object(nested)).map(Some)
    } else {
        Ok(None)
    }
}

fn date_options(object: &Map<String, Value>) -> Result<DateTimeOptions, PatternError> {
    let truncate_expected = object
        .get("truncateExpected")
        .and_then(Value::as_str)
        .map(|value| {
            DateTimeTruncation::parse(value)
                .ok_or_else(|| PatternError::new(format!("invalid truncateExpected: {value}")))
        })
        .transpose()?;
    let truncate_actual = object
        .get("truncateActual")
        .and_then(Value::as_str)
        .map(|value| {
            DateTimeTruncation::parse(value)
                .ok_or_else(|| PatternError::new(format!("invalid truncateActual: {value}")))
        })
        .transpose()?;
    let expected_offset_unit = object
        .get("expectedOffsetUnit")
        .and_then(Value::as_str)
        .map(|value| {
            DateTimeUnit::parse(value)
                .ok_or_else(|| PatternError::new(format!("invalid expectedOffsetUnit: {value}")))
        })
        .transpose()?;

    Ok(DateTimeOptions {
        actual_format: object
            .get("actualFormat")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        truncate_expected,
        truncate_actual,
        apply_truncation_last: object
            .get("applyTruncationLast")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        expected_offset: object.get("expectedOffset").and_then(Value::as_i64),
        expected_offset_unit,
    })
}

fn xml_options(object: &Map<String, Value>) -> XmlOptions {
    XmlOptions {
        enable_placeholders: object
            .get("enablePlaceholders")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        placeholder_opening: object
            .get("placeholderOpeningDelimiterRegex")
            .or_else(|| object.get("placeholderOpeningDelimiter"))
            .and_then(Value::as_str)
            .unwrap_or("${")
            .to_owned(),
        placeholder_closing: object
            .get("placeholderClosingDelimiterRegex")
            .or_else(|| object.get("placeholderClosingDelimiter"))
            .and_then(Value::as_str)
            .unwrap_or("}")
            .to_owned(),
        exempted_comparisons: object
            .get("exemptedComparisons")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default(),
        ignore_order_of_same_node: object
            .get("ignoreOrderOfSameNode")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{key} must be a string"))
}

fn required_number(value: &Value, key: &str) -> Result<f64, PatternError> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|value| value.parse().ok()))
        .ok_or_else(|| PatternError::new(format!("{key} must be numeric")))
}

impl MultipartPattern {
    /// Parses a multipart pattern.
    pub fn from_json(value: &Value) -> Result<Self, PatternError> {
        let object = value
            .as_object()
            .ok_or_else(|| PatternError::new("multipart pattern must be an object"))?;
        let headers = object
            .get("headers")
            .and_then(Value::as_object)
            .map(|headers| {
                headers
                    .iter()
                    .map(|(name, value)| Ok((name.clone(), MultiValuePattern::from_json(value)?)))
                    .collect::<Result<BTreeMap<_, _>, PatternError>>()
            })
            .transpose()?
            .unwrap_or_default();
        let body_patterns = object
            .get("bodyPatterns")
            .and_then(Value::as_array)
            .map(|patterns| {
                patterns
                    .iter()
                    .map(StringValuePattern::from_json)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();

        Ok(Self {
            name: object
                .get("name")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            file_name: object
                .get("fileName")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned),
            matching_type: match object
                .get("matchingType")
                .and_then(Value::as_str)
                .unwrap_or("ANY")
            {
                "ALL" => MultipartMatchingType::All,
                _ => MultipartMatchingType::Any,
            },
            headers,
            body_patterns,
        })
    }
}

impl MultiValuePattern {
    /// Parses a multi-value pattern.
    pub fn from_json(value: &Value) -> Result<Self, PatternError> {
        let Some(object) = value.as_object() else {
            return Ok(Self::Single(Box::new(StringValuePattern::from_json(
                value,
            )?)));
        };

        if let Some(values) = object.get("hasExactly") {
            return Ok(Self::HasExactly(
                values
                    .as_array()
                    .ok_or_else(|| PatternError::new("hasExactly must be an array"))?
                    .iter()
                    .map(StringValuePattern::from_json)
                    .collect::<Result<Vec<_>, _>>()?,
            ));
        }
        if let Some(values) = object.get("includes") {
            return Ok(Self::Includes(
                values
                    .as_array()
                    .ok_or_else(|| PatternError::new("includes must be an array"))?
                    .iter()
                    .map(StringValuePattern::from_json)
                    .collect::<Result<Vec<_>, _>>()?,
            ));
        }

        Ok(Self::Single(Box::new(StringValuePattern::from_json(
            value,
        )?)))
    }
}

/// Parses multipart parts when the request has not parsed them yet.
pub fn multipart_parts(content_type: &str, body: &Entity) -> Vec<MultipartPart> {
    match body {
        Entity::Binary(bytes) => parse_multipart(content_type, bytes),
        Entity::Text { data, .. } => parse_multipart(content_type, data.as_bytes()),
        _ => Vec::new(),
    }
}
