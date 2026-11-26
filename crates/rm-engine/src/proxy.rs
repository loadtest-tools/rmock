// SPDX-License-Identifier: Apache-2.0

//! Reverse and forward proxy response rendering.

use std::sync::Arc;

use rm_core::{
    Entity, GlobalSettings, GlobalSettingsStore, Headers, Request, Response, ResponseDefinition,
    UpstreamErrorKind,
    ports::{HttpClient, Rng},
    url::{AbsoluteUrl, Path},
};

use crate::response::resolve_delay;

const FORBIDDEN_RESPONSE_HEADERS: [&str; 2] = ["transfer-encoding", "connection"];

/// Options controlling proxy rendering.
#[derive(Clone)]
pub struct ProxyRenderOptions {
    /// Preserve the original `Host` header.
    pub preserve_host_header: bool,
    /// Fixed `Host` header value.
    pub proxy_host_header: Option<String>,
    /// Accept-Encoding values forwarded upstream.
    pub supported_encodings: Option<Vec<String>>,
    /// Enable CORS header handling for stub responses.
    pub enable_stub_cors: bool,
    /// Enable browser proxy pass-through.
    pub browser_proxying_enabled: bool,
    /// Shared global settings.
    pub settings: Option<Arc<GlobalSettingsStore>>,
    /// Initial global settings used when no shared store is supplied.
    pub global_settings: GlobalSettings,
    /// Random source for delay distributions.
    pub rng: Arc<dyn Rng>,
}

impl Default for ProxyRenderOptions {
    fn default() -> Self {
        Self {
            preserve_host_header: false,
            proxy_host_header: None,
            supported_encodings: None,
            enable_stub_cors: false,
            browser_proxying_enabled: false,
            settings: None,
            global_settings: GlobalSettings::default(),
            rng: Arc::new(rm_core::ports::SystemRng::new()),
        }
    }
}

/// Renders proxied responses by calling an upstream HTTP client.
#[derive(Clone)]
pub struct ProxyResponseRenderer {
    reverse_client: Arc<dyn HttpClient>,
    forward_client: Arc<dyn HttpClient>,
    options: ProxyRenderOptions,
    settings: Arc<GlobalSettingsStore>,
}

impl ProxyResponseRenderer {
    /// Creates a proxy response renderer.
    pub fn new(
        reverse_client: Arc<dyn HttpClient>,
        forward_client: Arc<dyn HttpClient>,
        options: ProxyRenderOptions,
    ) -> Self {
        let settings = options
            .settings
            .clone()
            .unwrap_or_else(|| Arc::new(GlobalSettingsStore::new(options.global_settings.clone())));
        Self {
            reverse_client,
            forward_client,
            options,
            settings,
        }
    }

    /// Returns the renderer options.
    pub fn options(&self) -> &ProxyRenderOptions {
        &self.options
    }

    /// Returns the shared settings store.
    pub fn settings(&self) -> &Arc<GlobalSettingsStore> {
        &self.settings
    }

    /// Returns true when browser proxying is enabled.
    pub fn browser_proxying_enabled(&self) -> bool {
        self.options.browser_proxying_enabled
    }

    /// Renders a proxied response for the given definition and request.
    pub async fn render(
        &self,
        definition: &ResponseDefinition,
        original_request: &Request,
    ) -> Response {
        let Some(proxy_url) = self.proxy_url(definition, original_request) else {
            return proxy_text_error(
                500,
                format!(
                    "The target proxy address `{}` is not an absolute URL.",
                    definition.proxy_base_url.as_deref().unwrap_or_default()
                ),
            );
        };

        let request =
            build_upstream_request(definition, original_request, &proxy_url, &self.options);
        let client = if original_request.browser_proxy_request {
            &self.forward_client
        } else {
            &self.reverse_client
        };

        match client.execute(request).await {
            Ok(mut upstream) => {
                let headers = merge_response_headers(
                    &upstream.headers,
                    &definition.headers,
                    self.options.enable_stub_cors,
                );
                upstream.headers = headers;
                upstream.initial_delay_ms =
                    resolve_delay(definition, &self.settings.get(), self.options.rng.as_ref());
                upstream.chunked_dribble = definition.chunked_dribble_delay.clone();
                upstream.from_proxy = true;
                upstream
            }
            Err(error) => {
                let rm_core::ports::HttpError::Upstream(upstream) = error;
                tracing::warn!(
                    target = %rm_core::logging::redact_url_credentials(proxy_url.as_str()),
                    kind = ?upstream.kind,
                    %upstream.message,
                    "proxy request failed"
                );
                match upstream.kind {
                    UpstreamErrorKind::Prohibited => proxy_text_error(
                        500,
                        "The target proxy address is denied in Rmock's configuration.".to_owned(),
                    ),
                    UpstreamErrorKind::Tls => proxy_text_error(
                        500,
                        format!(
                            "SSL failure trying to make a proxied request from Rmock to {proxy_url}\r\n{}",
                            upstream.message
                        ),
                    ),
                    UpstreamErrorKind::Network | UpstreamErrorKind::Timeout => proxy_text_error(
                        500,
                        format!(
                            "Network failure trying to make a proxied request from Rmock to {proxy_url}\r\n{}",
                            upstream.message
                        ),
                    ),
                }
            }
        }
    }

