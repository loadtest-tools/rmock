// SPDX-License-Identifier: Apache-2.0

use std::{
    fmt,
    net::{IpAddr, Ipv4Addr},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// Default HTTP port.
pub const DEFAULT_PORT: u16 = 8080;
/// Default bind address.
pub const DEFAULT_BIND_ADDRESS: IpAddr = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
/// Default global timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 300_000;
/// Default number of container threads.
pub const DEFAULT_CONTAINER_THREADS: usize = 25;
/// Default maximum request body size (10 MiB).
pub const DEFAULT_MAX_REQUEST_BODY_SIZE: usize = 10 * 1024 * 1024;
/// Default maximum header buffer size (16 KiB).
pub const DEFAULT_MAX_HEADER_SIZE: usize = 16 * 1024;
/// Default maximum number of HTTP client connections.
pub const DEFAULT_MAX_HTTP_CONNECTIONS: usize = 1000;
/// Default webhook thread pool size.
pub const DEFAULT_WEBHOOK_THREADPOOL_SIZE: usize = 10;
/// Default WebSocket idle timeout.
pub const DEFAULT_WEBSOCKET_IDLE_TIMEOUT_MS: u64 = 300_000;
/// Default maximum WebSocket text message size (10 MiB).
pub const DEFAULT_WEBSOCKET_MAX_TEXT_MESSAGE_SIZE: usize = 10 * 1024 * 1024;
/// Default maximum WebSocket binary message size (10 MiB).
pub const DEFAULT_WEBSOCKET_MAX_BINARY_MESSAGE_SIZE: usize = 10 * 1024 * 1024;
/// Default maximum number of cached templates.
pub const DEFAULT_MAX_TEMPLATE_CACHE_ENTRIES: u64 = 1000;

/// A string that should not be printed in logs or debug output.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Creates a secret value.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Exposes the secret value. Use only at the point of use.
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    /// Returns true when the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretString(***)")
    }
}

impl From<&str> for SecretString {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl Serialize for SecretString {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str("***")
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self)
    }
}

/// Supported keystore formats.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeyStoreType {
    /// Java KeyStore.
    #[default]
    Jks,
    /// PKCS#12.
    Pkcs12,
    /// PEM certificate/key pair.
    Pem,
}

impl KeyStoreType {
    /// Returns the lower-case name used by the CLI.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Jks => "jks",
            Self::Pkcs12 => "pkcs12",
            Self::Pem => "pem",
        }
    }
}

impl std::str::FromStr for KeyStoreType {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "jks" => Ok(Self::Jks),
            "pkcs12" | "p12" | "pfx" => Ok(Self::Pkcs12),
            "pem" => Ok(Self::Pem),
            other => Err(format!(
                "unsupported keystore type '{other}'; expected jks, pkcs12 or pem"
            )),
        }
    }
}

/// Admin API authentication mode.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AdminAuth {
    /// Admin API authentication is disabled.
    #[default]
    None,
    /// HTTP Basic authentication.
    Basic {
        /// Username.
        username: String,
        /// Password.
        password: SecretString,
    },
    /// Bearer/token authentication.
    Token {
        /// Expected token.
        token: SecretString,
    },
    /// Authentication through a single header.
    Header {
        /// Header name.
        name: String,
        /// Expected value.
        value: SecretString,
    },
}

impl AdminAuth {
    /// Creates a basic authentication configuration.
    pub fn basic(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self::Basic {
            username: username.into(),
            password: SecretString::new(password),
        }
    }

    /// Creates a token authentication configuration.
    pub fn token(token: impl Into<String>) -> Self {
        Self::Token {
            token: SecretString::new(token),
        }
    }

    /// Creates a single-header authentication configuration.
    pub fn header(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Header {
            name: name.into(),
            value: SecretString::new(value),
        }
    }
}

