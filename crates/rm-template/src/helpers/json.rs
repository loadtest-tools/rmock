// SPDX-License-Identifier: Apache-2.0

//! JSONPath and JSON manipulation helpers.

use handlebars::{Helper, HelperDef, RenderError, ScopedJson};
use serde_json::Value;
use serde_json_path::JsonPath;

use super::util::{arg, arg_string, error_message, hash_bool, hash_i64, hash_string};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Segment {
    Key(String),
    Index(usize),
    Wildcard,
}

fn parse_path(expression: &str) -> Result<Vec<Segment>, String> {
    let trimmed = expression.trim();
    if trimmed.is_empty() {
        return Err("JSONPath expression is empty".to_owned());
    }
    let mut chars = trimmed.chars().peekable();
    if chars.peek() == Some(&'$') {
        chars.next();
    } else if chars.peek() != Some(&'.') && chars.peek() != Some(&'[') {
        return Ok(vec![Segment::Key(trimmed.to_owned())]);
    }
    let mut segments = Vec::new();
    while let Some(character) = chars.next() {
        match character {
            '.' => {
                let mut name = String::new();
                while let Some(next) = chars.peek() {
                    if *next == '.' || *next == '[' {
                        break;
                    }
                    name.push(*next);
                    chars.next();
                }
                if name.is_empty() {
                    return Err(format!("Invalid JSONPath expression '{expression}'"));
                }
                segments.push(Segment::Key(name));
            }
            '[' => {
                let mut content = String::new();
                let mut closed = false;
                for next in chars.by_ref() {
                    if next == ']' {
                        closed = true;
                        break;
                    }
                    content.push(next);
                }
                if !closed {
                    return Err(format!("Invalid JSONPath expression '{expression}'"));
                }
                let content = content.trim();
                if content == "*" {
                    segments.push(Segment::Wildcard);
                } else if (content.starts_with('\'') && content.ends_with('\''))
                    || (content.starts_with('"') && content.ends_with('"'))
                {
                    segments.push(Segment::Key(content[1..content.len() - 1].to_owned()));
                } else if let Ok(index) = content.parse::<usize>() {
                    segments.push(Segment::Index(index));
                } else {
                    segments.push(Segment::Key(content.to_owned()));
                }
            }
            _ => {
                return Err(format!("Invalid JSONPath expression '{expression}'"));
            }
        }
    }
    Ok(segments)
}

fn get_at<'a>(value: &'a Value, segments: &[Segment]) -> Option<&'a Value> {
    let mut current = value;
    for segment in segments {
        match segment {
            Segment::Key(key) => current = current.get(key)?,
            Segment::Index(index) => current = current.get(*index)?,
            Segment::Wildcard => return None,
        }
    }
    Some(current)
}

fn get_at_mut<'a>(value: &'a mut Value, segments: &[Segment]) -> Option<&'a mut Value> {
    let mut current = value;
    for segment in segments {
        match segment {
            Segment::Key(key) => current = current.get_mut(key)?,
            Segment::Index(index) => current = current.get_mut(*index)?,
            Segment::Wildcard => return None,
        }
    }
    Some(current)
}

fn remove_at(value: &mut Value, segments: &[Segment]) -> bool {
    let Some((last, prefix)) = segments.split_last() else {
        return false;
    };
    let Some(parent) = get_at_mut(value, prefix) else {
        return false;
    };
    match (parent, last) {
        (Value::Object(object), Segment::Key(key)) => object.remove(key).is_some(),
        (Value::Array(values), Segment::Index(index)) => {
            if *index < values.len() {
                values.remove(*index);
                true
            } else {
                false
            }
        }
        (Value::Array(values), Segment::Wildcard) => {
            let empty = values.is_empty();
            values.clear();
            !empty
        }
        _ => false,
    }
}

pub struct JsonPathHelper;

impl HelperDef for JsonPathHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let input = arg(h, 0).cloned().unwrap_or(Value::Null);
        if input.is_null() || input.as_str().is_some_and(str::is_empty) {
            return Ok(ScopedJson::Derived(Value::String(String::new())));
        }
        let Some(expression) = arg_string(h, 1) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "The JSONPath cannot be empty",
            ))));
        };
        let value = match &input {
            Value::String(text) => match serde_json::from_str::<Value>(text) {
                Ok(value) => value,
                Err(_) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                        "{text} is not valid JSON"
                    )))));
                }
            },
            other => other.clone(),
        };
        let Ok(path) = JsonPath::parse(&expression) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "{expression} is not a valid JSONPath expression"
            )))));
        };
        let nodes = path.query(&value);
        if nodes.is_empty() {
            let default = h
                .hash_get("default")
                .map_or(Value::String(String::new()), |value| value.value().clone());
            return Ok(ScopedJson::Derived(default));
        }
        let values: Vec<Value> = nodes.all().into_iter().cloned().collect();
        if values.len() == 1 {
            Ok(ScopedJson::Derived(
                values.into_iter().next().unwrap_or(Value::Null),
            ))
        } else {
            Ok(ScopedJson::Derived(Value::Array(values)))
        }
    }
}

