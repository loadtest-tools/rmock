// SPDX-License-Identifier: Apache-2.0

use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use flate2::{Compression, write::GzEncoder};
use rm_core::{
    DelayDistribution, Entity, GlobalSettings, GlobalSettingsStore, Response, ResponseDefinition,
    ports::{Rng, SystemRng},
};
use uuid::Uuid;

/// Stub identity used for debug headers.
#[derive(Clone, Debug)]
pub struct StubDebugInfo {
    /// Stub ID.
    pub id: Uuid,
    /// Optional stub name.
    pub name: Option<String>,
}

/// Options for response rendering.
#[derive(Clone)]
pub struct ResponseRenderOptions {
    /// Directory containing `__files`.
    pub files_root: PathBuf,
    /// Disable gzip response compression.
    pub disable_gzip: bool,
    /// Add CORS headers to stub responses.
    pub enable_stub_cors: bool,
    /// Global settings, including global delays. Used as the initial value
    /// when `settings` is not supplied.
    pub global_settings: GlobalSettings,
    /// Shared settings store read on every render so admin updates apply to
    /// subsequent responses.
    pub settings: Option<Arc<GlobalSettingsStore>>,
    /// Random source for delay distributions.
    pub rng: Arc<dyn Rng>,
}

impl Default for ResponseRenderOptions {
    fn default() -> Self {
        Self {
            files_root: PathBuf::from("__files"),
            disable_gzip: false,
            enable_stub_cors: false,
            global_settings: GlobalSettings::default(),
            settings: None,
            rng: Arc::new(SystemRng::new()),
        }
    }
}

/// Renders response definitions into transport-independent responses.
#[derive(Clone)]
pub struct ResponseRenderer {
    options: ResponseRenderOptions,
    settings: Arc<GlobalSettingsStore>,
}

impl ResponseRenderer {
    /// Creates a renderer.
    pub fn new(options: ResponseRenderOptions) -> Self {
        let settings = options
            .settings
            .clone()
            .unwrap_or_else(|| Arc::new(GlobalSettingsStore::new(options.global_settings.clone())));
        Self { options, settings }
    }

    /// Returns the renderer options.
    pub fn options(&self) -> &ResponseRenderOptions {
        &self.options
    }

    /// Returns the shared global settings store.
    pub fn settings(&self) -> &Arc<GlobalSettingsStore> {
        &self.settings
    }

    /// Renders a stub response.
    pub fn render(
        &self,
        definition: &ResponseDefinition,
        stub: Option<&StubDebugInfo>,
    ) -> Response {
        let mut response = Response::new(definition.status);
        response.status_message = definition.status_message.clone();
        response.headers = definition.headers.clone();
        response.was_configured = definition.was_configured;
        response.fault = definition.fault;
        response.chunked_dribble = definition.chunked_dribble_delay.clone();

        response.body = match &definition.body {
            Entity::File(path) => match read_body_file(&self.options.files_root, path) {
                Ok(bytes) => Entity::binary(bytes),
                Err(message) => return internal_error(message),
            },
            Entity::BlobRef(_) => return internal_error("blob body references are not resolved"),
            Entity::Empty | Entity::Text { .. } | Entity::Json(_) | Entity::Binary(_) => {
                definition.body.clone()
            }
        };

        if response.body.format() == Some(rm_core::BodyFormat::Json)
            && !response.headers.contains("content-type")
        {
            response.headers.insert("Content-Type", "application/json");
        }

        if matches!(response.status, 204 | 304) {
            response.body = Entity::empty();
            response.headers.remove("Content-Length");
            response.headers.remove("Transfer-Encoding");
        }

        if let Some(stub) = stub {
            response
                .headers
                .insert("Matched-Stub-Id", stub.id.to_string());
            if let Some(name) = &stub.name {
                response
                    .headers
                    .insert("Matched-Stub-Name", sanitize_header_value(name));
            }
        }

        if self.options.enable_stub_cors {
            add_cors_headers(&mut response);
        }

        let gzip_requested = response
            .headers
            .get_first("content-encoding")
            .is_some_and(|value| value.to_ascii_lowercase().contains("gzip"));
        if gzip_requested && let Some(bytes) = compressible_body_bytes(&response.body) {
            if self.options.disable_gzip {
                response.headers.remove("Content-Encoding");
            } else {
                response.body = Entity::binary(gzip(&bytes));
                response.headers.remove("Content-Length");
            }
        }

        response.initial_delay_ms = self.delay_for(definition);
        response
    }

    /// Renders the basic not-matched response.
    pub fn render_not_matched(&self, message: &str) -> Response {
        Response::not_found()
            .with_header("Content-Type", "text/plain")
            .with_body(Entity::text(message))
    }

