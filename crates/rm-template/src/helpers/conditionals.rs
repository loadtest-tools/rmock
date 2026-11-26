// SPDX-License-Identifier: Apache-2.0

//! Conditional helpers matching Handlebars.java semantics.

use std::cmp::Ordering;

use handlebars::{
    Context, Helper, HelperDef, HelperResult, Output, RenderContext, RenderError, Renderable,
    ScopedJson,
};
use serde_json::Value;

use super::util::{hash_string, write_value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Comparison {
    Equal,
    NotEqual,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

fn compare_values(left: &Value, right: &Value) -> Option<Ordering> {
    match (left, right) {
        (Value::Number(left), Value::Number(right)) => left
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&right.as_f64().unwrap_or(0.0)),
        (Value::Number(left), Value::String(right)) => left
            .as_f64()
            .unwrap_or(0.0)
            .partial_cmp(&right.parse::<f64>().ok()?),
        (Value::String(left), Value::Number(right)) => left
            .parse::<f64>()
            .ok()?
            .partial_cmp(&right.as_f64().unwrap_or(0.0)),
        (Value::String(left), Value::String(right)) => Some(left.cmp(right)),
        (Value::Bool(left), Value::Bool(right)) => Some(left.cmp(right)),
        (Value::Null, Value::Null) => Some(Ordering::Equal),
        _ => None,
    }
}

fn values_equal(left: &Value, right: &Value) -> bool {
    if left == right {
        return true;
    }
    match (left, right) {
        (Value::Number(_), Value::String(_)) | (Value::String(_), Value::Number(_)) => {
            compare_values(left, right) == Some(Ordering::Equal)
        }
        _ => false,
    }
}

pub struct ComparisonHelper(pub Comparison);

impl ComparisonHelper {
    fn evaluate(&self, h: &Helper<'_>) -> Option<bool> {
        let left = h.param(0)?.value();
        let right = h.param(1)?.value();
        Some(match self.0 {
            Comparison::Equal => values_equal(left, right),
            Comparison::NotEqual => !values_equal(left, right),
            Comparison::Greater => compare_values(left, right) == Some(Ordering::Greater),
            Comparison::GreaterOrEqual => matches!(
                compare_values(left, right),
                Some(Ordering::Greater | Ordering::Equal)
            ),
            Comparison::Less => compare_values(left, right) == Some(Ordering::Less),
            Comparison::LessOrEqual => matches!(
                compare_values(left, right),
                Some(Ordering::Less | Ordering::Equal)
            ),
        })
    }
}

impl HelperDef for ComparisonHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = self.evaluate(h).unwrap_or(false);
        if let Some(yes) = hash_string(h, "yes")
            && value
        {
            return Ok(ScopedJson::Derived(Value::String(yes)));
        }
        if let Some(no) = hash_string(h, "no")
            && !value
        {
            return Ok(ScopedJson::Derived(Value::String(no)));
        }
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
        let value = self.evaluate(h).unwrap_or(false);
        if let Some(template) = if value { h.template() } else { h.inverse() } {
            template.render(r, ctx, rc, out)?;
            return Ok(());
        }
        if h.template().is_some() {
            return Ok(());
        }
        if value {
            if let Some(yes) = hash_string(h, "yes") {
                write_value(r, rc, out, &yes)?;
                return Ok(());
            }
        } else if let Some(no) = hash_string(h, "no") {
            write_value(r, rc, out, &no)?;
            return Ok(());
        }
        write_value(r, rc, out, if value { "true" } else { "false" })?;
        Ok(())
    }
}

fn write_bool_block<'reg: 'rc, 'rc>(
    value: bool,
    h: &Helper<'rc>,
    r: &'reg handlebars::Handlebars<'reg>,
    ctx: &'rc Context,
    rc: &mut RenderContext<'reg, 'rc>,
    out: &mut dyn Output,
) -> HelperResult {
    if let Some(template) = if value { h.template() } else { h.inverse() } {
        template.render(r, ctx, rc, out)?;
        return Ok(());
    }
    if h.template().is_some() {
        return Ok(());
    }
    write_value(r, rc, out, if value { "true" } else { "false" })?;
    Ok(())
}

pub struct AndHelper;

impl HelperDef for AndHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let value = h.params().iter().all(|value| truthy(value.value()));
        write_bool_block(value, h, r, ctx, rc, out)
    }

    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = h.params().iter().all(|value| truthy(value.value()));
        Ok(ScopedJson::Derived(Value::Bool(value)))
    }
}

pub struct OrHelper;

impl HelperDef for OrHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let value = h.params().iter().any(|value| truthy(value.value()));
        write_bool_block(value, h, r, ctx, rc, out)
    }

    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = h.params().iter().any(|value| truthy(value.value()));
        Ok(ScopedJson::Derived(Value::Bool(value)))
    }
}

pub struct NotHelper;

impl HelperDef for NotHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc Context,
        rc: &mut RenderContext<'reg, 'rc>,
        out: &mut dyn Output,
    ) -> HelperResult {
        let value = h.param(0).is_some_and(|value| !truthy(value.value()));
        write_bool_block(value, h, r, ctx, rc, out)
    }

    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc Context,
        _: &mut RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let value = h.param(0).is_some_and(|value| !truthy(value.value()));
        Ok(ScopedJson::Derived(Value::Bool(value)))
    }
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|value| value != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(values) => !values.is_empty(),
        Value::Object(values) => !values.is_empty(),
    }
}
