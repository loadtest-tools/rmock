// SPDX-License-Identifier: Apache-2.0

//! XPath helpers.

use handlebars::{Helper, HelperDef, RenderError, ScopedJson};
use serde_json::Value;
use sxd_xpath::{Context as XPathContext, Factory, Value as XPathValue};

use super::util::{arg_string, error_message};

fn xpath_value(h: &Helper<'_>, prefix: &str) -> Result<Value, String> {
    let input = arg_string(h, 0).unwrap_or_default();
    if input.is_empty() {
        return Ok(Value::String(String::new()));
    }
    let Some(expression) = arg_string(h, 1) else {
        return Err("The XPath expression cannot be empty".to_owned());
    };
    let package =
        sxd_document::parser::parse(&input).map_err(|_| format!("{input} is not valid XML"))?;
    let document = package.as_document();
    let factory = Factory::new();
    let xpath = factory
        .build(&format!("{prefix}{expression}"))
        .map_err(|_| format!("{expression} is not a valid XPath expression"))?
        .ok_or_else(|| format!("{expression} is not a valid XPath expression"))?;
    let context = XPathContext::new();
    let value = xpath
        .evaluate(&context, document.root())
        .map_err(|_| format!("{expression} is not a valid XPath expression"))?;
    Ok(match value {
        XPathValue::Nodeset(nodeset) => {
            let values: Vec<Value> = nodeset
                .iter()
                .map(|node| Value::String(node.string_value()))
                .collect();
            if values.is_empty() {
                Value::String(String::new())
            } else if values.len() == 1 {
                values
                    .into_iter()
                    .next()
                    .unwrap_or(Value::String(String::new()))
            } else {
                Value::Array(values)
            }
        }
        XPathValue::Boolean(value) => Value::Bool(value),
        XPathValue::Number(value) => {
            serde_json::Number::from_f64(value).map_or(Value::Null, Value::Number)
        }
        XPathValue::String(value) => Value::String(value),
    })
}

pub struct XPathHelper;

impl HelperDef for XPathHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        match xpath_value(h, "") {
            Ok(value) => Ok(ScopedJson::Derived(value)),
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct SoapXPathHelper;

impl HelperDef for SoapXPathHelper {
    fn call_inner<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        _: &'reg handlebars::Handlebars<'reg>,
        _: &'rc handlebars::Context,
        _: &mut handlebars::RenderContext<'reg, 'rc>,
    ) -> Result<ScopedJson<'rc>, RenderError> {
        match xpath_value(h, "/Envelope/Body/") {
            Ok(value) => Ok(ScopedJson::Derived(value)),
            Err(message) => Ok(ScopedJson::Derived(Value::String(error_message(message)))),
        }
    }
}

pub struct FormatXmlHelper;

impl HelperDef for FormatXmlHelper {
    fn call<'reg: 'rc, 'rc>(
        &self,
        h: &Helper<'rc>,
        r: &'reg handlebars::Handlebars<'reg>,
        ctx: &'rc handlebars::Context,
        rc: &mut handlebars::RenderContext<'reg, 'rc>,
        out: &mut dyn handlebars::Output,
    ) -> handlebars::HelperResult {
        use super::util::{hash_string, render_block, write_error, write_value};
        let body = if let Some(template) = h.template() {
            render_block(template, h, r, ctx, rc)?.trim().to_owned()
        } else {
            arg_string(h, 0).unwrap_or_default().trim().to_owned()
        };
        if body.is_empty() {
            return write_error(
                out,
                "formatXml should take a block of XML to format or a single parameter of type String",
            );
        }
        if sxd_document::parser::parse(&body).is_err() {
            return write_error(out, "Input is not valid XML");
        }
        let format = hash_string(h, "format").unwrap_or_else(|| "pretty".to_owned());
        let result = match format.as_str() {
            "pretty" => pretty_xml(&body),
            "compact" => compact_xml(&body),
            other => {
                return write_error(
                    out,
                    format!("formatXml: format [{other}] should be one of [pretty, compact]"),
                );
            }
        };
        write_value(r, rc, out, &result)?;
        Ok(())
    }
}

fn tokenize_xml(value: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_tag = false;
    for character in value.chars() {
        if character == '<' && !in_tag {
            let trimmed = current.trim();
            if !trimmed.is_empty() {
                tokens.push(trimmed.to_owned());
            }
            current.clear();
            in_tag = true;
            current.push(character);
        } else if character == '>' && in_tag {
            current.push(character);
            tokens.push(current.trim().to_owned());
            current.clear();
            in_tag = false;
        } else {
            current.push(character);
        }
    }
    let trimmed = current.trim();
    if !trimmed.is_empty() {
        tokens.push(trimmed.to_owned());
    }
    tokens
}

fn pretty_xml(value: &str) -> String {
    let mut output = String::new();
    let mut depth = 0usize;
    let tokens = tokenize_xml(value);
    for (index, token) in tokens.iter().enumerate() {
        if token.starts_with("</") {
            depth = depth.saturating_sub(1);
        }
        if index > 0 {
            output.push('\n');
        }
        output.push_str(&"  ".repeat(depth));
        output.push_str(token);
        let opens = token.starts_with('<')
            && !token.starts_with("</")
            && !token.starts_with("<?")
            && !token.starts_with("<!")
            && !token.ends_with("/>")
            && !token.contains("</");
        if opens {
            depth += 1;
        }
    }
    output
}

fn compact_xml(value: &str) -> String {
    tokenize_xml(value).join("")
}