pub struct JsonMergeHelper;

impl HelperDef for JsonMergeHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(base) = arg_string(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Base JSON parameter must be a string",
            ))));
        };
        let mut base: Value = match serde_json::from_str(&base) {
            Ok(value) => value,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "Base JSON is not valid JSON ('{base}')"
                )))));
            }
        };
        if !base.is_object() {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "Base JSON is not a JSON object ('{base}')"
            )))));
        }
        let merge = arg(h, 1).cloned();
        let merge = match merge {
            Some(Value::String(text)) => text,
            _ => {
                return Ok(ScopedJson::Derived(Value::String(error_message(
                    "JSON to merge must be a string",
                ))));
            }
        };
        let merge: Value = match serde_json::from_str(&merge) {
            Ok(value) => value,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "JSON to merge is not valid JSON ('{merge}')"
                )))));
            }
        };
        if !merge.is_object() {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "JSON to merge is not a JSON object ('{merge}')"
            )))));
        }
        let remove_nulls = hash_bool(h, "removeNulls").unwrap_or(false);
        merge_json(&mut base, &merge, remove_nulls);
        Ok(ScopedJson::Derived(Value::String(
            serde_json::to_string(&base).unwrap_or_default(),
        )))
    }
}

fn merge_json(base: &mut Value, other: &Value, remove_nulls: bool) {
    if let (Value::Object(base), Value::Object(other)) = (base, other) {
        for (key, value) in other {
            if value.is_object() {
                match base.get_mut(key) {
                    Some(existing) if existing.is_object() => {
                        merge_json(existing, value, remove_nulls);
                    }
                    _ => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            } else if remove_nulls && value.is_null() {
                base.remove(key);
            } else {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

pub struct JsonRemoveHelper;

impl HelperDef for JsonRemoveHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(input) = arg_string(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Input JSON must be a string",
            ))));
        };
        if input == "null" {
            return Ok(ScopedJson::Derived(Value::String(input)));
        }
        let Some(expression) = arg_string(h, 1) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "A single JSONPath expression parameter must be supplied",
            ))));
        };
        let mut value: Value = match serde_json::from_str(&input) {
            Ok(value) => value,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "Input JSON string is not valid JSON ('{input}')"
                )))));
            }
        };
        let segments = match parse_path(&expression) {
            Ok(segments) => segments,
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        let _ = remove_at(&mut value, &segments);
        Ok(ScopedJson::Derived(Value::String(
            serde_json::to_string(&value).unwrap_or_default(),
        )))
    }
}

pub struct JsonArrayAddHelper;

impl HelperDef for JsonArrayAddHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(input) = arg_string(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Base JSON must be a string",
            ))));
        };
        let mut root: Value = match serde_json::from_str(&input) {
            Ok(value) => value,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "Base JSON is not valid JSON ('{input}')"
                )))));
            }
        };
        let json_path = hash_string(h, "jsonPath");
        let target = match &json_path {
            Some(expression) => {
                let segments = match parse_path(expression) {
                    Ok(segments) => segments,
                    Err(_) => {
                        return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                            "jsonPath option is not valid JSONPath expression ('{expression}')"
                        )))));
                    }
                };
                get_at(&root, &segments).cloned()
            }
            None => Some(root.clone()),
        };
        if !matches!(target, Some(Value::Array(_))) {
            let detail = json_path.as_ref().map_or_else(
                || format!("'{input}'"),
                |expression| format!("root: '{input}', jsonPath: '{expression}'"),
            );
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "Target JSON is not a JSON array ({detail})"
            )))));
        }
        let Some(item) = arg(h, 1) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Item-to-add JSON must be a string",
            ))));
        };
        let item_value = match item {
            Value::String(text) => match serde_json::from_str(text) {
                Ok(value) => value,
                Err(_) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                        "Item-to-add JSON is not valid JSON ('{text}')"
                    )))));
                }
            },
            other => other.clone(),
        };
        let flatten = hash_bool(h, "flatten").unwrap_or(false);
        let current = match &json_path {
            Some(expression) => {
                let segments = parse_path(expression).unwrap_or_default();
                get_at_mut(&mut root, &segments)
            }
            None => Some(&mut root),
        };
        let Some(Value::Array(values)) = current else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Target JSON is not a JSON array",
            ))));
        };
        if flatten {
            if let Value::Array(items) = item_value {
                values.extend(items);
            } else {
                values.push(item_value);
            }
        } else {
            values.push(item_value);
        }
        if let Some(max_items) = hash_i64(h, "maxItems") {
            if max_items < 0 {
                return Ok(ScopedJson::Derived(Value::String(error_message(
                    "maxItems option integer must be positive",
                ))));
            }
            let max_items = max_items as usize;
            if values.len() > max_items {
                let excess = values.len() - max_items;
                values.drain(0..excess);
            }
        }
        Ok(ScopedJson::Derived(Value::String(
            serde_json::to_string(&root).unwrap_or_default(),
        )))
    }
}

