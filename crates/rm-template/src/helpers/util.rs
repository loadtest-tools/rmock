// SPDX-License-Identifier: Apache-2.0

//! Shared helper utilities.

use std::sync::Arc;

use handlebars::{
    Context, Handlebars, Helper, RenderContext, RenderError, RenderErrorReason, Renderable,
};
use regex::Regex;
use rm_core::ports::{Clock, Rng};
use serde_json::Value;

/// Runtime services shared by templating helpers.
#[derive(Clone)]
pub struct HelperRuntime {
    /// Random source.
    pub rng: Arc<dyn Rng>,
    /// Clock used by date helpers.
    pub clock: Arc<dyn Clock>,
    /// Compiled permitted system key patterns.
    pub system_keys: Arc<Vec<Regex>>,
}

impl std::fmt::Debug for HelperRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HelperRuntime")
            .field("system_keys", &self.system_keys.len())
            .finish_non_exhaustive()
    }
}

/// Returns a helper argument as a value.
pub fn arg<'a, 'rc>(h: &'a Helper<'rc>, index: usize) -> Option<&'a Value> {
    h.param(index).map(handlebars::PathAndJson::value)
}

/// Returns a helper argument as a string.
pub fn arg_string(h: &Helper<'_>, index: usize) -> Option<String> {
    arg(h, index).and_then(value_to_string)
}

/// Returns a helper hash value as a string.
pub fn hash_string(h: &Helper<'_>, key: &str) -> Option<String> {
    h.hash_get(key)
        .and_then(|value| value_to_string(value.value()))
}

/// Returns a helper hash value as a boolean.
pub fn hash_bool(h: &Helper<'_>, key: &str) -> Option<bool> {
    h.hash_get(key).and_then(|value| {
        value.value().as_bool().or_else(|| {
            value
                .value()
                .as_str()
                .map(|text| text.eq_ignore_ascii_case("true"))
        })
    })
}

/// Returns a helper hash value as an integer.
pub fn hash_i64(h: &Helper<'_>, key: &str) -> Option<i64> {
    h.hash_get(key)
        .and_then(|value| value_to_i64(value.value()))
}

/// Converts a JSON value into the string representation used by Java helpers.
pub fn value_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Null => None,
        Value::Array(_) | Value::Object(_) => Some(render_composite(value)),
    }
}

/// Renders an array/object the way `JsonRender` does.
pub fn render_composite(value: &Value) -> String {
    match value {
        Value::Array(values) => {
            let mut output = String::from("[");
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                output.push_str(&render_composite(value));
            }
            output.push(']');
            output
        }
        Value::Object(_) => "[object]".to_owned(),
        _ => value_to_string(value).unwrap_or_default(),
    }
}

/// Converts a JSON value to an integer.
pub fn value_to_i64(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok()))
            .or_else(|| number.as_f64().map(|value| value as i64)),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(value) => Some(i64::from(*value)),
        _ => None,
    }
}

/// Converts a JSON value to a floating point number.
pub fn value_to_f64(value: &Value) -> Option<f64> {
    match value {
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse().ok(),
        Value::Bool(value) => Some(if *value { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// Writes a helper result honoring the current escaping mode.
pub fn write_value(
    r: &Handlebars<'_>,
    rc: &RenderContext<'_, '_>,
    out: &mut dyn handlebars::Output,
    value: &str,
) -> Result<(), RenderError> {
    let content = if rc.is_disable_escape() {
        value.to_owned()
    } else {
        (r.get_escape_fn())(value)
    };
    out.write(&content)
        .map_err(|error| RenderErrorReason::Other(error.to_string()).into())
}

/// Returns a Java-compatible helper error string.
pub fn error_message(message: impl Into<String>) -> String {
    let message = message.into();
    if message.starts_with("[ERROR: ") {
        message
    } else {
        format!("[ERROR: {message}]")
    }
}

/// Writes a helper error and returns success.
pub fn write_error(
    out: &mut dyn handlebars::Output,
    message: impl Into<String>,
) -> Result<(), RenderError> {
    let message = error_message(message);
    out.write(&message)
        .map_err(|error| RenderErrorReason::Other(error.to_string()).into())
}

/// Renders a block template with no context changes.
pub fn render_block<'reg: 'rc, 'rc>(
    template: &'rc handlebars::Template,
    _h: &Helper<'rc>,
    r: &'reg Handlebars<'reg>,
    ctx: &'rc Context,
    rc: &mut RenderContext<'reg, 'rc>,
) -> Result<String, RenderError> {
    let mut output = handlebars::StringOutput::new();
    template.render(r, ctx, rc, &mut output)?;
    output
        .into_string()
        .map_err(|error| RenderErrorReason::Other(error.to_string()).into())
}

/// Sets a root-level variable in the active render context.
pub fn set_variable(
    rc: &mut RenderContext<'_, '_>,
    ctx: &Context,
    name: &str,
    value: Value,
) -> Result<(), RenderError> {
    let mut root = match rc.context() {
        Some(modified) => modified.data().clone(),
        None => ctx.data().clone(),
    };
    if let Value::Object(ref mut object) = root {
        object.insert(name.to_owned(), value);
    } else {
        return Err(RenderErrorReason::Other(
            "template model root is not a JSON object".to_owned(),
        )
        .into());
    }
    let context =
        Context::wraps(&root).map_err(|error| RenderErrorReason::Other(error.to_string()))?;
    rc.set_context(context);
    Ok(())
}

/// Returns true when the helper is used as a block.
pub fn has_block(h: &Helper<'_>) -> bool {
    h.template().is_some()
}

/// Parses a regex with good error text.
pub fn compile_regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|error| format!("Invalid regex string {pattern}: {error}"))
}