/// Server and engine configuration.
#[derive(Clone, PartialEq, Serialize)]
pub struct RmockConfig {
    /// HTTP port. `0` asks the OS for a free port.
    pub port: u16,
    /// HTTPS port. `None` disables HTTPS.
    pub https_port: Option<u16>,
    /// Bind address.
    pub bind_address: IpAddr,
    /// Disable the plain HTTP listener.
    pub disable_http: bool,
    /// Disable HTTP/2 over cleartext (h2c).
    pub disable_http2_plain: bool,
    /// Disable HTTP/2 over TLS.
    pub disable_http2_tls: bool,
    /// Number of worker threads.
    pub container_threads: usize,
    /// Global default timeout in milliseconds.
    pub global_timeout_ms: u64,
    /// Proxy timeout in milliseconds.
    pub proxy_timeout_ms: u64,
    /// Maximum request body size in bytes.
    pub max_request_body_size: usize,
    /// Maximum HTTP/1 header buffer size in bytes.
    pub max_header_size: usize,
    /// Optional timeout for reading request headers (slowloris mitigation).
    pub header_read_timeout_ms: Option<u64>,
    /// Root directory for mappings and files.
    pub root_dir: PathBuf,
    /// Optional override for the `__files` directory.
    files_root: Option<PathBuf>,

    /// HTTPS keystore path.
    pub https_keystore: Option<PathBuf>,
    /// HTTPS keystore password.
    pub https_keystore_password: SecretString,
    /// HTTPS key manager password.
    pub key_manager_password: SecretString,
    /// HTTPS keystore type.
    pub https_keystore_type: KeyStoreType,
    /// HTTPS truststore path.
    pub https_truststore: Option<PathBuf>,
    /// HTTPS truststore password.
    pub https_truststore_password: SecretString,
    /// HTTPS truststore type.
    pub https_truststore_type: KeyStoreType,
    /// Require a client certificate.
    pub require_client_auth: bool,

    /// CA keystore for browser proxying.
    pub ca_keystore: Option<PathBuf>,
    /// CA keystore password.
    pub ca_keystore_password: SecretString,
    /// CA keystore type.
    pub ca_keystore_type: KeyStoreType,
    /// Enable browser proxying.
    pub browser_proxying_enabled: bool,
    /// Trust all upstream proxy certificates.
    pub trust_all_proxy_targets: bool,
    /// Upstream hosts/IPs whose certificates are trusted.
    pub trusted_proxy_targets: Vec<String>,

    /// Preserve the client Host header when proxying.
    pub preserve_host_header: bool,
    /// Preserve the client User-Agent header when proxying.
    pub preserve_user_agent_proxy_header: bool,
    /// Override the Host header when proxying.
    pub proxy_host_header: Option<String>,
    /// Upstream proxy URL.
    pub proxy_via: Option<String>,
    /// Allowed proxy targets.
    pub allow_proxy_targets: Vec<String>,
    /// Denied proxy targets.
    pub deny_proxy_targets: Vec<String>,
    /// Maximum number of HTTP client connections.
    pub max_http_client_connections: usize,
    /// Disable HTTP connection reuse.
    pub disable_connection_reuse: bool,
    /// Browser proxy pass-through mode.
    pub proxy_pass_through: bool,
    /// Accept-Encoding values that may be forwarded to upstream services.
    ///
    /// `None` forwards the client header unchanged.
    pub supported_proxy_encodings: Option<Vec<String>>,

    /// Enable response templating.
    pub templating_enabled: bool,
    /// Apply templating to every response.
    pub global_templating: bool,
    /// Maximum number of cached templates. `Some(0)` disables the cache.
    pub max_template_cache_entries: Option<u64>,
    /// Permitted system keys for `systemValue`.
    pub permitted_system_keys: Vec<String>,

    /// Disable the request journal.
    pub request_journal_disabled: bool,
    /// Maximum number of request journal entries.
    pub max_request_journal_entries: Option<usize>,
    /// Maximum response body size stored in the journal.
    pub logged_response_body_size_limit: Option<usize>,

