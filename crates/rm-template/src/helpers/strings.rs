// SPDX-License-Identifier: Apache-2.0

//! Standard Handlebars string, number and collection helpers.

use base64::Engine as _;
use handlebars::{
    BlockContext, BlockParams, Context, Helper, HelperDef, HelperResult, Output, RenderContext,
    RenderError, RenderErrorReason, Renderable, ScopedJson, StringOutput, Template,
};
use serde_json::{Map, Value};

use super::util::{
    arg, arg_string, error_message, has_block, hash_bool, hash_i64, hash_string, render_block,
    render_composite, value_to_i64, value_to_string, write_error, write_value,
};

/// Generic value helper.
pub struct FnValueHelper<F>(pub F);

impl<F> HelperDef for FnValueHelper<F>
where
    F: for<'a> Fn(&Helper<'a>) -> Result<Value, String> + Send + Sync,
{
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = (self.0)(h).map_err(RenderErrorReason::Other)?;
        Ok(ScopedJson::Derived(value))
    }
}

fn context_string(h: &Helper<'_>) -> Result<String, String> {
    arg_string(h, 0).ok_or_else(|| "Helper requires a value".to_owned())
}

fn write_inline_or_block<'reg: 'rc, 'rc>(
    h: &Helper<'rc>,
    r: &'reg handlebars::Handlebars<'reg>,
    ctx: &'rc Context,
    rc: &mut RenderContext<'reg, 'rc>,
    out: &mut dyn Output,
    transform: impl FnOnce(String) -> String,
) -> HelperResult {
    if let Some(template) = h.template() {
        let body = render_block(template, h, r, ctx, rc)?;
        write_value(r, rc, out, &transform(body))?;
    } else {
        let value = context_string(h).map_err(RenderErrorReason::Other)?;
        write_value(r, rc, out, &transform(value))?;
    }
    Ok(())
}

pub struct TrimHelper;

impl HelperDef for TrimHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        write_inline_or_block(h, r, ctx, rc, out, |value| value.trim().to_owned())
    }
}

pub struct Base64Helper;

impl HelperDef for Base64Helper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let decode = hash_bool(h, "decode").unwrap_or(false);
        let padding = hash_bool(h, "padding").unwrap_or(true);
        let value = if let Some(template) = h.template() {
            render_block(template, h, r, ctx, rc)?
        } else {
            context_string(h).map_err(RenderErrorReason::Other)?
        };
        if decode {
            let unpadded = value.trim_end_matches('=');
            let mut padded = unpadded.to_owned();
            while padded.len() % 4 != 0 {
                padded.push('=');
            }
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(padded.as_bytes())
                .map_err(|error| RenderErrorReason::Other(format!("Invalid base64: {error}")))?;
            write_value(r, rc, out, &String::from_utf8_lossy(&bytes))?;
        } else {
            let encoded = if padding {
                base64::engine::general_purpose::STANDARD.encode(value.as_bytes())
            } else {
                base64::engine::general_purpose::STANDARD_NO_PAD.encode(value.as_bytes())
            };
            write_value(r, rc, out, &encoded)?;
        }
        Ok(())
    }
}

pub struct UrlEncodeHelper;

impl HelperDef for UrlEncodeHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let decode = hash_bool(h, "decode").unwrap_or(false);
        let value = if let Some(template) = h.template() {
            render_block(template, h, r, ctx, rc)?
        } else {
            context_string(h).map_err(RenderErrorReason::Other)?
        };
        let result = if decode {
            url_decode(&value)
        } else {
            url_encode(&value)
        };
        write_value(r, rc, out, &result)?;
        Ok(())
    }
}

/// Java `URLEncoder`-compatible form encoding.
pub fn url_encode(value: &str) -> String {
    let mut output = String::new();
    for byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' => {
                output.push(char::from(*byte));
            }
            b' ' => output.push('+'),
            other => output.push_str(&format!("%{other:02X}")),
        }
    }
    output
}

