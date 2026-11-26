// SPDX-License-Identifier: Apache-2.0

//! Template engine, cache and response transformation.

use std::{
    sync::{Arc, Mutex},
    time::Instant,
};

use handlebars::{Context, Handlebars, RenderContext, Renderable, StringOutput, Template};
use rm_core::{Request, ResponseDefinition};
use serde_json::{Map, Value};

use crate::{
    cache::{TemplateCache, TemplateCacheKey},
    error::{TemplateError, TemplateResult},
    helpers::{HelperRuntime, register_helpers, system_key_patterns},
    model::TemplateModel,
    options::TemplateOptions,
};

/// Provides additional template model data (stage 12 extensions).
pub trait TemplateModelProvider: Send + Sync {
    /// Returns additional top-level model keys.
    fn provide(
        &self,
        request: &Request,
        definition: &ResponseDefinition,
    ) -> Result<Map<String, Value>, TemplateError>;
}

/// Provides additional Handlebars helpers (stage 12 extensions).
pub trait TemplateHelperProvider: Send + Sync {
    /// Registers helpers into the engine registry.
    fn register(&self, handlebars: &mut Handlebars<'static>) -> Result<(), String>;
}

/// Handlebars-compatible template engine with a compiled template cache.
pub struct TemplateEngine {
    registry: Handlebars<'static>,
    cache: Mutex<TemplateCache>,
    options: TemplateOptions,
    model_providers: Vec<Arc<dyn TemplateModelProvider>>,
    helper_providers: Vec<Arc<dyn TemplateHelperProvider>>,
}

impl std::fmt::Debug for TemplateEngine {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("TemplateEngine")
            .field("options", &self.options)
            .field("cache_size", &self.cache_size())
            .finish_non_exhaustive()
    }
}

impl TemplateEngine {
    /// Creates an engine with default helpers.
    pub fn new(options: TemplateOptions) -> TemplateResult<Self> {
        let system_keys = system_key_patterns(&options.permitted_system_keys)
            .map_err(TemplateError::Configuration)?;
        let runtime = HelperRuntime {
            rng: Arc::clone(&options.rng),
            clock: Arc::clone(&options.clock),
            system_keys: Arc::new(system_keys),
        };
        let mut registry = Handlebars::new();
        registry.set_strict_mode(false);
        if !options.escaping_enabled {
            registry.register_escape_fn(handlebars::no_escape);
        }
        register_helpers(&mut registry, &runtime).map_err(TemplateError::Configuration)?;
        Ok(Self {
            registry,
            cache: Mutex::new(TemplateCache::new(options.max_cache_entries)),
            options,
            model_providers: Vec::new(),
            helper_providers: Vec::new(),
        })
    }

    /// Registers an additional model data provider.
    pub fn with_model_provider(mut self, provider: Arc<dyn TemplateModelProvider>) -> Self {
        self.model_providers.push(provider);
        self
    }

    /// Registers an additional helper provider.
    pub fn with_helper_provider(
        mut self,
        provider: Arc<dyn TemplateHelperProvider>,
    ) -> TemplateResult<Self> {
        provider
            .register(&mut self.registry)
            .map_err(TemplateError::Configuration)?;
        self.helper_providers.push(provider);
        Ok(self)
    }

    /// Returns engine options.
    pub fn options(&self) -> &TemplateOptions {
        &self.options
    }