    /// Optional filename template used for recorded mapping files.
    pub filename_template: Option<String>,

    /// Disable gzip.
    pub disable_gzip: bool,
    /// Add CORS headers to stub responses.
    pub enable_stub_cors: bool,

    /// Admin API authentication.
    pub admin_auth: AdminAuth,
    /// Require HTTPS for admin API requests.
    pub admin_require_https: bool,

    /// Explicitly registered extensions.
    pub extensions: Vec<String>,
    /// Webhook thread pool size.
    pub webhook_threadpool_size: usize,

    /// WebSocket idle timeout in milliseconds.
    pub websocket_idle_timeout_ms: u64,
    /// Maximum WebSocket text message size.
    pub websocket_max_text_message_size: usize,
    /// Maximum WebSocket binary message size.
    pub websocket_max_binary_message_size: usize,

    /// Enable verbose logging.
    pub verbose: bool,
    /// Print the startup banner.
    pub print_banner: bool,
    /// Log requests and responses.
    pub request_logging_enabled: bool,
    /// Print raw network traffic.
    pub print_all_network_traffic: bool,
}

impl fmt::Debug for RmockConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut value = serde_json::to_value(self).map_err(|_| fmt::Error)?;
        if let serde_json::Value::Object(fields) = &mut value
            && let Some(serde_json::Value::String(proxy)) = fields.get_mut("proxy_via")
        {
            *proxy = crate::logging::redact_url_credentials(proxy);
        }
        mark_redacted(&mut value);
        formatter
            .debug_struct("RmockConfig")
            .field("fields", &value)
            .finish()
    }
}

fn mark_redacted(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(text) if text == "***" => {
            *text = "SecretString(***)".to_owned();
        }
        serde_json::Value::Array(values) => {
            for value in values {
                mark_redacted(value);
            }
        }
        serde_json::Value::Object(fields) => {
            for value in fields.values_mut() {
                mark_redacted(value);
            }
        }
        _ => {}
    }
}

impl Default for RmockConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            https_port: None,
            bind_address: DEFAULT_BIND_ADDRESS,
            disable_http: false,
            disable_http2_plain: false,
            disable_http2_tls: false,
            container_threads: DEFAULT_CONTAINER_THREADS,
            global_timeout_ms: DEFAULT_TIMEOUT_MS,
            proxy_timeout_ms: DEFAULT_TIMEOUT_MS,
            max_request_body_size: DEFAULT_MAX_REQUEST_BODY_SIZE,
            max_header_size: DEFAULT_MAX_HEADER_SIZE,
            header_read_timeout_ms: None,
            root_dir: PathBuf::from("."),
            files_root: None,
            https_keystore: None,
            https_keystore_password: SecretString::new("password"),
            key_manager_password: SecretString::new("password"),
            https_keystore_type: KeyStoreType::Jks,
            https_truststore: None,
            https_truststore_password: SecretString::new("password"),
            https_truststore_type: KeyStoreType::Jks,
            require_client_auth: false,
            ca_keystore: None,
            ca_keystore_password: SecretString::new("password"),
            ca_keystore_type: KeyStoreType::Jks,
            browser_proxying_enabled: false,
            trust_all_proxy_targets: false,
            trusted_proxy_targets: Vec::new(),
            preserve_host_header: false,
            preserve_user_agent_proxy_header: false,
            proxy_host_header: None,
            proxy_via: None,
            allow_proxy_targets: Vec::new(),
            deny_proxy_targets: Vec::new(),
            max_http_client_connections: DEFAULT_MAX_HTTP_CONNECTIONS,
            disable_connection_reuse: true,
            proxy_pass_through: true,
            supported_proxy_encodings: None,
            templating_enabled: true,
            global_templating: false,
            max_template_cache_entries: Some(DEFAULT_MAX_TEMPLATE_CACHE_ENTRIES),
            permitted_system_keys: Vec::new(),
            request_journal_disabled: false,
            max_request_journal_entries: None,
            logged_response_body_size_limit: None,
            filename_template: None,
            disable_gzip: false,
            enable_stub_cors: false,
            admin_auth: AdminAuth::None,
            admin_require_https: false,
            extensions: Vec::new(),
            webhook_threadpool_size: DEFAULT_WEBHOOK_THREADPOOL_SIZE,
            websocket_idle_timeout_ms: DEFAULT_WEBSOCKET_IDLE_TIMEOUT_MS,
            websocket_max_text_message_size: DEFAULT_WEBSOCKET_MAX_TEXT_MESSAGE_SIZE,
            websocket_max_binary_message_size: DEFAULT_WEBSOCKET_MAX_BINARY_MESSAGE_SIZE,
            verbose: false,
            print_banner: true,
            request_logging_enabled: true,
            print_all_network_traffic: false,
        }
    }
}