    fn delay_for(&self, definition: &ResponseDefinition) -> u64 {
        resolve_delay(definition, &self.settings.get(), self.options.rng.as_ref())
    }
}

/// Resolves the delay for a response definition.
///
/// Local delays take precedence over global settings, matching Java Rmock.
pub fn resolve_delay(
    definition: &ResponseDefinition,
    settings: &GlobalSettings,
    rng: &dyn Rng,
) -> u64 {
    if let Some(delay) = definition.fixed_delay_milliseconds {
        return u64::from(delay);
    }
    if let Some(distribution) = &definition.delay_distribution {
        return sample_distribution(distribution, rng);
    }
    if let Some(delay) = settings.fixed_delay {
        return u64::from(delay);
    }
    if let Some(distribution) = &settings.delay_distribution {
        return sample_distribution(distribution, rng);
    }
    0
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

fn internal_error(message: impl Into<String>) -> Response {
    Response::new(500)
        .with_header("Content-Type", "text/plain")
        .with_body(Entity::text(message.into()))
}

fn sanitize_header_value(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_ascii_graphic() || character == ' ' {
                character
            } else {
                '_'
            }
        })
        .collect()
}

fn add_cors_headers(response: &mut Response) {
    if !response.headers.contains("Access-Control-Allow-Origin") {
        response.headers.insert("Access-Control-Allow-Origin", "*");
    }
    if !response.headers.contains("Access-Control-Allow-Methods") {
        response.headers.insert(
            "Access-Control-Allow-Methods",
            "GET, POST, PUT, DELETE, PATCH, OPTIONS, HEAD",
        );
    }
    if !response.headers.contains("Access-Control-Allow-Headers") {
        response.headers.insert("Access-Control-Allow-Headers", "*");
    }
}