/// Decodes form-encoded text.
pub fn url_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => {
                output.push(b' ');
                index += 1;
            }
            b'%' if index + 2 < bytes.len() => {
                let hex = &value[index + 1..index + 3];
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        output.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        output.push(bytes[index]);
                        index += 1;
                    }
                }
            }
            byte => {
                output.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&output).into_owned()
}

pub struct FormDataHelper;

impl HelperDef for FormDataHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        _ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let value = context_string(h).map_err(RenderErrorReason::Other)?;
        let url_decode = hash_bool(h, "urlDecode").unwrap_or(false);
        let form = parse_form_data(&value, url_decode);
        if let Some(variable) = arg_string(h, 1) {
            super::util::set_variable(rc, _ctx, &variable, Value::Object(form))?;
            return Ok(());
        }
        write_value(r, rc, out, &Value::Object(form).to_string())?;
        Ok(())
    }
}

fn parse_form_data(value: &str, url_decode: bool) -> Map<String, Value> {
    let mut result: Map<String, Value> = Map::new();
    for field in value.split('&') {
        let Some((key, raw)) = field.split_once('=') else {
            continue;
        };
        let value = if url_decode {
            super::strings::url_decode(raw.trim())
        } else {
            raw.trim().to_owned()
        };
        match result.get_mut(key) {
            Some(Value::Array(values)) => values.push(Value::String(value)),
            Some(existing) => {
                let first = std::mem::take(existing);
                *existing = Value::Array(vec![first, Value::String(value)]);
            }
            None => {
                result.insert(key.to_owned(), Value::String(value));
            }
        }
    }
    result
}

pub struct RegexExtractHelper;

impl HelperDef for RegexExtractHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let input = context_string(h).map_err(RenderErrorReason::Other)?;
        let Some(pattern) = arg_string(h, 1) else {
            return write_error(out, "Nothing matched ");
        };
        let regex = match super::util::compile_regex(&pattern) {
            Ok(regex) => regex,
            Err(message) => return write_error(out, message),
        };
        let mut groups = Vec::new();
        for captures in regex.captures_iter(&input) {
            if h.params().len() == 2 {
                write_value(r, rc, out, &captures[0])?;
                return Ok(());
            }
            for index in 1..captures.len() {
                if let Some(group) = captures.get(index) {
                    groups.push(Value::String(group.as_str().to_owned()));
                }
            }
        }
        if groups.is_empty() {
            if let Some(default) = hash_string(h, "default") {
                write_value(r, rc, out, &default)?;
                return Ok(());
            }
            return write_error(out, format!("Nothing matched {pattern}"));
        }
        if let Some(variable) = arg_string(h, 2) {
            let value = if groups.len() == 1 {
                groups.remove(0)
            } else {
                Value::Array(groups)
            };
            super::util::set_variable(rc, ctx, &variable, value)?;
            return Ok(());
        }
        let value = if groups.len() == 1 {
            groups.remove(0)
        } else {
            Value::Array(groups)
        };
        write_value(r, rc, out, &render_composite(&value))?;
        Ok(())
    }
}

pub struct SizeHelper;

impl HelperDef for SizeHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).unwrap_or(&Value::Null);
        let size = match value {
            Value::String(text) => text.encode_utf16().count(),
            Value::Array(values) => values.len(),
            Value::Object(values) => values.len(),
            _ => return Ok(ScopedJson::Derived(Value::Null)),
        };
        Ok(ScopedJson::Derived(Value::from(size)))
    }
}

pub struct RangeHelper;

impl HelperDef for RangeHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let lower = arg(h, 0).and_then(value_to_i64);
        let upper = arg(h, 1).and_then(value_to_i64);
        let (Some(lower), Some(upper)) = (lower, upper) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "The range helper requires both lower and upper bounds as integer parameters",
            ))));
        };
        let mut values = Vec::new();
        let mut current = lower;
        while current <= upper {
            values.push(Value::from(current));
            current = current.saturating_add(1);
        }
        Ok(ScopedJson::Derived(Value::Array(values)))
    }
}

