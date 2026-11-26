// SPDX-License-Identifier: Apache-2.0

//! Response definition transformation before rendering/proxying.

use std::{
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use rm_core::{Entity, Headers, Request, ResponseDefinition};

use crate::{
    cache::TemplateCacheKey,
    engine::TemplateEngine,
    error::{TemplateError, TemplateResult},
    model::TemplateModel,
    options::{ResponseTemplateOptions, TemplatingMode},
};

/// Name of the Rmock transformer that enables local templating.
pub const RESPONSE_TEMPLATE_TRANSFORMER: &str = "response-template";

/// Applies response templating to a `ResponseDefinition`.
pub struct ResponseTemplateTransformer {
    engine: Arc<TemplateEngine>,
    mode: TemplatingMode,
    files_root: PathBuf,
}

impl std::fmt::Debug for ResponseTemplateTransformer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResponseTemplateTransformer")
            .field("mode", &self.mode)
            .field("files_root", &self.files_root)
            .finish_non_exhaustive()
    }
}

impl ResponseTemplateTransformer {
    /// Creates a transformer.
    pub fn new(options: ResponseTemplateOptions) -> TemplateResult<Self> {
        let engine = TemplateEngine::new(options.engine)?;
        Ok(Self {
            engine: Arc::new(engine),
            mode: options.mode,
            files_root: options.files_root,
        })
    }

    /// Creates a transformer from an existing engine.
    pub fn with_engine(
        engine: Arc<TemplateEngine>,
        mode: TemplatingMode,
        files_root: impl Into<PathBuf>,
    ) -> Self {
        Self {
            engine,
            mode,
            files_root: files_root.into(),
        }
    }

    /// Returns the templating mode.
    pub fn mode(&self) -> TemplatingMode {
        self.mode
    }

    /// Returns the underlying engine.
    pub fn engine(&self) -> &Arc<TemplateEngine> {
        &self.engine
    }

    /// Returns true when templating applies to the definition.
    pub fn applies_to(&self, definition: &ResponseDefinition) -> bool {
        self.mode.applies_to(&definition.transformers)
    }

    /// Invalidates the compiled template cache.
    pub fn invalidate_cache(&self) {
        self.engine.invalidate_cache();
    }

    /// Returns the current cache size.
    pub fn cache_size(&self) -> usize {
        self.engine.cache_size()
    }

    /// Transforms a response definition using the request model.
    pub fn transform(
        &self,
        definition: &ResponseDefinition,
        request: &Request,
    ) -> TemplateResult<ResponseDefinition> {
        if !self.applies_to(definition) {
            return Ok(definition.clone());
        }
        let model = self.engine.build_model(request, definition)?;
        self.transform_with_model(definition, &model)
    }

    /// Transforms a response definition using an explicit model.
    pub fn transform_with_model(
        &self,
        definition: &ResponseDefinition,
        model: &TemplateModel,
    ) -> TemplateResult<ResponseDefinition> {
        let mut transformed = definition.clone();
        let signature = serde_json::to_string(&definition.to_json()).unwrap_or_default();

        transformed.body = self.render_body(definition, &signature, model)?;
        transformed.headers = self.render_headers(&definition.headers, &signature, model)?;
        transformed.additional_proxy_request_headers = self.render_headers(
            &definition.additional_proxy_request_headers,
            &signature,
            model,
        )?;
        if let Some(proxy_base_url) = &definition.proxy_base_url {
            transformed.proxy_base_url = Some(self.render_cached(
                proxy_base_url,
                &TemplateCacheKey::proxy_url(&signature, proxy_base_url),
                model,
            )?);
        }

        Ok(transformed)
    }

