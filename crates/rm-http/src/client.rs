// SPDX-License-Identifier: Apache-2.0

//! Upstream HTTP client used for proxying and recording.
//!
//! The client keeps a shared connection pool, does not follow redirects,
//! enforces network address rules against the requested host and every
//! resolved IP, and supports trust-all / trusted-host TLS for proxy targets.

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use reqwest::{
    Client, ClientBuilder, Method, Url,
    header::{HeaderName, HeaderValue},
    redirect::Policy,
};
use rm_core::{
    Entity, Headers, NetworkAddressRules, ProxySettings, Request, Response, UpstreamError,
    UpstreamErrorKind,
    ports::{HttpClient as HttpClientPort, HttpError},
};
use rustls::{ClientConfig, RootCertStore};
use thiserror::Error;
use tokio::sync::Semaphore;

/// Default maximum upstream response body size (128 MiB).
pub const DEFAULT_MAX_RESPONSE_BODY_SIZE: usize = 128 * 1024 * 1024;

const FORBIDDEN_REQUEST_HEADERS: [&str; 4] = [
    "transfer-encoding",
    "content-length",
    "connection",
    "upgrade",
];

/// Options for the upstream HTTP client.
#[derive(Clone, Debug)]
pub struct HttpClientOptions {
    /// Maximum concurrent upstream requests.
    pub max_connections: usize,
    /// Connect and total request timeout.
    pub timeout: Duration,
    /// Disable HTTP connection reuse.
    pub disable_connection_reuse: bool,
    /// Do not decompress upstream response bodies.
    pub disable_compression: bool,
    /// Upstream HTTP proxy.
    pub proxy_via: Option<ProxySettings>,
    /// Trust every upstream TLS certificate.
    pub trust_all_proxy_targets: bool,
    /// Hosts whose certificates are trusted without chain verification.
    pub trusted_proxy_targets: Vec<String>,
    /// Trust roots used for upstream TLS. `None` loads system roots.
    pub trust_roots: Option<Arc<RootCertStore>>,
    /// Allow/deny rules for proxy targets.
    pub network_rules: NetworkAddressRules,
    /// Preserve the client `User-Agent` header.
    pub preserve_user_agent_proxy_header: bool,
    /// Maximum response body accepted from upstream.
    pub max_response_body_size: usize,
    /// Default user agent used when the client header is not preserved.
    pub user_agent: String,
}