pub struct ArrayHelper;

impl HelperDef for ArrayHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let mut values = Vec::new();
        if let Some(value) = arg(h, 0)
            && !value.is_null()
        {
            values.push(value.clone());
        }
        for value in h.params().iter().skip(1) {
            values.push(value.value().clone());
        }
        Ok(ScopedJson::Derived(Value::Array(values)))
    }
}

pub struct ArrayAddHelper;

impl HelperDef for ArrayAddHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(value) = arg(h, 0) else {
            return Ok(ScopedJson::Derived(Value::Array(Vec::new())));
        };
        let Value::Array(values) = value else {
            return Ok(ScopedJson::Derived(Value::Array(Vec::new())));
        };
        let Some(item) = arg(h, 1).cloned() else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Missing required parameter: additional value to add to list",
            ))));
        };
        let mut values = values.clone();
        let position = match parse_position(h, true) {
            Ok(position) => position,
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        match position {
            Some(position) => {
                if position < 0 || position as usize > values.len() {
                    return Ok(ScopedJson::Derived(Value::String(error_message(
                        "position must be greater than or equal to 0 and less than or equal to the size of the list",
                    ))));
                }
                values.insert(position as usize, item);
            }
            None => values.push(item),
        }
        Ok(ScopedJson::Derived(Value::Array(values)))
    }
}

pub struct ArrayRemoveHelper;

impl HelperDef for ArrayRemoveHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(Value::Array(values)) = arg(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "position must be greater than or equal to 0 and less than the size of the list",
            ))));
        };
        let position = match parse_position(h, false) {
            Ok(position) => position.unwrap_or(values.len() as i64 - 1),
            Err(message) => return Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        };
        if position < 0 || position as usize >= values.len() {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "position must be greater than or equal to 0 and less than the size of the list",
            ))));
        }
        let mut values = values.clone();
        values.remove(position as usize);
        Ok(ScopedJson::Derived(Value::Array(values)))
    }
}

fn parse_position(h: &Helper<'_>, allow_end: bool) -> Result<Option<i64>, String> {
    let Some(value) = h.hash_get("position") else {
        let _ = allow_end;
        return Ok(None);
    };
    if let Some(text) = value.value().as_str() {
        if text.eq_ignore_ascii_case("start") {
            return Ok(Some(0));
        }
        if text.eq_ignore_ascii_case("end") {
            return Ok(None);
        }
        return text
            .parse()
            .map(Some)
            .map_err(|_| "position must be 'start', 'end' or an integer".to_owned());
    }
    if let Some(number) = value.value().as_i64() {
        return Ok(Some(number));
    }
    Err("position must be 'start', 'end' or an integer".to_owned())
}

pub struct PickRandomHelper {
    pub rng: std::sync::Arc<dyn rm_core::ports::Rng>,
}

impl HelperDef for PickRandomHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(context) = arg(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Must specify either a single list argument or a set of single value arguments.",
            ))));
        };
        let mut values: Vec<Value> = match context {
            Value::Array(values) => values.clone(),
            other => {
                let mut values = vec![other.clone()];
                for value in h.params().iter().skip(1) {
                    values.push(value.value().clone());
                }
                values
            }
        };
        if values.is_empty() {
            return Ok(ScopedJson::Derived(Value::Null));
        }
        let count = hash_i64(h, "count").filter(|count| *count > 0);
        if let Some(count) = count {
            let desired = (count as usize).min(values.len());
            for index in 0..desired {
                let swap = index + (self.rng.gen_range(0, (values.len() - index) as u64) as usize);
                values.swap(index, swap);
            }
            values.truncate(desired);
            return Ok(ScopedJson::Derived(Value::Array(values)));
        }
        let index = self.rng.gen_range(0, values.len() as u64) as usize;
        Ok(ScopedJson::Derived(values[index].clone()))
    }
}

pub struct ArrayJoinHelper;