    /// Returns the number of cached templates.
    pub fn cache_size(&self) -> usize {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Clears the compiled template cache.
    pub fn invalidate_cache(&self) {
        self.cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Builds a model for a response transformation.
    pub fn build_model(
        &self,
        request: &Request,
        definition: &ResponseDefinition,
    ) -> TemplateResult<TemplateModel> {
        let mut model = TemplateModel::for_request(request, &definition.transformer_parameters);
        for provider in &self.model_providers {
            let data = provider.provide(request, definition)?;
            model.merge(data)?;
        }
        Ok(model)
    }

    /// Builds a model with an `originalRequest` entry for webhooks.
    pub fn build_model_with_original(
        &self,
        request: &Request,
        original_request: &Request,
        definition: &ResponseDefinition,
    ) -> TemplateResult<TemplateModel> {
        let mut model = TemplateModel::for_request_with_original(
            request,
            original_request,
            &definition.transformer_parameters,
        );
        for provider in &self.model_providers {
            let data = provider.provide(request, definition)?;
            model.merge(data)?;
        }
        Ok(model)
    }

    /// Compiles a template without using the cache.
    pub fn compile_uncached(&self, source: &str) -> TemplateResult<Template> {
        self.check_template_size(source)?;
        Template::compile(&preprocess_template(source))
            .map_err(|error| TemplateError::Compile(clean_render_error(&error.to_string())))
    }

    /// Renders a template using the cache.
    pub fn render(
        &self,
        source: &str,
        key: &TemplateCacheKey,
        model: &TemplateModel,
    ) -> TemplateResult<String> {
        self.check_template_size(source)?;
        let template = {
            let mut cache = self
                .cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match cache.get(key) {
                Some(template) => template,
                None => {
                    let template =
                        Template::compile(&preprocess_template(source)).map_err(|error| {
                            TemplateError::Compile(clean_render_error(&error.to_string()))
                        })?;
                    cache.insert(key, template.clone());
                    template
                }
            }
        };
        self.render_template(&template, model)
    }

    /// Renders an uncached template.
    pub fn render_uncached(&self, source: &str, model: &TemplateModel) -> TemplateResult<String> {
        let template = self.compile_uncached(source)?;
        self.render_template(&template, model)
    }

    fn render_template(
        &self,
        template: &Template,
        model: &TemplateModel,
    ) -> TemplateResult<String> {
        let started = Instant::now();
        let data = model.as_value();
        let context = Context::wraps(&data)
            .map_err(|error| TemplateError::Render(clean_render_error(&error.to_string())))?;
        let mut render_context = RenderContext::new(None);
        let mut output = StringOutput::new();
        template
            .render(&self.registry, &context, &mut render_context, &mut output)
            .map_err(|error| TemplateError::Render(clean_render_error(&error.to_string())))?;
        if let Some(limit) = self.options.limits.max_render_time_ms {
            let elapsed = started.elapsed().as_millis() as u64;
            if elapsed > limit {
                return Err(TemplateError::Timeout { limit_ms: limit });
            }
        }
        let rendered = output
            .into_string()
            .map_err(|error| TemplateError::Render(error.to_string()))?;
        if rendered.len() > self.options.limits.max_output_size {
            return Err(TemplateError::OutputTooLarge {
                size: rendered.len(),
                limit: self.options.limits.max_output_size,
            });
        }
        Ok(rendered)
    }

    fn check_template_size(&self, source: &str) -> TemplateResult<()> {
        if source.len() > self.options.limits.max_template_size {
            return Err(TemplateError::TemplateTooLarge {
                size: source.len(),
                limit: self.options.limits.max_template_size,
            });
        }
        Ok(())
    }
}

fn clean_render_error(message: &str) -> String {
    message.replace("\r\n", "\n").trim().to_owned()
}

/// Rewrites Java `ListOrSingle` accesses and path aliases into constructs the
/// Rust Handlebars engine can evaluate.
pub fn preprocess_template(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut output = String::with_capacity(source.len());
    let mut index = 0usize;
    let mut in_expression = false;
    let mut comment = false;
    let mut quote: Option<char> = None;

    while index < chars.len() {
        if !in_expression {
            if chars[index] == '{' && chars.get(index + 1) == Some(&'{') {
                in_expression = true;
                comment = chars.get(index + 2) == Some(&'!');
                output.push('{');
                output.push('{');
                index += 2;
                continue;
            }
            output.push(chars[index]);
            index += 1;
            continue;
        }

        if let Some(active_quote) = quote {
            if chars[index] == '\\' {
                output.push(chars[index]);
                if let Some(next) = chars.get(index + 1) {
                    output.push(*next);
                    index += 2;
                } else {
                    index += 1;
                }
                continue;
            }
            if chars[index] == active_quote {
                quote = None;
            }
            output.push(chars[index]);
            index += 1;
            continue;
        }

        if chars[index] == '\'' || chars[index] == '"' {
            quote = Some(chars[index]);
            output.push(chars[index]);
            index += 1;
            continue;
        }

        if chars[index] == '}' && chars.get(index + 1) == Some(&'}') {
            in_expression = false;
            comment = false;
            output.push('}');
            output.push('}');
            index += 2;
            continue;
        }

        if !comment
            && starts_with_request(&chars, index)
            && let Some((replacement, end)) = rewrite_request_path(&chars, index)
        {
            output.push_str(&replacement);
            index = end;
            continue;
        }

        output.push(chars[index]);
        index += 1;
    }

    output
}

fn starts_with_request(chars: &[char], index: usize) -> bool {
    const REQUEST: [char; 7] = ['r', 'e', 'q', 'u', 'e', 's', 't'];
    chars.get(index..index + REQUEST.len()) == Some(REQUEST.as_slice())
        && chars.get(index + REQUEST.len()) == Some(&'.')
}

#[derive(Clone, Debug)]
struct PathSegment {
    name: String,
    bracket: bool,
    index: bool,
}

fn rewrite_request_path(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut index = start + "request".len();
    let mut segments: Vec<PathSegment> = Vec::new();

    while index < chars.len() {
        match chars[index] {
            '.' => {
                index += 1;
                if chars.get(index) == Some(&'[') {
                    let (content, end) = parse_bracket(chars, index)?;
                    let (name, is_index) = bracket_segment(&content);
                    segments.push(PathSegment {
                        name,
                        bracket: true,
                        index: is_index,
                    });
                    index = end;
                } else {
                    let (name, end) = parse_name(chars, index);
                    if name.is_empty() {
                        break;
                    }
                    let is_index = is_index_name(&name);
                    segments.push(PathSegment {
                        name,
                        bracket: false,
                        index: is_index,
                    });
                    index = end;
                }
            }
            '[' => {
                let (content, end) = parse_bracket(chars, index)?;
                let (name, is_index) = bracket_segment(&content);
                segments.push(PathSegment {
                    name,
                    bracket: true,
                    index: is_index,
                });
                index = end;
            }
            _ => break,
        }
    }

    if segments.is_empty() {
        return None;
    }

    let category = segments[0].name.as_str();
    let list_like = matches!(
        category,
        "headers" | "cookies" | "query" | "formParams" | "pathParams"
    );
    let is_path = category == "path" || category == "pathSegments";

    let terminal_index = segments.last().and_then(|last| {
        (last.index || (list_like && is_index_name(&last.name))).then_some(last.name.as_str())
    });

    let mut base_segments: Vec<PathSegment> = if terminal_index.is_some() {
        segments[..segments.len() - 1].to_vec()
    } else {
        segments.clone()
    };

    if is_path {
        if terminal_index.is_some() {
            let value = normalize_index(terminal_index?);
            return Some((format!("(wmIndex request.pathSegments {value})"), index));
        }
        return None;
    }

    if !list_like {
        return None;
    }

    if category == "headers" {
        for segment in base_segments.iter_mut().skip(1) {
            segment.name = segment.name.to_ascii_lowercase();
        }
    }

    let base = render_path(&base_segments);
    match terminal_index {
        Some(value) => {
            let value = normalize_index(value);
            Some((format!("(wmIndex {base} {value})"), index))
        }
        None => {
            if base_segments.len() > 1 {
                Some((base, index))
            } else {
                None
            }
        }
    }
}

fn render_path(segments: &[PathSegment]) -> String {
    let mut output = String::from("request");
    for segment in segments {
        if segment.bracket {
            output.push_str(".[");
            output.push_str(&segment.name);
            output.push(']');
        } else {
            output.push('.');
            output.push_str(&segment.name);
        }
    }
    output
}

fn parse_name(chars: &[char], start: usize) -> (String, usize) {
    let mut index = start;
    while index < chars.len() {
        let character = chars[index];
        if character.is_whitespace()
            || matches!(
                character,
                '.' | '[' | ']' | '}' | ')' | '\'' | '"' | '~' | '|' | ','
            )
        {
            break;
        }
        index += 1;
    }
    (chars[start..index].iter().collect(), index)
}

fn parse_bracket(chars: &[char], start: usize) -> Option<(String, usize)> {
    if chars.get(start) != Some(&'[') {
        return None;
    }
    let mut index = start + 1;
    let mut content = String::new();
    while index < chars.len() {
        if chars[index] == ']' {
            return Some((content, index + 1));
        }
        content.push(chars[index]);
        index += 1;
    }
    None
}

fn bracket_segment(content: &str) -> (String, bool) {
    let trimmed = content.trim();
    if (trimmed.starts_with('\'') && trimmed.ends_with('\''))
        || (trimmed.starts_with('"') && trimmed.ends_with('"'))
    {
        return (trimmed[1..trimmed.len() - 1].to_owned(), false);
    }
    let is_index = trimmed
        .strip_prefix('-')
        .unwrap_or(trimmed)
        .chars()
        .all(|character| character.is_ascii_digit());
    (trimmed.to_owned(), is_index && !trimmed.is_empty())
}

fn is_index_name(name: &str) -> bool {
    if name == "first" || name == "last" {
        return true;
    }
    let digits = name.strip_prefix('-').unwrap_or(name);
    !digits.is_empty() && digits.chars().all(|character| character.is_ascii_digit())
}

fn normalize_index(value: &str) -> String {
    match value {
        "first" => "0".to_owned(),
        "last" => "-1".to_owned(),
        other => other.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::preprocess_template;

    #[test]
    fn rewrites_path_and_list_or_single_accesses() {
        assert_eq!(
            preprocess_template("{{request.path.[0]}}"),
            "{{(wmIndex request.pathSegments 0)}}"
        );
        assert_eq!(
            preprocess_template("{{request.pathSegments}}"),
            "{{request.pathSegments}}"
        );
        assert_eq!(
            preprocess_template("{{request.headers.X-Thing.[0]}}"),
            "{{(wmIndex request.headers.x-thing 0)}}"
        );
        assert_eq!(
            preprocess_template("{{request.query.things.first}}"),
            "{{(wmIndex request.query.things 0)}}"
        );
        assert_eq!(
            preprocess_template("{{request.query.things.[-2]}}"),
            "{{(wmIndex request.query.things -2)}}"
        );
        assert_eq!(
            preprocess_template("{{request.headers.[Case-KEY]}}"),
            "{{request.headers.[case-key]}}"
        );
        assert_eq!(
            preprocess_template("{{request.cookies.multi.[1]}}"),
            "{{(wmIndex request.cookies.multi 1)}}"
        );
        assert_eq!(
            preprocess_template("literal request.path.[0]"),
            "literal request.path.[0]"
        );
        assert_eq!(
            preprocess_template("{{trim 'request.path.[0]'}}"),
            "{{trim 'request.path.[0]'}}"
        );
    }
}