fn compressible_body_bytes(entity: &Entity) -> Option<Vec<u8>> {
    match entity {
        Entity::Text { data, .. } => Some(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value).ok(),
        Entity::Empty | Entity::Binary(_) | Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    if encoder.write_all(bytes).is_err() {
        return bytes.to_vec();
    }
    encoder.finish().unwrap_or_else(|_| bytes.to_vec())
}

fn sample_distribution(distribution: &DelayDistribution, rng: &dyn Rng) -> u64 {
    match distribution {
        DelayDistribution::Fixed { milliseconds } => u64::from(*milliseconds),
        DelayDistribution::Uniform { lower, upper } => {
            let low = u64::from(*lower);
            let high = u64::from(*upper).max(low);
            rng.gen_range(low, high.saturating_add(1))
        }
        DelayDistribution::LogNormal {
            median,
            sigma,
            max_value,
        } => {
            if let Some(max_value) = max_value
                && *max_value < f64::from(*median)
            {
                tracing::warn!(
                    median,
                    max_value,
                    "lognormal delay maxValue is below median; using zero delay"
                );
                return 0;
            }

            let u1 = rng.next_f64().max(f64::MIN_POSITIVE);
            let u2 = rng.next_f64();
            let z = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
            let mut value = f64::from(*median) * (sigma * z).exp();
            if let Some(max_value) = max_value {
                value = value.min(*max_value);
            }
            value.max(0.0).round() as u64
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rm_core::{DelayDistribution, Fault, GlobalSettings, ResponseDefinition, ports::SeededRng};
    use serde_json::json;

    use super::{ResponseRenderOptions, ResponseRenderer, StubDebugInfo};

    fn renderer() -> ResponseRenderer {
        ResponseRenderer::new(ResponseRenderOptions {
            rng: Arc::new(SeededRng::new(1)),
            ..ResponseRenderOptions::default()
        })
    }

    #[test]
    fn renders_body_sources() {
        let renderer = renderer();
        let text = ResponseDefinition::from_json(&json!({
            "status": 201,
            "body": "hello",
            "headers": { "X-Test": "one" }
        }))
        .expect("text");
        let response = renderer.render(&text, None);
        assert_eq!(response.status, 201);
        assert_eq!(response.body.as_text(), Some("hello"));
        assert_eq!(response.headers.get_first("X-Test"), Some("one"));

        let json_response = renderer.render(
            &ResponseDefinition::from_json(&json!({ "jsonBody": { "a": 1 } })).expect("json"),
            None,
        );
        assert_eq!(
            json_response.headers.get_first("content-type"),
            Some("application/json")
        );
    }

    #[test]
    fn renders_file_body_and_missing_file_error() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("body.txt"), "file body").expect("write");
        let renderer = ResponseRenderer::new(ResponseRenderOptions {
            files_root: dir.path().to_owned(),
            ..ResponseRenderOptions::default()
        });

        let response = renderer.render(
            &ResponseDefinition::from_json(&json!({ "bodyFileName": "body.txt" })).expect("file"),
            None,
        );
        assert_eq!(response.body.as_bytes(), Some(b"file body".as_slice()));

        let missing = renderer.render(
            &ResponseDefinition::from_json(&json!({ "bodyFileName": "../secret" })).expect("file"),
            None,
        );
        assert_eq!(missing.status, 500);
    }

    #[test]
    fn adds_debug_and_cors_headers() {
        let renderer = ResponseRenderer::new(ResponseRenderOptions {
            enable_stub_cors: true,
            ..ResponseRenderOptions::default()
        });
        let definition = ResponseDefinition::default();
        let response = renderer.render(
            &definition,
            Some(&StubDebugInfo {
                id: uuid::Uuid::nil(),
                name: Some("my stub".to_owned()),
            }),
        );
        assert_eq!(
            response.headers.get_first("Matched-Stub-Id"),
            Some("00000000-0000-0000-0000-000000000000")
        );
        assert_eq!(
            response.headers.get_first("Matched-Stub-Name"),
            Some("my stub")
        );
        assert_eq!(
            response.headers.get_first("Access-Control-Allow-Origin"),
            Some("*")
        );
    }

    #[test]
    fn applies_fixed_and_global_delays() {
        let renderer = ResponseRenderer::new(ResponseRenderOptions {
            global_settings: GlobalSettings {
                fixed_delay: Some(25),
                ..GlobalSettings::default()
            },
            ..ResponseRenderOptions::default()
        });
        assert_eq!(
            renderer
                .render(
                    &ResponseDefinition::from_json(&json!({ "fixedDelayMilliseconds": 10 }))
                        .expect("definition"),
                    None
                )
                .initial_delay_ms,
            10
        );
        assert_eq!(
            renderer
                .render(&ResponseDefinition::default(), None)
                .initial_delay_ms,
            25
        );
    }

    #[test]
    fn samples_fixed_distributions() {
        let renderer = ResponseRenderer::new(ResponseRenderOptions {
            rng: Arc::new(SeededRng::new(2)),
            ..ResponseRenderOptions::default()
        });
        let definition = ResponseDefinition::from_json(&json!({
            "delayDistribution": { "type": "fixed", "milliseconds": 42 }
        }))
        .expect("definition");
        assert_eq!(renderer.render(&definition, None).initial_delay_ms, 42);
    }

    #[test]
    fn applies_fault_and_chunked_options() {
        let renderer = renderer();
        let definition = ResponseDefinition::from_json(&json!({
            "fault": "EMPTY_RESPONSE",
            "chunkedDribbleDelay": { "numberOfChunks": 3, "totalDuration": 30 }
        }))
        .expect("definition");
        let response = renderer.render(&definition, None);
        assert_eq!(response.fault, Some(Fault::EmptyResponse));
        assert_eq!(
            response
                .chunked_dribble
                .as_ref()
                .map(|delay| delay.number_of_chunks),
            Some(3)
        );
    }

    #[test]
    fn gzips_body_when_requested() {
        let renderer = renderer();
        let definition = ResponseDefinition::from_json(&json!({
            "body": "hello",
            "headers": { "Content-Encoding": "gzip" }
        }))
        .expect("definition");
        let response = renderer.render(&definition, None);
        assert!(response.body.is_binary());
        assert_eq!(response.body.as_bytes().expect("bytes")[..2], [0x1f, 0x8b]);
    }

    #[test]
    fn gzip_can_be_disabled() {
        let renderer = ResponseRenderer::new(ResponseRenderOptions {
            disable_gzip: true,
            ..ResponseRenderOptions::default()
        });
        let definition = ResponseDefinition::from_json(&json!({
            "body": "hello",
            "headers": { "Content-Encoding": "gzip" }
        }))
        .expect("definition");
        assert_eq!(
            renderer.render(&definition, None).body.as_text(),
            Some("hello")
        );
    }

    #[test]
    fn clears_body_for_204() {
        let renderer = renderer();
        let definition = ResponseDefinition::from_json(&json!({
            "status": 204,
            "body": "ignored"
        }))
        .expect("definition");
        assert!(renderer.render(&definition, None).body.is_empty());
    }

    #[test]
    fn distribution_sampling_is_bounded() {
        let rng = SeededRng::new(3);
        for _ in 0..100 {
            let value = super::sample_distribution(
                &DelayDistribution::Uniform { lower: 5, upper: 9 },
                &rng,
            );
            assert!((5..=9).contains(&value));
        }
    }

    #[test]
    fn not_matched_is_plain_text_404() {
        let response = renderer().render_not_matched("no match");
        assert_eq!(response.status, 404);
        assert_eq!(response.body.as_text(), Some("no match"));
    }
}