impl HelperDef for ArrayJoinHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let Some(separator) = arg_string(h, 0) else {
            return write_error(out, "Separator parameter must be a String");
        };
        let Some(first) = arg(h, 1) else {
            return write_error(out, "The parameter must be list");
        };
        let items: Vec<Value> = match first {
            Value::Array(values) => values.clone(),
            Value::String(_) => vec![first.clone()],
            other => vec![other.clone()],
        };
        let prefix = hash_string(h, "prefix").unwrap_or_default();
        let suffix = hash_string(h, "suffix").unwrap_or_default();
        if items.is_empty() {
            write_value(r, rc, out, &format!("{prefix}{suffix}"))?;
            return Ok(());
        }
        let mut result = String::new();
        if let Some(template) = h.template() {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    result.push_str(&separator);
                }
                result.push_str(&render_item(template, h, r, ctx, rc, item)?);
            }
        } else {
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    result.push_str(&separator);
                }
                result.push_str(&render_composite(item));
            }
        }
        write_value(r, rc, out, &format!("{prefix}{result}{suffix}"))?;
        Ok(())
    }
}

fn render_item<'reg: 'rc, 'rc>(
    template: &'rc Template,
    h: &Helper<'rc>,
    r: &'reg handlebars::Handlebars<'reg>,
    ctx: &'rc Context,
    rc: &mut RenderContext<'reg, 'rc>,
    item: &Value,
) -> Result<String, RenderError> {
    let mut block = BlockContext::new();
    block.set_base_value(item.clone());
    if let Some(name) = h.block_param() {
        let mut params = BlockParams::new();
        params.add_value(name, item.clone())?;
        block.set_block_params(params);
    }
    rc.push_block(block);
    let mut output = StringOutput::new();
    let result = template.render(r, ctx, rc, &mut output);
    rc.pop_block();
    result?;
    output
        .into_string()
        .map_err(|error| RenderErrorReason::Other(error.to_string()).into())
}

pub struct ParseJsonHelper;

impl HelperDef for ParseJsonHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let Some(json) = arg_string(h, 0) else {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "Missing required JSON string parameter",
            ))));
        };
        let value = parse_json_or_empty(&json);
        let value = match value {
            Ok(value) => value,
            Err(message) => {
                return Ok(ScopedJson::Derived(Value::String(error_message(message))));
            }
        };
        if let Some(variable) = arg_string(h, 1) {
            super::util::set_variable(rc, ctx, &variable, value)?;
            return Ok(ScopedJson::Derived(Value::Null));
        }
        Ok(ScopedJson::Derived(value))
    }

    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let (json, variable) = if let Some(template) = h.template() {
            let body = render_block(template, h, r, ctx, rc)?;
            (body, arg_string(h, 0))
        } else {
            let Some(json) = arg_string(h, 0) else {
                return write_error(out, "Missing required JSON string parameter");
            };
            (json, arg_string(h, 1))
        };
        let value = match parse_json_or_empty(&json) {
            Ok(value) => value,
            Err(message) => return write_error(out, message),
        };
        if let Some(variable) = variable {
            let root = rc
                .context()
                .map_or_else(|| ctx.data().clone(), |context| context.data().clone());
            let context = Context::wraps(&root)
                .map_err(|error| RenderErrorReason::Other(error.to_string()))?;
            super::util::set_variable(rc, &context, &variable, value)?;
            return Ok(());
        }
        write_value(r, rc, out, &render_composite(&value))?;
        Ok(())
    }
}

fn parse_json_or_empty(json: &str) -> Result<Value, String> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed.replace(char::is_whitespace, "") == "{}" {
        Ok(Value::Object(Map::new()))
    } else {
        serde_json::from_str::<Value>(trimmed).map_err(|error| error.to_string())
    }
}

pub struct ToJsonHelper;

impl HelperDef for ToJsonHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).cloned().unwrap_or(Value::Null);
        let json = if value.is_null() {
            "null".to_owned()
        } else {
            serde_json::to_string(&value).map_err(|error| {
                RenderErrorReason::Other(format!("Could not convert to JSON: {error}"))
            })?
        };
        Ok(ScopedJson::Derived(Value::String(json)))
    }
}