impl RmockConfig {
    /// Creates a configuration builder.
    pub fn builder() -> RmockConfigBuilder {
        RmockConfigBuilder::new()
    }

    /// Returns the resolved `__files` directory.
    pub fn files_root(&self) -> PathBuf {
        self.files_root
            .clone()
            .unwrap_or_else(|| self.root_dir.join("__files"))
    }

    /// Returns the resolved `mappings` directory.
    pub fn mappings_root(&self) -> PathBuf {
        self.root_dir.join("mappings")
    }

    /// Returns the resolved `message-mappings` directory.
    pub fn message_mappings_root(&self) -> PathBuf {
        self.root_dir.join("message-mappings")
    }

    /// Validates configuration invariants.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.container_threads == 0 {
            return Err(ConfigError::ZeroValue("container_threads"));
        }
        if self.webhook_threadpool_size == 0 {
            return Err(ConfigError::ZeroValue("webhook_threadpool_size"));
        }
        if self.max_http_client_connections == 0 {
            return Err(ConfigError::ZeroValue("max_http_client_connections"));
        }
        if self.max_request_body_size == 0 {
            return Err(ConfigError::ZeroValue("max_request_body_size"));
        }
        if self.max_header_size == 0 {
            return Err(ConfigError::ZeroValue("max_header_size"));
        }
        if self.websocket_max_text_message_size == 0 {
            return Err(ConfigError::ZeroValue("websocket_max_text_message_size"));
        }
        if self.websocket_max_binary_message_size == 0 {
            return Err(ConfigError::ZeroValue("websocket_max_binary_message_size"));
        }
        if self.require_client_auth && self.https_truststore.is_none() {
            return Err(ConfigError::ClientAuthWithoutTruststore);
        }
        if self.max_request_journal_entries == Some(0) {
            return Err(ConfigError::ZeroValue("max_request_journal_entries"));
        }
        if self.logged_response_body_size_limit == Some(0) {
            return Err(ConfigError::ZeroValue("logged_response_body_size_limit"));
        }
        if self.header_read_timeout_ms == Some(0) {
            return Err(ConfigError::ZeroValue("header_read_timeout_ms"));
        }

        match &self.admin_auth {
            AdminAuth::None => {}
            AdminAuth::Basic { username, password } => {
                if username.is_empty() {
                    return Err(ConfigError::EmptyValue("admin username"));
                }
                if password.is_empty() {
                    return Err(ConfigError::EmptyValue("admin password"));
                }
            }
            AdminAuth::Token { token } => {
                if token.is_empty() {
                    return Err(ConfigError::EmptyValue("admin token"));
                }
            }
            AdminAuth::Header { name, value } => {
                if name.is_empty() {
                    return Err(ConfigError::EmptyValue("admin header name"));
                }
                if value.is_empty() {
                    return Err(ConfigError::EmptyValue("admin header value"));
                }
            }
        }

        Ok(())
    }

    /// Returns the root directory.
    pub fn root(&self) -> &Path {
        &self.root_dir
    }

    /// Returns a copy with a different root directory.
    #[must_use]
    pub fn with_root_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.root_dir = path.into();
        self
    }

    /// Returns a copy with an explicit `__files` directory override.
    #[must_use]
    pub fn with_files_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.files_root = Some(path.into());
        self
    }
}