pub struct JsonSortHelper;

impl HelperDef for JsonSortHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(input) = arg_string(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Input JSON must be a string",
            ))));
        };
        if input == "null" {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Cannot sort a JSON null value - input must be a JSON array",
            ))));
        }
        let Some(expression) = arg_string(h, 1) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "A single JSONPath expression parameter must be supplied",
            ))));
        };
        let order = hash_string(h, "order").unwrap_or_else(|| "asc".to_owned());
        if order != "asc" && order != "desc" {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "order parameter must be 'asc' or 'desc'",
            ))));
        }
        let nulls = hash_string(h, "nulls").unwrap_or_else(|| "first".to_owned());
        if nulls != "first" && nulls != "last" {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "nulls parameter must be 'first' or 'last'",
            ))));
        }
        let Some(wildcard) = expression.find("[*]") else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "JSONPath must include [*] to specify array location (e.g., '$[*].name' or '$.users[*].name')",
            ))));
        };
        let array_expression = &expression[..wildcard];
        let array_expression = if array_expression.is_empty() {
            "$"
        } else {
            array_expression
        };
        let field_expression = &expression[wildcard + 3..];
        let mut root: Value = match serde_json::from_str(&input) {
            Ok(value) => value,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "Input JSON string is not valid JSON ('{input}')"
                )))));
            }
        };
        let array_segments = match parse_path(array_expression) {
            Ok(segments) => segments,
            Err(_) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(
                    "JSONPath expression did not match any values",
                ))));
            }
        };
        let field_segments = if field_expression.is_empty() || field_expression == "." {
            Vec::new()
        } else {
            match parse_path(field_expression.trim_start_matches('.')) {
                Ok(segments) => segments,
                Err(_) => {
                    return Ok(ScopedJson::Derived(Value::String(error_message(
                        "Invalid JSONPath expression",
                    ))));
                }
            }
        };
        let Some(array) = get_at(&root, &array_segments) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "Array not found at path ('{array_expression}')"
            )))));
        };
        let Value::Array(values) = array else {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "JSONPath does not reference an array ('{array_expression}')"
            )))));
        };
        let mut pairs: Vec<(Value, Value)> = values
            .iter()
            .map(|value| {
                let sort_value = if field_segments.is_empty() {
                    value.clone()
                } else {
                    get_at(value, &field_segments)
                        .cloned()
                        .unwrap_or(Value::Null)
                };
                (value.clone(), sort_value)
            })
            .collect();
        if pairs
            .iter()
            .any(|(_, value)| value.is_array() || value.is_object())
        {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "All sort field values must be of the same comparable type (Number, String, or Boolean)",
            ))));
        }
        pairs.sort_by(|left, right| {
            let ordering = compare_json(&left.1, &right.1, &nulls);
            if order == "desc" {
                ordering.reverse()
            } else {
                ordering
            }
        });
        let sorted: Vec<Value> = pairs.into_iter().map(|(value, _)| value).collect();
        if array_segments.is_empty() {
            root = Value::Array(sorted);
        } else if let Some(target) = get_at_mut(&mut root, &array_segments) {
            *target = Value::Array(sorted);
        }
        Ok(ScopedJson::Derived(Value::String(
            serde_json::to_string(&root).unwrap_or_default(),
        )))
    }
}

fn compare_json(left: &Value, right: &Value, nulls: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (left, right) {
        (Value::Null, Value::Null) => Ordering::Equal,
        (Value::Null, _) => {
            if nulls == "last" {
                Ordering::Greater
            } else {
                Ordering::Less
            }
        }
        (_, Value::Null) => {
            if nulls == "last" {
                Ordering::Less
            } else {
                Ordering::Greater
            }
        }
        (Value::Number(left), Value::Number(right)) => left
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&right.as_f64().unwrap_or(0.0))
            .unwrap_or(Ordering::Equal),
        (Value::String(left), Value::String(right)) => left.cmp(right),
        (Value::Bool(left), Value::Bool(right)) => left.cmp(right),
        _ => Ordering::Equal,
    }
}