pub struct ValHelper;

impl HelperDef for ValHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).cloned().unwrap_or(Value::Null);
        let value = if value.is_null() {
            h.hash_get("or")
                .or_else(|| h.hash_get("default"))
                .map_or(Value::Null, |value| value.value().clone())
        } else {
            value
        };
        if let Some(variable) = hash_string(h, "assign") {
            super::util::set_variable(rc, ctx, &variable, value)?;
            return Ok(ScopedJson::Derived(Value::Null));
        }
        Ok(ScopedJson::Derived(value))
    }

    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let value = arg(h, 0).cloned().unwrap_or(Value::Null);
        let value = if value.is_null() {
            h.hash_get("or")
                .or_else(|| h.hash_get("default"))
                .map_or(Value::Null, |value| value.value().clone())
        } else {
            value
        };
        if let Some(variable) = hash_string(h, "assign") {
            super::util::set_variable(rc, ctx, &variable, value)?;
            return Ok(());
        }
        let rendered = render_composite(&value);
        write_value(r, rc, out, &rendered)?;
        Ok(())
    }
}

pub struct AssignHelper;

impl HelperDef for AssignHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        _: &mut dyn Output,
    ) -> HelperResult {
        let Some(name) = arg_string(h, 0) else {
            return Err(RenderErrorReason::Other(
                "assign helper requires a variable name".to_owned(),
            )
            .into());
        };
        let value = if let Some(template) = h.template() {
            Value::String(render_block(template, h, r, ctx, rc)?)
        } else {
            arg(h, 1).cloned().unwrap_or(Value::Null)
        };
        super::util::set_variable(rc, ctx, &name, value)?;
        Ok(())
    }
}

pub struct MatchesHelper;

impl MatchesHelper {
    fn is_match(h: &Helper<'_>) -> Result<bool, String> {
        let value = arg_string(h, 0).unwrap_or_default();
        let Some(pattern) = arg_string(h, 1) else {
            return Err(
                "You must specify the string to be matched and the regular expression".to_owned(),
            );
        };
        let regex = super::util::compile_regex(&pattern)?;
        Ok(regex.is_match(&value))
    }
}

impl HelperDef for MatchesHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = Self::is_match(h).map_err(RenderErrorReason::Other)?;
        Ok(ScopedJson::Derived(Value::Bool(value)))
    }

    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let matched = match Self::is_match(h) {
            Ok(value) => value,
            Err(message) => return write_error(out, message),
        };
        if has_block(h) {
            let template = if matched { h.template() } else { h.inverse() };
            if let Some(template) = template {
                template.render(r, ctx, rc, out)?;
            }
        } else {
            write_value(r, rc, out, if matched { "true" } else { "false" })?;
        }
        Ok(())
    }
}

pub struct ContainsHelper;

impl ContainsHelper {
    fn is_match(h: &Helper<'_>) -> Result<bool, String> {
        let Some(expected) = arg_string(h, 1) else {
            return Err(
                "You must specify the string or array to be matched and the regular expression"
                    .to_owned(),
            );
        };
        let Some(context) = arg(h, 0) else {
            return Ok(false);
        };
        Ok(match context {
            Value::Array(values) => values
                .iter()
                .any(|value| value_to_string(value).as_deref() == Some(expected.as_str())),
            other => value_to_string(other).is_some_and(|value| value.contains(&expected)),
        })
    }
}

impl HelperDef for ContainsHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = Self::is_match(h).map_err(RenderErrorReason::Other)?;
        Ok(ScopedJson::Derived(Value::Bool(value)))
    }

    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let matched = match Self::is_match(h) {
            Ok(value) => value,
            Err(message) => return write_error(out, message),
        };
        if has_block(h) {
            if let Some(template) = if matched { h.template() } else { h.inverse() } {
                template.render(r, ctx, rc, out)?;
            }
        } else {
            write_value(r, rc, out, if matched { "true" } else { "false" })?;
        }
        Ok(())
    }
}