    /// Proxies an unmatched browser request to its absolute request URL.
    pub async fn render_pass_through(&self, request: &Request) -> Option<Response> {
        let absolute = request.absolute_url.clone()?;
        let definition = ResponseDefinition {
            browser_proxy_url: Some(absolute),
            ..ResponseDefinition::default()
        };
        Some(self.render(&definition, request).await)
    }

    fn proxy_url(&self, definition: &ResponseDefinition, request: &Request) -> Option<AbsoluteUrl> {
        if let Some(browser) = &definition.browser_proxy_url {
            return Some(browser.clone());
        }

        let base = AbsoluteUrl::parse(definition.proxy_base_url.as_deref()?).ok()?;
        let prefix = match &definition.proxy_url_prefix_to_remove {
            Some(prefix) => Path::parse(prefix.clone()).ok()?,
            None => Path::empty(),
        };
        let remaining = request.path().remove_prefix(&prefix);
        let full_path = base.path().append(&remaining);
        let authority = authority_for(&base);
        let query = request.query();
        let raw = if query.is_empty() {
            format!("{}://{authority}{}", base.scheme().as_str(), full_path)
        } else {
            format!(
                "{}://{authority}{}?{query}",
                base.scheme().as_str(),
                full_path
            )
        };
        AbsoluteUrl::parse(raw).ok()
    }
}

fn build_upstream_request(
    definition: &ResponseDefinition,
    original: &Request,
    proxy_url: &AbsoluteUrl,
    options: &ProxyRenderOptions,
) -> Request {
    let mut request = Request::new(original.method.clone(), original.path_and_query.clone());
    request.absolute_url = Some(proxy_url.clone());
    request.scheme = proxy_url.scheme().clone();
    request.host = proxy_url.host().clone();
    request.port = proxy_url
        .resolved_port()
        .unwrap_or_else(|| proxy_url.scheme().default_port().unwrap_or(80));
    request.client_ip = original.client_ip;
    request.cookies = original.cookies.clone();
    request.query_params = original.query_params.clone();
    request.form_params = original.form_params.clone();
    request.multiparts = original.multiparts.clone();
    request.protocol = original.protocol.clone();
    request.browser_proxy_request = original.browser_proxy_request;
    request.body = original.body.clone();

    let mut headers = Headers::new();
    let removed: Vec<String> = definition
        .remove_proxy_request_headers
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();

    for header in original.headers.iter() {
        let lower = header.name().to_ascii_lowercase();
        if removed.contains(&lower) {
            continue;
        }
        match lower.as_str() {
            "host" => apply_host_header(&mut headers, definition, header.values(), options),
            "accept-encoding" => apply_accept_encoding(
                &mut headers,
                header.name(),
                header.values(),
                options.supported_encodings.as_ref(),
            ),
            _ => {
                for value in header.values() {
                    headers.append(header.name(), value.clone());
                }
            }
        }
    }

    if !headers.contains("host")
        && !options.preserve_host_header
        && let Some(host_header) = options.proxy_host_header.clone().or_else(|| {
            definition
                .proxy_base_url
                .as_deref()
                .and_then(base_authority)
        })
    {
        headers.insert("Host", host_header);
    }

    for additional in definition.additional_proxy_request_headers.iter() {
        if let Some(value) = additional.first_value() {
            headers.insert(additional.name(), value);
        }
    }

    request.headers = headers;
    request
}

fn apply_host_header(
    headers: &mut Headers,
    definition: &ResponseDefinition,
    values: &[String],
    options: &ProxyRenderOptions,
) {
    if options.preserve_host_header {
        for value in values {
            headers.append("Host", value.clone());
        }
    } else if let Some(host) = &options.proxy_host_header {
        headers.insert("Host", host.clone());
    } else if let Some(base) = definition
        .proxy_base_url
        .as_deref()
        .and_then(base_authority)
    {
        headers.insert("Host", base);
    }
}

fn apply_accept_encoding(
    headers: &mut Headers,
    name: &str,
    values: &[String],
    supported: Option<&Vec<String>>,
) {
    let Some(supported) = supported else {
        for value in values {
            headers.append(name, value.clone());
        }
        return;
    };

    let supported: Vec<String> = supported
        .iter()
        .map(|value| value.trim().to_ascii_lowercase())
        .collect();
    let mut pruned = Vec::new();
    for value in values {
        for token in value.split(',') {
            let token = token.trim();
            if supported
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(token))
            {
                pruned.push(token.to_owned());
            }
        }
    }
    if !pruned.is_empty() {
        headers.insert(name, pruned.join(","));
    }
}