    fn render_body(
        &self,
        definition: &ResponseDefinition,
        signature: &str,
        model: &TemplateModel,
    ) -> TemplateResult<Entity> {
        match &definition.body {
            Entity::Empty | Entity::Binary(_) | Entity::BlobRef(_) => Ok(definition.body.clone()),
            Entity::Text { .. } => {
                let Some(source) = definition.body.as_text() else {
                    return Ok(definition.body.clone());
                };
                if !contains_template(source) {
                    return Ok(definition.body.clone());
                }
                let rendered = self.render_cached(
                    source,
                    &TemplateCacheKey::inline_body(signature, source),
                    model,
                )?;
                Ok(Entity::text_with_format(
                    rendered,
                    rm_core::BodyFormat::Json,
                ))
            }
            Entity::Json(value) => {
                let source = serde_json::to_string(value).unwrap_or_default();
                if !contains_template(&source) {
                    return Ok(definition.body.clone());
                }
                let rendered = self.render_cached(
                    &source,
                    &TemplateCacheKey::inline_body(signature, &source),
                    model,
                )?;
                Ok(Entity::text_with_format(
                    rendered,
                    rm_core::BodyFormat::Json,
                ))
            }
            Entity::File(path) => {
                let path_source = path.to_string_lossy().into_owned();
                let interpolated_path = self.render_uncached(&path_source, model)?;
                let disable_body_file_templating = definition
                    .transformer_parameters
                    .get("disableBodyFileTemplating")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if disable_body_file_templating {
                    return Ok(Entity::file(interpolated_path));
                }
                let rendered_path = PathBuf::from(&interpolated_path);
                match read_body_file(&self.files_root, &rendered_path) {
                    Ok(bytes) => match String::from_utf8(bytes) {
                        Ok(source) => {
                            if !contains_template(&source) {
                                return Ok(Entity::file(interpolated_path));
                            }
                            let rendered = self.render_cached(
                                &source,
                                &TemplateCacheKey::file_body(
                                    signature,
                                    &interpolated_path,
                                    &source,
                                ),
                                model,
                            )?;
                            Ok(Entity::text_with_format(
                                rendered,
                                rm_core::BodyFormat::Json,
                            ))
                        }
                        Err(_) => Ok(Entity::file(interpolated_path)),
                    },
                    Err(_) => Ok(Entity::file(interpolated_path)),
                }
            }
        }
    }

    fn render_headers(
        &self,
        headers: &Headers,
        signature: &str,
        model: &TemplateModel,
    ) -> TemplateResult<Headers> {
        let mut rendered = Headers::new();
        for header in headers.iter() {
            for (index, value) in header.values().iter().enumerate() {
                let value = self.render_cached(
                    value,
                    &TemplateCacheKey::header(signature, header.name(), index, value),
                    model,
                )?;
                if value.contains('\r') || value.contains('\n') {
                    return Err(TemplateError::InvalidHeader {
                        name: header.name().to_owned(),
                    });
                }
                rendered.append(header.name(), value);
            }
        }
        Ok(rendered)
    }

    fn render_cached(
        &self,
        source: &str,
        key: &TemplateCacheKey,
        model: &TemplateModel,
    ) -> TemplateResult<String> {
        if !contains_template(source) {
            return Ok(source.to_owned());
        }
        self.engine.render(source, key, model)
    }

    fn render_uncached(&self, source: &str, model: &TemplateModel) -> TemplateResult<String> {
        if !contains_template(source) {
            return Ok(source.to_owned());
        }
        self.engine.render_uncached(source, model)
    }
}

fn contains_template(source: &str) -> bool {
    source.contains("{{")
}