pub struct MathsHelper;

impl HelperDef for MathsHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        if h.params().len() != 3 {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "All maths functions require two operands and an operator as parameters e.g. 3 '+' 2",
            ))));
        }
        let left = arg(h, 0).and_then(super::util::value_to_f64).unwrap_or(0.0);
        let operator = arg_string(h, 1).unwrap_or_default();
        let right = arg(h, 2).and_then(super::util::value_to_f64).unwrap_or(0.0);
        let result = match operator.as_str() {
            "+" => left + right,
            "-" => left - right,
            "*" | "x" => left * right,
            "/" => {
                if right == 0.0 {
                    return Ok(ScopedJson::Derived(Value::String(error_message(
                        "Division by zero",
                    ))));
                }
                left / right
            }
            "%" => left % right,
            other => {
                return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                    "{other} is not a valid mathematical operator"
                )))));
            }
        };
        Ok(ScopedJson::Derived(number_value(result)))
    }
}

fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value >= i64::MIN as f64 && value <= i64::MAX as f64 {
        Value::from(value as i64)
    } else {
        serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
    }
}

pub struct FormatJsonHelper;

impl HelperDef for FormatJsonHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let body = if let Some(template) = h.template() {
            render_block(template, h, r, ctx, rc)?.trim().to_owned()
        } else {
            context_string(h)
                .map_err(RenderErrorReason::Other)?
                .trim()
                .to_owned()
        };
        if body.is_empty() {
            return write_error(
                out,
                "formatJson should take a block of JSON to format or a single parameter of type String",
            );
        }
        let format = hash_string(h, "format").unwrap_or_else(|| "pretty".to_owned());
        let value: Value = match serde_json::from_str(&body) {
            Ok(value) => value,
            Err(_) => {
                return write_error(
                    out,
                    "There was an error parsing the json. Please make sure the json is valid",
                );
            }
        };
        let result = match format.as_str() {
            "pretty" => serde_json::to_string_pretty(&value).unwrap_or_default(),
            "compact" => serde_json::to_string(&value).unwrap_or_default(),
            other => {
                return write_error(
                    out,
                    format!("formatJson: format [{other}] should be one of [pretty, compact]"),
                );
            }
        };
        write_value(r, rc, out, &result)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StringOperation {
    Lower,
    Upper,
    Capitalize,
    Slugify,
    StripTags,
    YesNo,
}

pub fn apply_string_operation(operation: StringOperation, value: &str) -> String {
    match operation {
        StringOperation::Lower => value.to_lowercase(),
        StringOperation::Upper => value.to_uppercase(),
        StringOperation::Capitalize => capitalize_words(value),
        StringOperation::Slugify => slugify(value),
        StringOperation::StripTags => strip_tags(value),
        StringOperation::YesNo => {
            if value.is_empty() || value.eq_ignore_ascii_case("false") || value == "0" {
                "no".to_owned()
            } else {
                "yes".to_owned()
            }
        }
    }
}

fn capitalize_words(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut capitalize_next = true;
    for character in value.chars() {
        if capitalize_next {
            output.extend(character.to_uppercase());
            capitalize_next = false;
        } else {
            output.push(character);
        }
        if character.is_whitespace() {
            capitalize_next = true;
        }
    }
    output
}

fn slugify(value: &str) -> String {
    let mut output = String::new();
    let mut separator = false;
    for character in value.chars() {
        if character.is_alphanumeric() {
            if separator && !output.is_empty() {
                output.push('-');
            }
            separator = false;
            output.extend(character.to_lowercase());
        } else {
            separator = true;
        }
    }
    output
}

fn strip_tags(value: &str) -> String {
    let mut output = String::with_capacity(value.len());
    let mut in_tag = false;
    for character in value.chars() {
        match character {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => output.push(character),
            _ => {}
        }
    }
    output
}

/// Creates a `lower`/`upper`-style helper.
pub struct CaseHelper(pub StringOperation);