impl Default for HttpClientOptions {
    fn default() -> Self {
        Self {
            max_connections: 1000,
            timeout: Duration::from_secs(300),
            disable_connection_reuse: true,
            disable_compression: false,
            proxy_via: None,
            trust_all_proxy_targets: false,
            trusted_proxy_targets: Vec::new(),
            trust_roots: None,
            network_rules: NetworkAddressRules::allow_all(),
            preserve_user_agent_proxy_header: false,
            max_response_body_size: DEFAULT_MAX_RESPONSE_BODY_SIZE,
            user_agent: format!("Rmock/{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// Errors produced while building an upstream client.
#[derive(Debug, Error)]
pub enum HttpClientBuildError {
    /// The request client could not be constructed.
    #[error("failed to build upstream HTTP client: {0}")]
    Client(String),
    /// Proxy settings were invalid.
    #[error(transparent)]
    Proxy(#[from] rm_core::ProxySettingsError),

    /// TLS settings were invalid.
    #[error(transparent)]
    Tls(#[from] crate::tls::TlsError),
}

/// Upstream HTTP client implementing the core port.
#[derive(Clone)]
pub struct UpstreamHttpClient {
    options: Arc<HttpClientOptions>,
    client: Client,
    tls_config: Arc<ClientConfig>,
    permits: Arc<Semaphore>,
}

impl UpstreamHttpClient {
    /// Builds a client from options.
    pub fn new(options: HttpClientOptions) -> Result<Self, HttpClientBuildError> {
        let roots = match &options.trust_roots {
            Some(roots) => Arc::clone(roots),
            None => crate::tls::load_root_store(None)?,
        };
        let tls_config = crate::tls::build_client_config(
            roots,
            options.trust_all_proxy_targets,
            &options.trusted_proxy_targets,
        )?;
        let client = build_client(&options, &tls_config)?;
        let permits = Arc::new(Semaphore::new(options.max_connections.max(1)));

        Ok(Self {
            options: Arc::new(options),
            client,
            tls_config,
            permits,
        })
    }

    /// Returns the options in use.
    pub fn options(&self) -> &HttpClientOptions {
        &self.options
    }

    /// Executes a request and returns the upstream response.
    pub async fn execute_request(&self, request: Request) -> Result<Response, UpstreamError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| upstream_error(UpstreamErrorKind::Network, "client pool closed"))?;
        let url = absolute_url_for(&request)?;
        let host = url.host_str().unwrap_or_default().to_owned();
        let port = url.port_or_known_default().unwrap_or(80);

        let pinned = self.check_network_rules(&host, port).await?;
        let client = if let Some(address) = pinned {
            build_client_with_resolution(&self.options, &self.tls_config, &host, address)
                .map_err(|error| upstream_error(UpstreamErrorKind::Network, error.to_string()))?
        } else {
            self.client.clone()
        };

        let method = Method::from_bytes(request.method.as_str().as_bytes())
            .map_err(|error| upstream_error(UpstreamErrorKind::Network, error.to_string()))?;
        let mut builder = client.request(method, url);

        for header in request.headers.iter() {
            let name = header.name().to_ascii_lowercase();
            if FORBIDDEN_REQUEST_HEADERS.contains(&name.as_str()) {
                continue;
            }
            if name == "user-agent" && !self.options.preserve_user_agent_proxy_header {
                continue;
            }
            let Ok(header_name) = HeaderName::from_bytes(header.name().as_bytes()) else {
                tracing::warn!(header = header.name(), "skipping invalid proxy header name");
                continue;
            };
            for value in header.values() {
                let Ok(header_value) = HeaderValue::from_str(value) else {
                    tracing::warn!(
                        header = header.name(),
                        "skipping invalid proxy header value"
                    );
                    continue;
                };
                builder = builder.header(header_name.clone(), header_value);
            }
        }

        let body = entity_bytes(&request.body);
        if body.is_some()
            || request
                .headers
                .get_first("content-length")
                .is_some_and(|value| !value.is_empty())
        {
            builder = builder.body(body.unwrap_or_default());
        }

        let response = builder.send().await.map_err(classify_reqwest_error)?;

        let status = response.status().as_u16();
        let mut headers = Headers::new();
        for (name, value) in response.headers() {
            headers.append(
                name.as_str(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            );
        }

        let body = read_body(response, self.options.max_response_body_size).await?;
        let mut result = Response::new(status);
        result.headers = headers;
        result.body = if body.is_empty() {
            Entity::empty()
        } else {
            Entity::binary(body)
        };
        result.from_proxy = true;
        Ok(result)
    }

    async fn check_network_rules(
        &self,
        host: &str,
        port: u16,
    ) -> Result<Option<SocketAddr>, UpstreamError> {
        let rules = &self.options.network_rules;
        if rules.is_allowed_all() {
            return Ok(None);
        }

        if !rules.is_allowed(host) {
            return Err(prohibited());
        }
        if host.parse::<IpAddr>().is_ok() {
            return Ok(None);
        }

        let resolved = tokio::net::lookup_host((host, port))
            .await
            .map_err(|error| upstream_error(UpstreamErrorKind::Network, error.to_string()))?
            .collect::<Vec<_>>();
        if resolved.is_empty() {
            return Err(upstream_error(
                UpstreamErrorKind::Network,
                format!("could not resolve host {host}"),
            ));
        }
        for address in &resolved {
            if !rules.is_allowed(&address.ip().to_string()) {
                return Err(prohibited());
            }
        }
        Ok(resolved.first().copied())
    }
}

#[async_trait]
impl HttpClientPort for UpstreamHttpClient {
    async fn execute(&self, request: Request) -> Result<Response, HttpError> {
        self.execute_request(request)
            .await
            .map_err(HttpError::Upstream)
    }
}

fn build_client(
    options: &HttpClientOptions,
    tls_config: &ClientConfig,
) -> Result<Client, HttpClientBuildError> {
    let mut builder = base_builder(options).use_preconfigured_tls(tls_config.clone());
    builder = apply_proxy(builder, options)?;
    builder
        .build()
        .map_err(|error| HttpClientBuildError::Client(error.to_string()))
}

fn build_client_with_resolution(
    options: &HttpClientOptions,
    tls_config: &ClientConfig,
    host: &str,
    address: SocketAddr,
) -> Result<Client, HttpClientBuildError> {
    let mut builder = base_builder(options)
        .use_preconfigured_tls(tls_config.clone())
        .resolve(host, address);
    builder = apply_proxy(builder, options)?;
    builder
        .build()
        .map_err(|error| HttpClientBuildError::Client(error.to_string()))
}

fn apply_proxy(
    mut builder: ClientBuilder,
    options: &HttpClientOptions,
) -> Result<ClientBuilder, HttpClientBuildError> {
    if let Some(settings) = &options.proxy_via {
        let url = format!("http://{}:{}", settings.host(), settings.port());
        let mut proxy = reqwest::Proxy::all(&url)
            .map_err(|error| HttpClientBuildError::Client(error.to_string()))?;
        if let Some(username) = settings.username() {
            proxy = proxy.basic_auth(username, settings.password().unwrap_or(""));
        }
        builder = builder.proxy(proxy);
    }
    Ok(builder)
}

fn base_builder(options: &HttpClientOptions) -> ClientBuilder {
    let idle = if options.disable_connection_reuse {
        0
    } else {
        options.max_connections
    };
    let mut builder = Client::builder()
        .redirect(Policy::none())
        .connect_timeout(options.timeout)
        .timeout(options.timeout)
        .pool_max_idle_per_host(idle)
        .tcp_nodelay(true)
        .user_agent(options.user_agent.clone());
    if options.disable_compression {
        builder = builder.no_gzip().no_brotli().no_deflate();
    }
    builder
}

async fn read_body(
    mut response: reqwest::Response,
    max_size: usize,
) -> Result<Vec<u8>, UpstreamError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(classify_reqwest_error)? {
        if body.len().saturating_add(chunk.len()) > max_size {
            return Err(upstream_error(
                UpstreamErrorKind::Network,
                format!("upstream response body exceeds {max_size} bytes"),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn absolute_url_for(request: &Request) -> Result<Url, UpstreamError> {
    if let Some(absolute) = &request.absolute_url {
        return Url::parse(absolute.as_str())
            .map_err(|error| upstream_error(UpstreamErrorKind::Network, error.to_string()));
    }

    let authority = if request.host.normalised().contains(':') {
        format!("[{}]:{}", request.host.normalised(), request.port)
    } else {
        format!("{}:{}", request.host.normalised(), request.port)
    };
    let raw = format!(
        "{}://{authority}{}",
        request.scheme.as_str(),
        request.path_and_query.as_str()
    );
    Url::parse(&raw).map_err(|error| upstream_error(UpstreamErrorKind::Network, error.to_string()))
}

fn entity_bytes(entity: &Entity) -> Option<Vec<u8>> {
    match entity {
        Entity::Empty => None,
        Entity::Text { data, .. } => Some(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value).ok(),
        Entity::Binary(bytes) => Some(bytes.clone()),
        Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

fn prohibited() -> UpstreamError {
    upstream_error(
        UpstreamErrorKind::Prohibited,
        "target address is prohibited by network address rules",
    )
}

fn upstream_error(kind: UpstreamErrorKind, message: impl Into<String>) -> UpstreamError {
    UpstreamError::new(kind, message)
}

fn classify_reqwest_error(error: reqwest::Error) -> UpstreamError {
    let kind = if error.is_timeout() {
        UpstreamErrorKind::Timeout
    } else if is_tls_error(&error) {
        UpstreamErrorKind::Tls
    } else {
        UpstreamErrorKind::Network
    };
    let message = if kind == UpstreamErrorKind::Tls {
        "SSL failure trying to make a proxied request".to_owned()
    } else if kind == UpstreamErrorKind::Timeout {
        "timed out making a proxied request".to_owned()
    } else {
        error.to_string()
    };
    UpstreamError::new(kind, message)
}

fn is_tls_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(error) = current {
        let text = error.to_string().to_ascii_lowercase();
        if text.contains("certificate")
            || text.contains("tls")
            || text.contains("ssl")
            || text.contains("handshake")
        {
            return true;
        }
        current = error.source();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{HttpClientOptions, UpstreamHttpClient};
    use rm_core::{Request, RequestMethod, url::PathAndQuery};

    #[test]
    fn builds_default_client() {
        let client = UpstreamHttpClient::new(HttpClientOptions::default()).expect("client");
        assert_eq!(client.options().max_connections, 1000);
    }

    #[tokio::test]
    async fn denies_prohibited_addresses_before_sending() {
        let rules = rm_core::NetworkAddressRules::from_expressions(
            ["192.0.2.0-192.0.2.255"],
            Vec::<String>::new(),
        )
        .expect("rules");
        let client = UpstreamHttpClient::new(HttpClientOptions {
            network_rules: rules,
            ..HttpClientOptions::default()
        })
        .expect("client");

        let mut request = Request::new(
            RequestMethod::get(),
            PathAndQuery::parse("/").expect("path"),
        );
        request.absolute_url =
            Some(rm_core::url::AbsoluteUrl::parse("http://127.0.0.1:9/").expect("url"));

        let error = client.execute_request(request).await.expect_err("denied");
        assert_eq!(error.kind, rm_core::UpstreamErrorKind::Prohibited);
    }
}