/// Configuration validation error.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// A size or thread count was zero.
    #[error("{0} must be greater than zero")]
    ZeroValue(&'static str),
    /// A required value was empty.
    #[error("{0} must not be empty")]
    EmptyValue(&'static str),
    /// Client authentication was enabled without a truststore.
    #[error("client authentication requires an HTTPS truststore")]
    ClientAuthWithoutTruststore,
}

/// Builder for [`RmockConfig`].
#[derive(Clone, Debug, Default)]
pub struct RmockConfigBuilder {
    config: RmockConfig,
}

impl RmockConfigBuilder {
    /// Creates a builder with default values.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the HTTP port.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.config.port = port;
        self
    }

    /// Sets the HTTPS port.
    #[must_use]
    pub fn https_port(mut self, port: u16) -> Self {
        self.config.https_port = Some(port);
        self
    }

    /// Sets the bind address.
    #[must_use]
    pub fn bind_address(mut self, address: IpAddr) -> Self {
        self.config.bind_address = address;
        self
    }

    /// Sets the root directory.
    #[must_use]
    pub fn root_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.root_dir = path.into();
        self
    }

    /// Overrides the `__files` directory.
    #[must_use]
    pub fn files_root(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.files_root = Some(path.into());
        self
    }

    /// Sets the number of container threads.
    #[must_use]
    pub fn container_threads(mut self, threads: usize) -> Self {
        self.config.container_threads = threads;
        self
    }

    /// Sets the global timeout.
    #[must_use]
    pub fn global_timeout_ms(mut self, millis: u64) -> Self {
        self.config.global_timeout_ms = millis;
        self
    }

    /// Sets the maximum request body size.
    #[must_use]
    pub fn max_request_body_size(mut self, bytes: usize) -> Self {
        self.config.max_request_body_size = bytes;
        self
    }

    /// Sets the proxy timeout.
    #[must_use]
    pub fn proxy_timeout_ms(mut self, millis: u64) -> Self {
        self.config.proxy_timeout_ms = millis;
        self
    }

    /// Sets the supported proxy encodings.
    #[must_use]
    pub fn supported_proxy_encodings<I, S>(mut self, encodings: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.supported_proxy_encodings =
            Some(encodings.into_iter().map(Into::into).collect());
        self
    }

    /// Sets the maximum HTTP/1 header buffer size.
    #[must_use]
    pub fn max_header_size(mut self, bytes: usize) -> Self {
        self.config.max_header_size = bytes;
        self
    }

    /// Enables or disables response templating.
    #[must_use]
    pub fn templating_enabled(mut self, enabled: bool) -> Self {
        self.config.templating_enabled = enabled;
        self
    }

    /// Enables or disables global response templating.
    #[must_use]
    pub fn global_templating(mut self, enabled: bool) -> Self {
        self.config.global_templating = enabled;
        self
    }

    /// Sets the permitted `systemValue` key patterns.
    #[must_use]
    pub fn permitted_system_keys<I, S>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.permitted_system_keys = keys.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the maximum number of cached templates.
    #[must_use]
    pub fn max_template_cache_entries(mut self, entries: u64) -> Self {
        self.config.max_template_cache_entries = Some(entries);
        self
    }

    /// Sets the WebSocket idle timeout in milliseconds.
    #[must_use]
    pub fn websocket_idle_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.config.websocket_idle_timeout_ms = milliseconds;
        self
    }

    /// Sets the maximum WebSocket text message size in bytes.
    #[must_use]
    pub fn websocket_max_text_message_size(mut self, bytes: usize) -> Self {
        self.config.websocket_max_text_message_size = bytes;
        self
    }

    /// Sets the maximum WebSocket binary message size in bytes.
    #[must_use]
    pub fn websocket_max_binary_message_size(mut self, bytes: usize) -> Self {
        self.config.websocket_max_binary_message_size = bytes;
        self
    }

    /// Enables or disables the request journal.
    #[must_use]
    pub fn request_journal_enabled(mut self, enabled: bool) -> Self {
        self.config.request_journal_disabled = !enabled;
        self
    }

    /// Disables gzip request and response bodies.
    #[must_use]
    pub fn disable_gzip(mut self, disable: bool) -> Self {
        self.config.disable_gzip = disable;
        self
    }

    /// Enables or disables stub request/response logging.
    #[must_use]
    pub fn request_logging_enabled(mut self, enabled: bool) -> Self {
        self.config.request_logging_enabled = enabled;
        self
    }

    /// Enables raw network traffic dumps.
    #[must_use]
    pub fn print_all_network_traffic(mut self, enabled: bool) -> Self {
        self.config.print_all_network_traffic = enabled;
        self
    }

    /// Sets whether the startup banner is printed.
    #[must_use]
    pub fn print_banner(mut self, print: bool) -> Self {
        self.config.print_banner = print;
        self
    }

    /// Sets admin basic authentication.
    #[must_use]
    pub fn admin_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.config.admin_auth = AdminAuth::basic(username, password);
        self
    }

    /// Sets admin authentication.
    #[must_use]
    pub fn admin_auth(mut self, auth: AdminAuth) -> Self {
        self.config.admin_auth = auth;
        self
    }

    /// Sets admin token authentication.
    #[must_use]
    pub fn admin_token_auth(mut self, token: impl Into<String>) -> Self {
        self.config.admin_auth = AdminAuth::token(token);
        self
    }

    /// Sets admin single-header authentication.
    #[must_use]
    pub fn admin_header_auth(
        mut self,
        header: impl Into<String>,
        value: impl Into<String>,
    ) -> Self {
        self.config.admin_auth = AdminAuth::header(header, value);
        self
    }

    /// Requires HTTPS for admin API requests.
    #[must_use]
    pub fn admin_require_https(mut self, require: bool) -> Self {
        self.config.admin_require_https = require;
        self
    }

    /// Enables CORS headers and preflight handling for stub requests.
    #[must_use]
    pub fn enable_stub_cors(mut self, enabled: bool) -> Self {
        self.config.enable_stub_cors = enabled;
        self
    }

    /// Registers an extension name.
    #[must_use]
    pub fn extension(mut self, name: impl Into<String>) -> Self {
        self.config.extensions.push(name.into());
        self
    }

    /// Adds several explicitly registered extension names.
    pub fn extensions<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config
            .extensions
            .extend(names.into_iter().map(Into::into));
        self
    }

    /// Sets the bounded webhook scheduler size.
    pub fn webhook_threadpool_size(mut self, size: usize) -> Self {
        self.config.webhook_threadpool_size = size;
        self
    }

    /// Sets a timeout for reading request headers.
    #[must_use]
    pub fn header_read_timeout_ms(mut self, millis: u64) -> Self {
        self.config.header_read_timeout_ms = Some(millis);
        self
    }

    /// Sets a filename template used for recorded mapping files.
    #[must_use]
    pub fn filename_template(mut self, template: impl Into<String>) -> Self {
        self.config.filename_template = Some(template.into());
        self
    }

    /// Sets the maximum number of request journal entries.
    #[must_use]
    pub fn max_request_journal_entries(mut self, entries: usize) -> Self {
        self.config.max_request_journal_entries = Some(entries);
        self
    }

    /// Sets the maximum response body size retained in the journal.
    #[must_use]
    pub fn logged_response_body_size_limit(mut self, bytes: usize) -> Self {
        self.config.logged_response_body_size_limit = Some(bytes);
        self
    }

    /// Enables verbose logging.
    #[must_use]
    pub fn verbose(mut self, verbose: bool) -> Self {
        self.config.verbose = verbose;
        self
    }

    /// Disables the plain HTTP listener.
    #[must_use]
    pub fn disable_http(mut self, disable: bool) -> Self {
        self.config.disable_http = disable;
        self
    }

    /// Disables HTTP/2 over cleartext.
    #[must_use]
    pub fn disable_http2_plain(mut self, disable: bool) -> Self {
        self.config.disable_http2_plain = disable;
        self
    }

    /// Disables HTTP/2 over TLS.
    #[must_use]
    pub fn disable_http2_tls(mut self, disable: bool) -> Self {
        self.config.disable_http2_tls = disable;
        self
    }

    /// Sets the HTTPS keystore path.
    #[must_use]
    pub fn https_keystore(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.https_keystore = Some(path.into());
        self
    }

    /// Sets the HTTPS keystore password.
    #[must_use]
    pub fn https_keystore_password(mut self, password: impl Into<SecretString>) -> Self {
        self.config.https_keystore_password = password.into();
        self
    }

    /// Sets the HTTPS key manager password.
    #[must_use]
    pub fn key_manager_password(mut self, password: impl Into<SecretString>) -> Self {
        self.config.key_manager_password = password.into();
        self
    }

    /// Sets the HTTPS keystore type.
    #[must_use]
    pub fn https_keystore_type(mut self, kind: KeyStoreType) -> Self {
        self.config.https_keystore_type = kind;
        self
    }

    /// Sets the HTTPS truststore path.
    #[must_use]
    pub fn https_truststore(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.https_truststore = Some(path.into());
        self
    }

    /// Sets the HTTPS truststore password.
    #[must_use]
    pub fn https_truststore_password(mut self, password: impl Into<SecretString>) -> Self {
        self.config.https_truststore_password = password.into();
        self
    }

    /// Sets the HTTPS truststore type.
    #[must_use]
    pub fn https_truststore_type(mut self, kind: KeyStoreType) -> Self {
        self.config.https_truststore_type = kind;
        self
    }

    /// Requires a client certificate for HTTPS connections.
    #[must_use]
    pub fn require_client_auth(mut self, require: bool) -> Self {
        self.config.require_client_auth = require;
        self
    }

    /// Sets the CA keystore path used for browser proxying.
    #[must_use]
    pub fn ca_keystore(mut self, path: impl Into<PathBuf>) -> Self {
        self.config.ca_keystore = Some(path.into());
        self
    }

    /// Sets the CA keystore password.
    #[must_use]
    pub fn ca_keystore_password(mut self, password: impl Into<SecretString>) -> Self {
        self.config.ca_keystore_password = password.into();
        self
    }

    /// Sets the CA keystore type.
    #[must_use]
    pub fn ca_keystore_type(mut self, kind: KeyStoreType) -> Self {
        self.config.ca_keystore_type = kind;
        self
    }

    /// Enables browser proxying.
    #[must_use]
    pub fn browser_proxying_enabled(mut self, enabled: bool) -> Self {
        self.config.browser_proxying_enabled = enabled;
        self
    }

    /// Trusts every upstream proxy certificate.
    #[must_use]
    pub fn trust_all_proxy_targets(mut self, trust: bool) -> Self {
        self.config.trust_all_proxy_targets = trust;
        self
    }

    /// Adds upstream proxy hosts whose certificates are trusted.
    #[must_use]
    pub fn trusted_proxy_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.trusted_proxy_targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// Adds a single trusted upstream proxy target.
    #[must_use]
    pub fn trusted_proxy_target(mut self, target: impl Into<String>) -> Self {
        self.config.trusted_proxy_targets.push(target.into());
        self
    }

    /// Preserves the client Host header when proxying.
    #[must_use]
    pub fn preserve_host_header(mut self, preserve: bool) -> Self {
        self.config.preserve_host_header = preserve;
        self
    }

    /// Preserves the client User-Agent header when proxying.
    #[must_use]
    pub fn preserve_user_agent_proxy_header(mut self, preserve: bool) -> Self {
        self.config.preserve_user_agent_proxy_header = preserve;
        self
    }

    /// Overrides the Host header used when proxying.
    #[must_use]
    pub fn proxy_host_header(mut self, header: impl Into<String>) -> Self {
        self.config.proxy_host_header = Some(header.into());
        self
    }

    /// Sets the upstream proxy URL.
    #[must_use]
    pub fn proxy_via(mut self, proxy: impl Into<String>) -> Self {
        self.config.proxy_via = Some(proxy.into());
        self
    }

    /// Sets allowed proxy target expressions.
    #[must_use]
    pub fn allow_proxy_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.allow_proxy_targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// Sets denied proxy target expressions.
    #[must_use]
    pub fn deny_proxy_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.deny_proxy_targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// Sets the maximum number of upstream HTTP client connections.
    #[must_use]
    pub fn max_http_client_connections(mut self, connections: usize) -> Self {
        self.config.max_http_client_connections = connections;
        self
    }

    /// Enables or disables upstream connection reuse.
    #[must_use]
    pub fn connection_reuse_enabled(mut self, enabled: bool) -> Self {
        self.config.disable_connection_reuse = !enabled;
        self
    }

    /// Enables or disables browser proxy pass-through.
    #[must_use]
    pub fn proxy_pass_through(mut self, pass_through: bool) -> Self {
        self.config.proxy_pass_through = pass_through;
        self
    }

    /// Builds and validates the configuration.
    pub fn build(self) -> Result<RmockConfig, ConfigError> {
        self.config.validate()?;
        Ok(self.config)
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use serde_json::json;

    use super::{AdminAuth, KeyStoreType, RmockConfig, SecretString};

    #[test]
    fn defaults_match_expected_values() {
        let config = RmockConfig::default();
        assert_eq!(config.port, 8080);
        assert_eq!(config.bind_address, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(config.container_threads, 25);
        assert_eq!(config.global_timeout_ms, 300_000);
        assert_eq!(config.max_request_body_size, 10 * 1024 * 1024);
        assert_eq!(config.max_header_size, 16 * 1024);
        assert_eq!(config.max_http_client_connections, 1000);
        assert_eq!(config.webhook_threadpool_size, 10);
        assert_eq!(config.websocket_idle_timeout_ms, 300_000);
        assert_eq!(config.websocket_max_text_message_size, 10 * 1024 * 1024);
        assert_eq!(config.https_keystore_type, KeyStoreType::Jks);
        assert!(config.templating_enabled);
        assert!(!config.global_templating);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn builder_applies_values() {
        let config = RmockConfig::builder()
            .port(0)
            .https_port(8443)
            .root_dir("rmock")
            .container_threads(4)
            .templating_enabled(false)
            .build()
            .expect("valid config");

        assert_eq!(config.port, 0);
        assert_eq!(config.https_port, Some(8443));
        assert_eq!(config.root_dir, std::path::PathBuf::from("rmock"));
        assert_eq!(
            config.files_root(),
            std::path::PathBuf::from("rmock/__files")
        );
        assert_eq!(config.container_threads, 4);
        assert!(!config.templating_enabled);
    }

    #[test]
    fn client_auth_requires_truststore() {
        let config = RmockConfig {
            require_client_auth: true,
            ..RmockConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn secrets_are_redacted_in_debug_and_serialisation() {
        let secret = SecretString::new("hunter2");
        assert_eq!(format!("{secret:?}"), "SecretString(***)");
        assert_eq!(
            serde_json::to_value(&secret).expect("serialisable"),
            json!("***")
        );
    }

    #[test]
    fn admin_auth_validates_non_empty_values() {
        let config = RmockConfig {
            admin_auth: AdminAuth::basic("", "password"),
            ..RmockConfig::default()
        };
        assert!(config.validate().is_err());

        let config = RmockConfig {
            admin_auth: AdminAuth::token("token"),
            ..RmockConfig::default()
        };
        assert!(config.validate().is_ok());
    }
}