impl HelperDef for CaseHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let operation = self.0;
        write_inline_or_block(h, r, ctx, rc, out, |value| {
            apply_string_operation(operation, &value)
        })
    }
}

pub struct ReplaceHelper;

impl HelperDef for ReplaceHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let from = arg_string(h, 1).unwrap_or_default();
        let to = arg_string(h, 2).unwrap_or_default();
        Ok(ScopedJson::Derived(Value::String(
            value.replace(&from, &to),
        )))
    }
}

pub struct SubstringHelper;

impl HelperDef for SubstringHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let chars: Vec<char> = value.chars().collect();
        let start = arg(h, 1)
            .and_then(value_to_i64)
            .unwrap_or(0)
            .clamp(0, chars.len() as i64) as usize;
        let end = arg(h, 2)
            .and_then(value_to_i64)
            .map(|end| end.clamp(start as i64, chars.len() as i64) as usize)
            .unwrap_or(chars.len());
        Ok(ScopedJson::Derived(Value::String(
            chars[start..end].iter().collect(),
        )))
    }
}

pub struct ConcatHelper;

impl HelperDef for ConcatHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let mut output = String::new();
        for value in h.params() {
            if let Some(value) = value_to_string(value.value()) {
                output.push_str(&value);
            }
        }
        Ok(ScopedJson::Derived(Value::String(output)))
    }
}

pub struct SplitHelper;

impl HelperDef for SplitHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let separator = arg_string(h, 1).unwrap_or_else(|| " ".to_owned());
        let values = value
            .split(&separator)
            .map(|part| Value::String(part.to_owned()))
            .collect();
        Ok(ScopedJson::Derived(Value::Array(values)))
    }
}

pub struct LengthHelper;

impl HelperDef for LengthHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).unwrap_or(&Value::Null);
        let length = match value {
            Value::String(text) => text.encode_utf16().count(),
            Value::Array(values) => values.len(),
            Value::Object(values) => values.len(),
            _ => 0,
        };
        Ok(ScopedJson::Derived(Value::from(length)))
    }
}

pub struct JoinHelper;

impl HelperDef for JoinHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        ArrayJoinHelper.call(h, r, ctx, rc, out)
    }
}

pub struct NumberOpHelper(pub &'static str);

impl HelperDef for NumberOpHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let left = arg(h, 0).and_then(super::util::value_to_f64);
        let right = arg(h, 1).and_then(super::util::value_to_f64);
        let value = match self.0 {
            "abs" => left.map(f64::abs),
            "ceil" => left.map(f64::ceil),
            "floor" => left.map(f64::floor),
            "round" => left.map(f64::round),
            "isEven" => left.map(|value| if (value as i64) % 2 == 0 { 1.0 } else { 0.0 }),
            "isOdd" => left.map(|value| if (value as i64) % 2 != 0 { 1.0 } else { 0.0 }),
            op => match (left, right) {
                (Some(left), Some(right)) => Some(match op {
                    "add" => left + right,
                    "subtract" => left - right,
                    "multiply" => left * right,
                    "divide" => {
                        if right == 0.0 {
                            return Ok(ScopedJson::Derived(Value::String(error_message(
                                "Division by zero",
                            ))));
                        }
                        left / right
                    }
                    "mod" => left % right,
                    _ => return Ok(ScopedJson::Derived(Value::Null)),
                }),
                _ => None,
            },
        };
        let value = match value {
            Some(value) if matches!(self.0, "isEven" | "isOdd") => Value::Bool(value != 0.0),
            Some(value) => number_value(value),
            None => Value::Null,
        };
        Ok(ScopedJson::Derived(value))
    }
}

pub struct YesNoHelper;

impl HelperDef for YesNoHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let yes = hash_string(h, "yes").unwrap_or_else(|| "yes".to_owned());
        let no = hash_string(h, "no").unwrap_or_else(|| "no".to_owned());
        let truthy = !(value.is_empty()
            || value.eq_ignore_ascii_case("false")
            || value == "0"
            || value.eq_ignore_ascii_case("no"));
        Ok(ScopedJson::Derived(Value::String(if truthy {
            yes
        } else {
            no
        })))
    }
}

