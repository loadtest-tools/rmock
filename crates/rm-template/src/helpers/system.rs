// SPDX-License-Identifier: Apache-2.0

//! `systemValue` helper.

use std::sync::Arc;

use handlebars::{Helper, HelperDef, RenderError, ScopedJson};
use regex::Regex;
use serde_json::Value;

use super::util::{error_message, hash_string};

pub struct SystemValueHelper {
    /// Case-insensitive permitted key patterns.
    pub patterns: Arc<Vec<Regex>>,
}

impl HelperDef for SystemValueHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        let key = hash_string(h, "key").unwrap_or_default();
        if key.is_empty() {
            return Ok(ScopedJson::Derived(Value::String(error_message(
                "The key cannot be empty",
            ))));
        }
        if !self.patterns.iter().any(|pattern| pattern.is_match(&key)) {
            return Ok(ScopedJson::Derived(Value::String(error_message(format!(
                "Access to {key} is denied"
            )))));
        }
        let value_type = hash_string(h, "type").unwrap_or_else(|| "ENVIRONMENT".to_owned());
        let default = hash_string(h, "default").unwrap_or_default();
        let value = match value_type.as_str() {
            "ENVIRONMENT" => std::env::var(&key).unwrap_or(default),
            "PROPERTY" => std::env::var(&key).unwrap_or(default),
            _ => String::new(),
        };
        Ok(ScopedJson::Derived(Value::String(value)))
    }
}