fn read_body_file(files_root: &Path, path: &Path) -> Result<Vec<u8>, String> {
    if path.is_absolute()
        || path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(format!("invalid body file path: {}", path.display()));
    }
    let root = files_root.canonicalize().map_err(|error| {
        format!(
            "could not resolve files root {}: {error}",
            files_root.display()
        )
    })?;
    let resolved = root
        .join(path)
        .canonicalize()
        .map_err(|error| format!("could not read body file {}: {error}", path.display()))?;
    if !resolved.starts_with(&root) {
        return Err(format!(
            "body file escapes the files root: {}",
            path.display()
        ));
    }
    std::fs::read(&resolved)
        .map_err(|error| format!("could not read body file {}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rm_core::{
        Request, RequestMethod,
        ports::{FixedClock, SeededRng},
        url::PathAndQuery,
    };
    use serde_json::json;

    use crate::{
        ResponseTemplateTransformer,
        options::{ResponseTemplateOptions, TemplateOptions, TemplatingMode},
    };

    fn transformer(mode: TemplatingMode) -> ResponseTemplateTransformer {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(
            dir.path().join("greet-Ram.txt"),
            "Hello {{request.query.name}}",
        )
        .expect("write");
        let files_root = dir.keep();
        let options = TemplateOptions {
            clock: Arc::new(FixedClock::from_millis(0)),
            rng: Arc::new(SeededRng::new(1)),
            ..TemplateOptions::default()
        };
        ResponseTemplateTransformer::new(ResponseTemplateOptions {
            mode,
            files_root,
            engine: options,
        })
        .expect("transformer")
    }

    fn request(path: &str) -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        )
    }

    #[test]
    fn templates_body_headers_and_proxy_url() {
        let transformer = transformer(TemplatingMode::Global);
        let definition = rm_core::ResponseDefinition::from_json(&json!({
            "body": "Hello {{request.query.name}}",
            "headers": { "X-Name": "{{request.query.name}}" },
            "proxyBaseUrl": "{{request.query.base}}",
            "additionalProxyRequestHeaders": { "X-Url": "{{{request.url}}}" }
        }))
        .expect("definition");
        let transformed = transformer
            .transform(
                &definition,
                &request("/hello?name=Ram&base=http://localhost:8000"),
            )
            .expect("transform");
        assert_eq!(transformed.body.as_text(), Some("Hello Ram"));
        assert_eq!(transformed.headers.get_first("X-Name"), Some("Ram"));
        assert_eq!(
            transformed.proxy_base_url.as_deref(),
            Some("http://localhost:8000")
        );
        assert_eq!(
            transformed
                .additional_proxy_request_headers
                .get_first("X-Url"),
            Some("/hello?name=Ram&base=http://localhost:8000")
        );
    }

    #[test]
    fn templates_body_file_path_and_content() {
        let transformer = transformer(TemplatingMode::Global);
        let definition = rm_core::ResponseDefinition::from_json(&json!({
            "bodyFileName": "greet-{{request.query.name}}.txt"
        }))
        .expect("definition");
        let transformed = transformer
            .transform(&definition, &request("/hello?name=Ram"))
            .expect("transform");

        assert_eq!(transformed.body.as_text(), Some("Hello Ram"));
    }

    #[test]
    fn does_not_template_status_message_or_browser_proxy_url() {
        let transformer = transformer(TemplatingMode::Global);
        let definition = rm_core::ResponseDefinition::from_json(&json!({
            "body": "ok",
            "statusMessage": "{{request.query.name}}",
            "browserProxyUrl": "http://example.com/static"
        }))
        .expect("definition");
        let transformed = transformer
            .transform(&definition, &request("/?name=Ram"))
            .expect("transform");
        assert_eq!(
            transformed.status_message.as_deref(),
            Some("{{request.query.name}}")
        );
        assert_eq!(
            transformed
                .browser_proxy_url
                .as_ref()
                .map(ToString::to_string),
            Some("http://example.com/static".to_owned())
        );
    }

    #[test]
    fn rejects_crlf_headers() {
        let transformer = transformer(TemplatingMode::Global);
        let definition = rm_core::ResponseDefinition::from_json(&json!({
            "body": "ok",
            "headers": { "X-Test": "{{request.query.value}}" }
        }))
        .expect("definition");
        let error = transformer
            .transform(&definition, &request("/?value=ok%0d%0aInjected:%20yes"))
            .expect_err("crlf");
        assert!(matches!(error, crate::TemplateError::InvalidHeader { .. }));
    }
}