pub struct DefaultIfEmptyHelper;

impl HelperDef for DefaultIfEmptyHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).cloned().unwrap_or(Value::Null);
        let empty = match &value {
            Value::Null => true,
            Value::String(text) => text.is_empty(),
            Value::Array(values) => values.is_empty(),
            Value::Object(values) => values.is_empty(),
            _ => false,
        };
        let result = if empty {
            arg(h, 1).cloned().unwrap_or(Value::Null)
        } else {
            value
        };
        Ok(ScopedJson::Derived(result))
    }
}

pub struct NumberFormatHelper;

impl HelperDef for NumberFormatHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg(h, 0).and_then(super::util::value_to_f64).unwrap_or(0.0);
        let style = arg_string(h, 1).unwrap_or_else(|| "decimal".to_owned());
        let locale = arg_string(h, 2).unwrap_or_else(|| "en_US".to_owned());
        let result = match style.as_str() {
            "integer" => format!("{}", value.trunc() as i64),
            "percent" => format!("{:.0}%", value * 100.0),
            "currency" => {
                let symbol = if locale.contains("GB") { "£" } else { "$" };
                format!("{symbol}{value:.2}")
            }
            _ => {
                if value.fract() == 0.0 {
                    format!("{}", value as i64)
                } else {
                    format!("{value:.2}")
                }
            }
        };
        Ok(ScopedJson::Derived(Value::String(result)))
    }
}

pub struct AbbreviateHelper;

impl HelperDef for AbbreviateHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let max = hash_i64(h, "maxWidth")
            .or_else(|| arg(h, 1).and_then(value_to_i64))
            .unwrap_or(10)
            .max(4) as usize;
        let output = if value.chars().count() <= max {
            value
        } else {
            let truncated: String = value.chars().take(max - 3).collect();
            format!("{truncated}...")
        };
        Ok(ScopedJson::Derived(Value::String(output)))
    }
}

pub struct CutHelper;

impl HelperDef for CutHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let cut = arg_string(h, 1).unwrap_or_default();
        Ok(ScopedJson::Derived(Value::String(value.replace(&cut, ""))))
    }
}

pub struct CenterHelper;

impl HelperDef for CenterHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let width = hash_i64(h, "size")
            .or_else(|| arg(h, 1).and_then(value_to_i64))
            .unwrap_or(value.len() as i64)
            .max(value.len() as i64) as usize;
        let padding = width - value.len();
        let left = padding / 2;
        let right = padding - left;
        Ok(ScopedJson::Derived(Value::String(format!(
            "{}{}{}",
            " ".repeat(left),
            value,
            " ".repeat(right)
        ))))
    }
}

pub struct StringFormatHelper;

impl HelperDef for StringFormatHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let format = arg_string(h, 0).unwrap_or_default();
        let mut result = String::new();
        let mut args = h.params().iter().skip(1);
        for part in format.split("{}") {
            result.push_str(part);
            if let Some(value) = args.next() {
                result.push_str(&render_composite(value.value()));
            }
        }
        Ok(ScopedJson::Derived(Value::String(result)))
    }
}

pub struct WordWrapHelper;

impl HelperDef for WordWrapHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = arg_string(h, 0).unwrap_or_default();
        let width = hash_i64(h, "wrapLength")
            .or_else(|| arg(h, 1).and_then(value_to_i64))
            .unwrap_or(80)
            .max(1) as usize;
        let mut output = String::new();
        let mut column = 0usize;
        for word in value.split_whitespace() {
            if column > 0 && column + 1 + word.len() > width {
                output.push('\n');
                column = 0;
            } else if column > 0 {
                output.push(' ');
                column += 1;
            }
            output.push_str(word);
            column += word.len();
        }
        Ok(ScopedJson::Derived(Value::String(output)))
    }
}