fn merge_response_headers(
    upstream: &Headers,
    definition: &Headers,
    stub_cors_enabled: bool,
) -> Headers {
    let mut headers = Headers::new();
    for header in upstream.iter() {
        let lower = header.name().to_ascii_lowercase();
        if FORBIDDEN_RESPONSE_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        if stub_cors_enabled && lower.starts_with("access-control") {
            continue;
        }
        for value in header.values() {
            headers.append(header.name(), value.clone());
        }
    }

    for header in definition.iter() {
        headers.remove(header.name());
        for value in header.values() {
            headers.append(header.name(), value.clone());
        }
    }
    headers
}

fn authority_for(url: &AbsoluteUrl) -> String {
    match url.port() {
        Some(port) => format!("{}:{}", url.host().normalised(), port.get()),
        None => url.host().normalised().to_owned(),
    }
}

fn base_authority(raw: &str) -> Option<String> {
    AbsoluteUrl::parse(raw).ok().map(|url| authority_for(&url))
}

fn proxy_text_error(status: u16, message: String) -> Response {
    Response::new(status).with_body(Entity::text(message))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use rm_core::{
        Entity, Headers, Request, Response, ResponseDefinition, UpstreamError, UpstreamErrorKind,
        ports::{HttpClient, HttpError},
    };

    use super::{ProxyRenderOptions, ProxyResponseRenderer};

    #[derive(Default)]
    struct RecordingClient {
        requests: Mutex<Vec<Request>>,
        response: Option<Response>,
    }

    #[async_trait]
    impl HttpClient for RecordingClient {
        async fn execute(&self, request: Request) -> Result<Response, HttpError> {
            self.requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request);
            self.response.clone().ok_or_else(|| {
                HttpError::Upstream(UpstreamError::new(UpstreamErrorKind::Network, "boom"))
            })
        }
    }

    fn renderer(client: Arc<RecordingClient>) -> ProxyResponseRenderer {
        ProxyResponseRenderer::new(client.clone(), client, ProxyRenderOptions::default())
    }

    #[tokio::test]
    async fn rewrites_path_and_headers() {
        let client = Arc::new(RecordingClient {
            response: Some(
                Response::new(201)
                    .with_header("X-Upstream", "yes")
                    .with_header("Connection", "keep-alive")
                    .with_body(Entity::text("upstream")),
            ),
            ..RecordingClient::default()
        });
        let renderer = renderer(client.clone());
        let mut original = Request::new(
            rm_core::RequestMethod::post(),
            rm_core::url::PathAndQuery::parse("/api/orders?state=open").expect("path"),
        );
        original.headers.insert("Host", "rmock.local");
        original.headers.insert("X-Custom", "one");
        original.body = Entity::text("body");

        let definition = ResponseDefinition {
            proxy_base_url: Some("http://upstream.test:8081/base".to_owned()),
            proxy_url_prefix_to_remove: Some("/api".to_owned()),
            additional_proxy_request_headers: Headers::from_pairs([("X-Added", "yes")]),
            remove_proxy_request_headers: vec!["x-custom".to_owned()],
            headers: Headers::from_pairs([("X-Upstream", "overridden")]),
            ..ResponseDefinition::default()
        };

        let response = renderer.render(&definition, &original).await;
        assert_eq!(response.status, 201);
        assert_eq!(response.body.as_text(), Some("upstream"));
        assert_eq!(response.headers.get_first("X-Upstream"), Some("overridden"));
        assert!(!response.headers.contains("connection"));

        let requests = client
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let request = requests.first().expect("request");
        let absolute = request.absolute_url.as_ref().expect("absolute url");
        assert_eq!(
            absolute.to_string(),
            "http://upstream.test:8081/base/orders?state=open"
        );
        assert_eq!(
            request.headers.get_first("Host"),
            Some("upstream.test:8081")
        );
        assert!(!request.headers.contains("x-custom"));
        assert_eq!(request.headers.get_first("X-Added"), Some("yes"));
    }

    #[tokio::test]
    async fn returns_java_compatible_errors() {
        let client = Arc::new(RecordingClient::default());
        let renderer = renderer(client);
        let request = Request::new(
            rm_core::RequestMethod::get(),
            rm_core::url::PathAndQuery::parse("/x").expect("path"),
        );

        let invalid = renderer
            .render(
                &ResponseDefinition {
                    proxy_base_url: Some("not a url".to_owned()),
                    ..ResponseDefinition::default()
                },
                &request,
            )
            .await;
        assert_eq!(invalid.status, 500);
        assert_eq!(
            invalid.body.as_text(),
            Some("The target proxy address `not a url` is not an absolute URL.")
        );

        let network = renderer
            .render(
                &ResponseDefinition {
                    proxy_base_url: Some("http://upstream.test".to_owned()),
                    ..ResponseDefinition::default()
                },
                &request,
            )
            .await;
        assert_eq!(network.status, 500);
        assert!(
            network
                .body
                .as_text()
                .is_some_and(|body| body.starts_with("Network failure"))
        );
    }
}
