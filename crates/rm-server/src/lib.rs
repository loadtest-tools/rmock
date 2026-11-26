// SPDX-License-Identifier: Apache-2.0

//! Rmock server assembly and embedded API.
//!
//! # Embedded server
//!
//! ```no_run
//! use rm_server::RmockServer;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let server = RmockServer::builder()
//!     .bind_localhost()
//!     .port(0)
//!     .start()
//!     .await?;
//! println!("listening on {}", server.uri().unwrap_or_default());
//! server.stop().await?;
//! # Ok(())
//! # }
//! ```
//!
//! Use [`RmockServer::stub_for`] to register a stub and remove it on drop,
//! and [`RmockServer::client`] for a typed admin client.

use std::{
    future::IntoFuture,
    net::IpAddr,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt as _, Stream, StreamExt as _};
use rm_admin::{AdminOptions, AdminRequestFilter, AdminRouter, CaCertificateProvider};
use rm_client::{AdminClient, ClientError, CountMatchingStrategy, VerificationError};
use rm_core::{
    AdminAuth, ConfigError, GlobalSettings, GlobalSettingsStore, Headers, NetworkAddressError,
    NetworkAddressRules, ProxySettings, ProxySettingsError, Request, Response, RmockConfig,
    logging::{entity_bytes, format_traffic_dump, redacted_header_pairs},
    ports::{HttpClient, Notifier, SystemRng, UuidGenerator},
};
use rm_engine::{
    ExtensionRecorderServeEventTransformer, ExtensionStubMappingTransformer, Journal,
    JournalOptions, JournalServeEventSink, ProxyRenderOptions, ProxyResponseRenderer, Recorder,
    RecordingTransformers, ResponseRenderOptions, ResponseRenderer, Scenarios, StubEngine,
    StubRequestFilter,
};
use rm_extension_api::{
    Extension, ExtensionCapabilities, ExtensionError, ExtensionFactory, ExtensionRegistry,
    ExtensionServices,
};
use rm_http::{
    BrowserProxyOptions, BrowserProxyRuntime, Handler, HandlerOutcome, HttpClientBuildError,
    HttpClientOptions, HttpServerError, HttpServerOptions, ServerHandle, StreamingResponse,
    UpgradeRequest, UpstreamHttpClient,
    tls::{
        CaKeyStoreSettings, KeyStoreSettings, LeafCacheOptions, LeafCertCache, TlsError,
        default_ca_keystore_path, generate_self_signed_material, load_key_material,
        load_or_generate_ca, load_root_store,
    },
};
use rm_matching::RequestPattern;
use rm_messaging::{
    ChannelProvider, ChannelProviderDriver, InboundMessageSink, Message, MessageAction,
    MessageActionContext, MessageActionTransformer, MessageChannel, MessagingError,
    MessagingOptions, MessagingService, SseMessageChannel, WebSocketMessageChannel,
    WebSocketSession,
};
use rm_store::{StubMapping, StubMappingService};
use rm_template::{
    ResponseTemplateTransformer, TemplateEngine, TemplateHelperProvider, TemplateModelProvider,
    TemplateOptions, TemplatingMode,
};
use rm_webhooks::{WebhookLimits, WebhookOptions, Webhooks};
use rustls::ServerConfig;
use sha1::{Digest as _, Sha1};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message as WsMessage, Utf8Bytes,
        protocol::{CloseFrame, Role, WebSocketConfig, frame::coding::CloseCode},
    },
};
use uuid::Uuid;

/// Errors produced while assembling or running the server.
#[derive(Debug, Error)]
pub enum ServerError {
    /// Configuration was invalid.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// The HTTP runtime failed.
    #[error(transparent)]
    Http(#[from] HttpServerError),

    /// TLS material could not be loaded or configured.
    #[error(transparent)]
    Tls(#[from] TlsError),

    /// HTTPS was requested without a TLS configuration.
    #[error("HTTPS was requested without a TLS configuration")]
    TlsConfigRequired,

    /// No listener was enabled.
    #[error("no HTTP or HTTPS listener is enabled")]
    NoListener,

    /// The upstream HTTP client could not be built.
    #[error(transparent)]
    HttpClient(#[from] HttpClientBuildError),

    /// Proxy target rules were invalid.
    #[error(transparent)]
    NetworkRules(#[from] NetworkAddressError),

    /// Proxy settings were invalid.
    #[error(transparent)]
    ProxySettings(#[from] ProxySettingsError),

    /// Response templating configuration was invalid.
    #[error(transparent)]
    Template(#[from] rm_template::TemplateError),

    /// Messaging configuration or persistence failed.
    #[error(transparent)]
    Messaging(#[from] rm_messaging::MessagingError),

    /// Extension registration or lifecycle failed.
    #[error(transparent)]
    Extension(#[from] ExtensionError),

    /// Extension admin route definitions conflicted.
    #[error(transparent)]
    AdminRoute(#[from] rm_admin::AdminRouteError),
}

impl ServerError {
    /// Returns true when startup failed because a listener address is in use.
    pub fn is_address_in_use(&self) -> bool {
        matches!(
            self,
            Self::Http(HttpServerError::Io(error))
                if error.kind() == std::io::ErrorKind::AddrInUse
        )
    }

    /// Returns true when the failure came from TLS configuration or material.
    pub fn is_tls_error(&self) -> bool {
        matches!(self, Self::Tls(_) | Self::TlsConfigRequired)
    }

    /// Returns true when the failure came from configuration validation.
    pub fn is_config_error(&self) -> bool {
        matches!(self, Self::Config(_))
    }
}

impl std::fmt::Debug for RmockServer {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RmockServer")
            .field("http_port", &self.http_port())
            .field("https_port", &self.https_port())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// A running Rmock server.
pub struct RmockServer {
    handle: Option<ServerHandle>,
    config: Arc<RmockConfig>,
    browser_proxy: Option<Arc<BrowserProxyRuntime>>,
    messaging: Arc<MessagingService>,
    extensions: Arc<ExtensionRegistry>,
    webhooks: Option<Arc<Webhooks>>,
    shutdown_started: AtomicBool,
}

impl RmockServer {
    /// Creates a builder for an embedded server.
    pub fn builder() -> RmockServerBuilder {
        RmockServerBuilder::new()
    }

    /// Starts a server with default configuration.
    pub async fn start() -> Result<Self, ServerError> {
        Self::start_with(RmockConfig::default()).await
    }

    /// Starts a server with the supplied configuration.
    pub async fn start_with(config: RmockConfig) -> Result<Self, ServerError> {
        Self::start_with_tls(config, None).await
    }

    /// Starts a server with an optional TLS configuration.
    pub async fn start_with_tls(
        config: RmockConfig,
        tls_config: Option<Arc<ServerConfig>>,
    ) -> Result<Self, ServerError> {
        Self::start_with_request_filters(config, tls_config, Vec::new(), Vec::new()).await
    }

    /// Starts a server with admin and stub request filter hooks.
    pub async fn start_with_request_filters(
        config: RmockConfig,
        tls_config: Option<Arc<ServerConfig>>,
        admin_request_filters: Vec<Arc<dyn AdminRequestFilter>>,
        stub_request_filters: Vec<Arc<dyn StubRequestFilter>>,
    ) -> Result<Self, ServerError> {
        Self::start_with_hooks(
            config,
            tls_config,
            admin_request_filters,
            stub_request_filters,
            RecordingTransformers::default(),
        )
        .await
    }

    /// Starts a server with admin/stub filters and recording transformers.
    pub async fn start_with_hooks(
        config: RmockConfig,
        tls_config: Option<Arc<ServerConfig>>,
        admin_request_filters: Vec<Arc<dyn AdminRequestFilter>>,
        stub_request_filters: Vec<Arc<dyn StubRequestFilter>>,
        recording_transformers: RecordingTransformers,
    ) -> Result<Self, ServerError> {
        Self::start_with_extensions(
            config,
            tls_config,
            admin_request_filters,
            stub_request_filters,
            recording_transformers,
            Vec::new(),
            Vec::new(),
        )
        .await
    }

    /// Starts a server with native extension factories and instances.
    #[allow(clippy::too_many_arguments)]
    pub async fn start_with_extensions(
        config: RmockConfig,
        tls_config: Option<Arc<ServerConfig>>,
        admin_request_filters: Vec<Arc<dyn AdminRequestFilter>>,
        stub_request_filters: Vec<Arc<dyn StubRequestFilter>>,
        mut recording_transformers: RecordingTransformers,
        extension_factories: Vec<Arc<dyn ExtensionFactory>>,
        extension_instances: Vec<Arc<dyn Extension>>,
    ) -> Result<Self, ServerError> {
        config.validate()?;
        if config.disable_http && config.https_port.is_none() {
            return Err(ServerError::NoListener);
        }

        if config.trust_all_proxy_targets {
            tracing::warn!(
                "trust-all-proxy-targets is enabled: upstream TLS certificate validation is disabled"
            );
        }
        warn_loose_keystore_permissions(&config);

        let started_at = Instant::now();
        let global_defaults = GlobalSettings {
            proxy_pass_through: config.proxy_pass_through,
            ..GlobalSettings::default()
        };
        let settings = Arc::new(GlobalSettingsStore::new(global_defaults.clone()));
        let rng: Arc<dyn rm_core::ports::Rng> = Arc::new(SystemRng::new());
        let renderer = Arc::new(ResponseRenderer::new(ResponseRenderOptions {
            files_root: config.files_root(),
            disable_gzip: config.disable_gzip,
            enable_stub_cors: config.enable_stub_cors,
            global_settings: global_defaults.clone(),
            settings: Some(Arc::clone(&settings)),
            rng: Arc::clone(&rng),
        }));

        let network_rules = NetworkAddressRules::from_expressions(
            config.allow_proxy_targets.clone(),
            config.deny_proxy_targets.clone(),
        )?;
        let proxy_via = config
            .proxy_via
            .as_deref()
            .map(ProxySettings::parse)
            .transpose()?;

        let trust_settings = config
            .https_truststore
            .as_ref()
            .map(|path| KeyStoreSettings {
                path: path.clone(),
                password: config.https_truststore_password.clone(),
                key_password: None,
                kind: config.https_truststore_type,
            });
        let trust_roots = load_root_store(trust_settings.as_ref())?;
        let tls_config = if config.https_port.is_some() {
            Some(match tls_config {
                Some(config) => config,
                None => {
                    let material = match &config.https_keystore {
                        Some(path) => {
                            let settings = KeyStoreSettings {
                                path: path.clone(),
                                password: config.https_keystore_password.clone(),
                                key_password: Some(config.key_manager_password.clone()),
                                kind: config.https_keystore_type,
                            };
                            load_key_material(&settings)?
                        }
                        None => {
                            tracing::warn!(
                                "no HTTPS keystore configured; generating an ephemeral self-signed certificate"
                            );
                            generate_self_signed_material(&default_https_hosts(
                                config.bind_address,
                            ))?
                        }
                    };
                    rm_http::tls::build_server_config(
                        material,
                        Some(Arc::clone(&trust_roots)),
                        config.require_client_auth,
                        config.disable_http2_tls,
                    )?
                }
            })
        } else {
            tls_config
        };

        let (browser_proxy, ca_certificate) = if config.browser_proxying_enabled {
            let path = match &config.ca_keystore {
                Some(path) => path.clone(),
                None => default_ca_keystore_path().ok_or_else(|| {
                    ServerError::Tls(TlsError::CertificateAuthority(
                        "cannot determine a home directory for the default CA keystore; set --ca-keystore"
                            .to_owned(),
                    ))
                })?,
            };
            let settings = CaKeyStoreSettings::new(
                path,
                config.ca_keystore_password.clone(),
                config.ca_keystore_type,
            );
            let ca = load_or_generate_ca(&settings)?;
            let cache = Arc::new(LeafCertCache::new(ca, LeafCacheOptions::default()));
            let mut options = BrowserProxyOptions::new(cache);
            options.enable_http2 = !config.disable_http2_tls;
            options.client_auth_roots =
                config.require_client_auth.then(|| Arc::clone(&trust_roots));
            let runtime = Arc::new(BrowserProxyRuntime::new(options)?);
            let provider_runtime = Arc::clone(&runtime);
            let provider: CaCertificateProvider = Arc::new(move || Some(provider_runtime.ca_pem()));
            (Some(runtime), Some(provider))
        } else {
            (None, None)
        };

        let upstream: Arc<dyn HttpClient> = Arc::new(UpstreamHttpClient::new(HttpClientOptions {
            max_connections: config.max_http_client_connections,
            timeout: Duration::from_millis(config.proxy_timeout_ms),
            disable_connection_reuse: config.disable_connection_reuse,
            disable_compression: config.disable_gzip,
            proxy_via,
            trust_all_proxy_targets: config.trust_all_proxy_targets,
            trusted_proxy_targets: config.trusted_proxy_targets.clone(),
            trust_roots: Some(Arc::clone(&trust_roots)),
            network_rules,
            preserve_user_agent_proxy_header: config.preserve_user_agent_proxy_header,
            ..HttpClientOptions::default()
        })?);
        let webhook_http = Arc::clone(&upstream);
        let proxy = Arc::new(ProxyResponseRenderer::new(
            Arc::clone(&upstream),
            upstream,
            ProxyRenderOptions {
                preserve_host_header: config.preserve_host_header,
                proxy_host_header: config.proxy_host_header.clone(),
                supported_encodings: config.supported_proxy_encodings.clone(),
                enable_stub_cors: config.enable_stub_cors,
                browser_proxying_enabled: config.browser_proxying_enabled,
                settings: Some(Arc::clone(&settings)),
                global_settings: global_defaults,
                rng: Arc::clone(&rng),
            },
        ));

        let service = Arc::new(StubMappingService::with_file_root_and_filename_template(
            config.mappings_root(),
            config.filename_template.clone(),
        ));
        if let Err(error) = service.load_defaults() {
            tracing::error!(%error, "failed to load default mappings");
        }
        let journal = Arc::new(Journal::new(JournalOptions {
            disabled: config.request_journal_disabled,
            max_entries: config.max_request_journal_entries,
            response_body_size_limit: config.logged_response_body_size_limit,
        }));
        let scenarios = Arc::new(Scenarios::new());
        let template_options = if config.templating_enabled {
            Some(TemplateOptions {
                max_cache_entries: config.max_template_cache_entries,
                permitted_system_keys: config.permitted_system_keys.clone(),
                rng: Arc::clone(&rng),
                ..TemplateOptions::default()
            })
        } else {
            None
        };
        let base_template_engine = template_options
            .as_ref()
            .map(|options| {
                TemplateEngine::new(options.clone())
                    .map(Arc::new)
                    .map_err(ServerError::from)
            })
            .transpose()?;
        let notifier: Arc<dyn Notifier> = Arc::new(TracingNotifier);
        let extension_services = Arc::new(ExtensionServices {
            config: Arc::new(config.clone()),
            clock: Arc::new(rm_core::ports::SystemClock),
            rng: Arc::clone(&rng),
            ids: Arc::new(UuidGenerator),
            notifier: Arc::clone(&notifier),
            stub_service: Arc::clone(&service),
            template_engine: base_template_engine,
            files_root: config.files_root(),
            http: Some(Arc::clone(&webhook_http)),
            capabilities: ExtensionCapabilities {
                webhooks: true,
                messaging: true,
                templating: config.templating_enabled,
                network_rules: true,
            },
        });

        let mut registry = ExtensionRegistry::new();
        for factory in extension_factories {
            registry.register_factory(factory);
        }
        for extension in extension_instances {
            registry.register(extension)?;
        }
        registry.create_factories(&extension_services)?;

        let template_engine = if let Some(options) = template_options {
            let mut engine = TemplateEngine::new(options)?;
            for extension in registry.extensions() {
                if extension.as_template_helper_provider().is_some() {
                    engine = engine.with_helper_provider(Arc::new(ExtensionHelperProvider(
                        Arc::clone(extension),
                    )))?;
                }
            }
            for extension in registry.extensions() {
                if extension.as_template_model_data_provider().is_some() {
                    engine = engine.with_model_provider(Arc::new(ExtensionModelProvider(
                        Arc::clone(extension),
                    )));
                }
            }
            Some(Arc::new(engine))
        } else {
            None
        };

        let templating = template_engine.as_ref().map(|engine| {
            let mode = if config.global_templating {
                TemplatingMode::Global
            } else {
                TemplatingMode::Local
            };
            Arc::new(ResponseTemplateTransformer::with_engine(
                Arc::clone(engine),
                mode,
                config.files_root(),
            ))
        });

        let mut webhooks = None;
        if !registry.contains("webhook") {
            let transformers = registry
                .extensions()
                .iter()
                .filter(|extension| extension.as_webhook_transformer().is_some())
                .cloned()
                .collect();
            let created = Webhooks::new(WebhookOptions {
                http: Arc::clone(&webhook_http),
                template_engine: template_engine.clone(),
                files_root: config.files_root(),
                sink: Arc::new(JournalServeEventSink::new(Arc::clone(&journal))),
                notifier: Arc::clone(&notifier),
                rng: Arc::clone(&rng),
                transformers,
                threadpool_size: config.webhook_threadpool_size,
                limits: WebhookLimits::default(),
            });
            registry.register(Arc::clone(&created) as Arc<dyn Extension>)?;
            webhooks = Some(created);
        }
        if !registry.contains("response-template") {
            registry.register(Arc::new(BuiltinExtension::new("response-template")))?;
        }

        validate_configured_extensions(&config, &registry)?;
        registry.start_all(&extension_services)?;
        let registry = Arc::new(registry);
        let mut extension_stop_guard = ExtensionStopGuard::new(Arc::clone(&registry));

        for (name, loader) in registry.mappings_loaders() {
            match loader.load() {
                Ok(mappings) => {
                    for mapping in mappings {
                        if let Err(error) = service.add(mapping) {
                            tracing::error!(%error, extension = name, "mappings loader returned an invalid mapping");
                        }
                    }
                }
                Err(error) => {
                    tracing::error!(%error, extension = name, "mappings loader failed");
                }
            }
        }

        for extension in registry.extensions() {
            if extension.as_recorder_serve_event_transformer().is_some() {
                recording_transformers.serve_event.push(Arc::new(
                    ExtensionRecorderServeEventTransformer::new(Arc::clone(extension)),
                ));
            }
            if extension.as_stub_mapping_transformer().is_some() {
                recording_transformers.stub_mapping.push(Arc::new(
                    ExtensionStubMappingTransformer::new(Arc::clone(extension)),
                ));
            }
        }
        let recorder = Arc::new(Recorder::new(
            Arc::clone(&service),
            Arc::clone(&journal),
            config.files_root(),
            recording_transformers,
        ));

        let message_transformers = registry
            .extensions()
            .iter()
            .filter(|extension| extension.as_message_action_transformer().is_some())
            .map(|extension| {
                Arc::new(ExtensionMessageActionTransformer::new(Arc::clone(
                    extension,
                ))) as Arc<dyn MessageActionTransformer>
            })
            .collect();
        let messaging = MessagingService::new_with_transformers(
            MessagingOptions {
                message_mappings_root: Some(config.message_mappings_root()),
                files_root: Some(config.files_root()),
                journal_disabled: config.request_journal_disabled,
                max_journal_entries: config.max_request_journal_entries,
                template_engine: template_engine.clone(),
            },
            message_transformers,
        )?;
        for extension in registry.extensions() {
            if extension.as_channel_provider_driver().is_some() {
                messaging.providers().register_driver(Arc::new(
                    ExtensionChannelProviderDriver::new(Arc::clone(extension)),
                ));
            }
        }

        let mut stub_engine = StubEngine::new(
            Arc::clone(&service),
            Arc::clone(&journal),
            scenarios,
            renderer,
        )
        .with_request_filters(stub_request_filters)
        .with_proxy_renderer(proxy)
        .with_recorder(recorder)
        .with_messaging(Arc::clone(&messaging))
        .with_extensions(Arc::clone(&registry));
        if let Some(templating) = templating {
            stub_engine = stub_engine.with_templating(templating);
        }
        let engine = Arc::new(stub_engine);
        let (shutdown_tx, _) = watch::channel(false);
        let admin_shutdown = shutdown_tx.clone();
        let admin_messaging = Arc::clone(&messaging);
        let admin = AdminRouter::try_with_crate_version_and_options_and_extensions(
            started_at,
            Arc::clone(&engine),
            AdminOptions {
                files_root: config.files_root(),
                auth: config.admin_auth.clone(),
                require_https: config.admin_require_https,
                shutdown: Some(Arc::new(move || {
                    let _ = admin_shutdown.send(true);
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        let messaging = Arc::clone(&admin_messaging);
                        handle.spawn(async move { messaging.shutdown().await });
                    }
                })),
                request_filters: admin_request_filters,
                ca_certificate,
            },
            Some(Arc::clone(&registry)),
            Some(Arc::clone(&extension_services)),
        )?;
        let handler = Arc::new(RmockHandler {
            admin,
            engine,
            enable_stub_cors: config.enable_stub_cors,
            messaging: Arc::clone(&messaging),
            websocket_idle_timeout: Duration::from_millis(config.websocket_idle_timeout_ms),
            websocket_max_text_message_size: config.websocket_max_text_message_size,
            websocket_max_binary_message_size: config.websocket_max_binary_message_size,
            request_logging_enabled: config.request_logging_enabled,
            print_all_network_traffic: config.print_all_network_traffic,
            traffic_dump_limit: 4096,
        });

        let options = HttpServerOptions {
            bind_address: config.bind_address,
            http_port: (!config.disable_http).then_some(config.port),
            https_port: config.https_port,
            tls_config,
            max_request_body_size: config.max_request_body_size,
            max_header_size: config.max_header_size,
            header_read_timeout: config.header_read_timeout_ms.map(Duration::from_millis),
            disable_http2_plain: config.disable_http2_plain,
            shutdown_timeout: Duration::from_secs(10),
            browser_proxy: browser_proxy.clone(),
        };

        let handle = rm_http::start_with_shutdown(options, handler, shutdown_tx).await?;
        tracing::info!(
            http_port = handle.http_port(),
            https_port = handle.https_port(),
            "Rmock server started"
        );

        extension_stop_guard.disarm();
        Ok(Self {
            handle: Some(handle),
            config: Arc::new(config),
            browser_proxy,
            messaging,
            extensions: registry,
            webhooks,
            shutdown_started: AtomicBool::new(false),
        })
    }

    /// Returns the actual HTTP port, when enabled.
    pub fn http_port(&self) -> Option<u16> {
        self.handle.as_ref().and_then(ServerHandle::http_port)
    }

    /// Returns the first enabled listener port.
    pub fn port(&self) -> Option<u16> {
        self.http_port().or_else(|| self.https_port())
    }

    /// Returns the actual HTTPS port, when enabled.
    pub fn https_port(&self) -> Option<u16> {
        self.handle.as_ref().and_then(ServerHandle::https_port)
    }

    /// Returns the HTTP base URL, when enabled.
    pub fn uri(&self) -> Option<String> {
        self.handle.as_ref().and_then(ServerHandle::http_url)
    }

    /// Returns the HTTPS base URL, when enabled.
    pub fn https_uri(&self) -> Option<String> {
        self.handle.as_ref().and_then(ServerHandle::https_url)
    }

    /// Returns the configured bind address.
    pub fn bind_address(&self) -> IpAddr {
        self.handle
            .as_ref()
            .map_or(self.config.bind_address, ServerHandle::bind_address)
    }

    /// Returns the configuration in use.
    pub fn config(&self) -> &RmockConfig {
        &self.config
    }

    /// Returns the messaging service.
    pub fn messaging(&self) -> &Arc<MessagingService> {
        &self.messaging
    }

    /// Returns the browser proxy CA certificate PEM when browser proxying is
    /// enabled.
    pub fn ca_certificate_pem(&self) -> Option<Arc<str>> {
        self.browser_proxy.as_ref().map(|runtime| runtime.ca_pem())
    }

    /// Returns an admin client for this server.
    ///
    /// The client uses the HTTP listener when available and inherits the
    /// configured admin authentication. Use [`Self::client_builder`] to add TLS
    /// trust options for HTTPS-only servers.
    pub fn client(&self) -> AdminClient {
        self.client_builder()
            .build()
            .unwrap_or_else(|_| AdminClient::new(self.base_url()))
    }

    /// Returns a configured admin client builder for this server.
    pub fn client_builder(&self) -> rm_client::AdminClientBuilder {
        let builder = rm_client::AdminClient::builder(self.base_url());
        match &self.config.admin_auth {
            AdminAuth::Basic { username, password } => {
                builder.basic_auth(username, password.expose_secret())
            }
            AdminAuth::Token { token } => builder.token(token.expose_secret()),
            AdminAuth::Header { name, value } => builder.header_auth(name, value.expose_secret()),
            AdminAuth::None => builder,
        }
    }

    fn base_url(&self) -> String {
        self.uri()
            .or_else(|| self.https_uri())
            .unwrap_or_else(|| format!("http://{}:{}", self.bind_address(), self.config.port))
    }

    /// Requests shutdown without waiting for completion.
    pub fn trigger_shutdown(&self) {
        if self.shutdown_started.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Some(webhooks) = &self.webhooks {
            webhooks.shutdown();
        }
        self.extensions.stop_all();
        let messaging = Arc::clone(&self.messaging);
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move { messaging.shutdown().await });
        }
        if let Some(handle) = self.handle.as_ref() {
            handle.trigger_shutdown();
        }
    }

    /// Stops the server and waits for active requests to complete.
    pub async fn stop(mut self) -> Result<(), ServerError> {
        if !self.shutdown_started.swap(true, Ordering::SeqCst) {
            if let Some(webhooks) = &self.webhooks {
                webhooks.shutdown();
            }
            self.extensions.stop_all();
        }
        self.messaging.shutdown().await;
        if let Some(handle) = self.handle.take() {
            handle.shutdown().await?;
        }
        Ok(())
    }

    /// Returns the extension registry.
    pub fn extensions(&self) -> &Arc<ExtensionRegistry> {
        &self.extensions
    }

    /// Verifies the journal against a request count strategy.
    pub async fn verify(
        &self,
        strategy: CountMatchingStrategy,
        pattern: &RequestPattern,
    ) -> Result<(), VerificationError> {
        self.client().verify(strategy, pattern).await
    }

    /// Creates a stub and returns a guard that removes it on drop.
    ///
    /// The returned guard is also a future: awaiting it registers the stub.
    pub fn stub_for<M>(&self, mapping: M) -> StubGuard
    where
        M: IntoStubMapping,
    {
        StubGuard::new(self.client(), mapping.into_stub_mapping())
    }
}

impl Drop for RmockServer {
    fn drop(&mut self) {
        self.trigger_shutdown();
    }
}

/// Conversion into a stub mapping accepted by [`RmockServer::stub_for`].
pub trait IntoStubMapping {
    /// Converts the value into a stub mapping.
    fn into_stub_mapping(self) -> Result<StubMapping, String>;
}

impl IntoStubMapping for StubMapping {
    fn into_stub_mapping(self) -> Result<StubMapping, String> {
        Ok(self)
    }
}

impl IntoStubMapping for &StubMapping {
    fn into_stub_mapping(self) -> Result<StubMapping, String> {
        Ok(self.clone())
    }
}

impl IntoStubMapping for rm_client::dsl::StubBuilder {
    fn into_stub_mapping(self) -> Result<StubMapping, String> {
        self.to_mapping().map_err(|error| error.to_string())
    }
}

impl IntoStubMapping for serde_json::Value {
    fn into_stub_mapping(self) -> Result<StubMapping, String> {
        StubMapping::from_json(&self).map_err(|error| error.to_string())
    }
}

/// A registered stub mapping that is removed when dropped.
///
/// Dropping the guard is best-effort: when no Tokio runtime is available the
/// in-process stub remains registered. Use [`StubGuard::remove`] for an
/// explicit asynchronous removal.
pub struct StubGuard {
    client: AdminClient,
    mapping: Result<StubMapping, String>,
    id: Option<Uuid>,
    armed: bool,
}

impl StubGuard {
    fn new(client: AdminClient, mapping: Result<StubMapping, String>) -> Self {
        Self {
            client,
            mapping,
            id: None,
            armed: true,
        }
    }

    /// Creates a guard for a mapping that will be registered when awaited.
    ///
    /// This is primarily useful for detached test helpers that hold a client
    /// without a running server handle.
    pub fn detached(client: AdminClient, mapping: impl IntoStubMapping) -> Self {
        Self::new(client, mapping.into_stub_mapping())
    }

    /// Returns the registered stub ID, when registration has completed.
    pub fn id(&self) -> Option<Uuid> {
        self.id
    }

    /// Registers the stub mapping on the server.
    pub async fn register(mut self) -> Result<Self, ClientError> {
        if self.id.is_none() {
            let mapping = self
                .mapping
                .as_ref()
                .map_err(|error| ClientError::Config(error.clone()))?;
            let created = self.client.create_stub(mapping).await?;
            self.id = Some(created.id);
        }
        Ok(self)
    }

    /// Removes the stub mapping from the server.
    pub async fn remove(mut self) -> Result<(), ClientError> {
        self.armed = false;
        if let Some(id) = self.id.take() {
            self.client.remove_stub(id).await?;
        }
        Ok(())
    }
}

impl std::fmt::Debug for StubGuard {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StubGuard")
            .field("id", &self.id)
            .field("registered", &self.id.is_some())
            .finish_non_exhaustive()
    }
}

impl IntoFuture for StubGuard {
    type Output = Result<StubGuard, ClientError>;
    type IntoFuture = Pin<Box<dyn std::future::Future<Output = Self::Output> + Send>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { self.register().await })
    }
}

impl Drop for StubGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(id) = self.id else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let client = self.client.clone();
        handle.spawn(async move {
            let _ = client.remove_stub(id).await;
        });
    }
}

#[cfg(unix)]
fn warn_loose_keystore_permissions(config: &RmockConfig) {
    use std::os::unix::fs::PermissionsExt as _;

    for path in [
        config.https_keystore.as_deref(),
        config.https_truststore.as_deref(),
        config.ca_keystore.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Ok(metadata) = std::fs::metadata(path) {
            let mode = metadata.permissions().mode();
            if mode & 0o077 != 0 {
                tracing::warn!(
                    path = %path.display(),
                    mode = %format!("{mode:o}"),
                    "keystore file is readable by group or others; restrict it to the server user"
                );
            }
        }
    }
}

#[cfg(not(unix))]
fn warn_loose_keystore_permissions(_config: &RmockConfig) {}

fn default_https_hosts(bind_address: IpAddr) -> Vec<String> {
    let mut hosts = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    if !bind_address.is_unspecified() && !bind_address.is_loopback() {
        hosts.push(bind_address.to_string());
    }
    hosts
}

struct RmockHandler {
    admin: AdminRouter,
    engine: Arc<StubEngine>,
    enable_stub_cors: bool,
    messaging: Arc<MessagingService>,
    websocket_idle_timeout: Duration,
    websocket_max_text_message_size: usize,
    websocket_max_binary_message_size: usize,
    request_logging_enabled: bool,
    print_all_network_traffic: bool,
    traffic_dump_limit: usize,
}

#[async_trait]
impl Handler for RmockHandler {
    async fn handle(&self, request: Request) -> Response {
        let path = request.path().as_str();
        if AdminRouter::is_admin_request_path(path) {
            return self.admin.handle(request).await;
        }

        let origin = request.header("origin").map(ToOwned::to_owned);
        if self.enable_stub_cors
            && request.method == rm_core::RequestMethod::options()
            && origin.is_some()
        {
            return stub_preflight(&request);
        }

        let requested_headers = request
            .header("access-control-request-headers")
            .map(ToOwned::to_owned);
        let started = Instant::now();
        let response = self.engine.serve(request.clone()).await;
        self.log_exchange(&request, &response, started.elapsed());
        if self.enable_stub_cors {
            return with_stub_cors(response, origin.as_deref(), requested_headers.as_deref());
        }
        response
    }

    async fn handle_with_upgrade(
        &self,
        request: Request,
        on_upgrade: Option<UpgradeRequest>,
    ) -> HandlerOutcome {
        let path = request.path().as_str();
        if AdminRouter::is_admin_request_path(path) {
            return HandlerOutcome::Response(self.admin.handle(request).await);
        }

        let origin = request.header("origin").map(ToOwned::to_owned);
        if self.enable_stub_cors
            && request.method == rm_core::RequestMethod::options()
            && origin.is_some()
        {
            return HandlerOutcome::Response(stub_preflight(&request));
        }

        let requested_headers = request
            .header("access-control-request-headers")
            .map(ToOwned::to_owned);
        let started = Instant::now();
        let mut response = self.engine.serve(request.clone()).await;
        self.log_exchange(&request, &response, started.elapsed());
        match response.channel {
            Some(rm_core::ChannelKind::WebSocket) => {
                self.open_websocket(&request, response, on_upgrade)
            }
            Some(rm_core::ChannelKind::Sse) => {
                if self.enable_stub_cors {
                    response =
                        with_stub_cors(response, origin.as_deref(), requested_headers.as_deref());
                }
                self.open_sse(&request, response)
            }
            None => {
                if self.enable_stub_cors {
                    response =
                        with_stub_cors(response, origin.as_deref(), requested_headers.as_deref());
                }
                HandlerOutcome::Response(response)
            }
        }
    }
}

impl RmockHandler {
    fn log_exchange(&self, request: &Request, response: &Response, elapsed: Duration) {
        if !self.request_logging_enabled && !self.print_all_network_traffic {
            return;
        }

        let matched = response.headers.get_first("Matched-Stub-Name").is_some();
        if response.status == 404 && !matched {
            tracing::warn!(
                target: "rmock::http",
                method = %request.method,
                path = %request.path_and_query.as_str(),
                status = response.status,
                elapsed_ms = elapsed.as_millis() as u64,
                "unmatched request"
            );
        } else if self.request_logging_enabled {
            tracing::info!(
                target: "rmock::http",
                method = %request.method,
                path = %request.path_and_query.as_str(),
                status = response.status,
                from_proxy = response.from_proxy,
                elapsed_ms = elapsed.as_millis() as u64,
                "request served"
            );
        }

        if self.print_all_network_traffic {
            tracing::warn!(
                "print-all-network-traffic is enabled; dumps may contain sensitive request or response data"
            );
            let mut head = String::new();
            head.push_str(&format!(
                "{} {} {}\n",
                request.method,
                request.path_and_query.as_str(),
                request.protocol.as_str()
            ));
            for (name, value) in redacted_header_pairs(&request.headers) {
                head.push_str(&format!("{name}: {value}\n"));
            }
            tracing::info!(
                target: "rmock::traffic",
                "{}",
                format_traffic_dump("request headers", head.as_bytes(), self.traffic_dump_limit)
            );
            if let Some(body) = entity_bytes(&request.body) {
                tracing::info!(
                    target: "rmock::traffic",
                    "{}",
                    format_traffic_dump("request body", &body, self.traffic_dump_limit)
                );
            }
            let mut response_head = format!("HTTP {}\n", response.status);
            for (name, value) in redacted_header_pairs(&response.headers) {
                response_head.push_str(&format!("{name}: {value}\n"));
            }
            tracing::info!(
                target: "rmock::traffic",
                "{}",
                format_traffic_dump(
                    "response headers",
                    response_head.as_bytes(),
                    self.traffic_dump_limit
                )
            );
            if let Some(body) = entity_bytes(&response.body) {
                tracing::info!(
                    target: "rmock::traffic",
                    "{}",
                    format_traffic_dump("response body", &body, self.traffic_dump_limit)
                );
            }
        }
    }

    fn open_websocket(
        &self,
        request: &Request,
        response: Response,
        on_upgrade: Option<UpgradeRequest>,
    ) -> HandlerOutcome {
        let Some(accept) = websocket_accept(request) else {
            return HandlerOutcome::Response(
                Response::new(400)
                    .with_body(rm_core::Entity::text("Invalid WebSocket upgrade request")),
            );
        };
        let Some(on_upgrade) = on_upgrade else {
            return HandlerOutcome::Response(
                Response::new(400)
                    .with_body(rm_core::Entity::text("Connection cannot be upgraded")),
            );
        };

        let (tx, rx) = mpsc::channel::<WsOutbound>(64);
        let session = Arc::new(TungsteniteWebSocketSession::new(tx));
        let channel: Arc<dyn rm_messaging::MessageChannel> =
            WebSocketMessageChannel::new(request.clone(), session.clone());
        if let Err(error) = self.messaging.register_channel(Arc::clone(&channel)) {
            tracing::warn!(%error, "failed to register WebSocket channel");
        }

        let messaging = Arc::clone(&self.messaging);
        let idle_timeout = self.websocket_idle_timeout;
        let max_text = self.websocket_max_text_message_size;
        let max_binary = self.websocket_max_binary_message_size;
        let config = websocket_config(max_text.max(max_binary));
        tokio::spawn(async move {
            let upgraded = match on_upgrade.await {
                Ok(upgraded) => upgraded,
                Err(error) => {
                    tracing::debug!(%error, "WebSocket upgrade failed");
                    session.mark_closed();
                    return;
                }
            };
            let stream = WebSocketStream::from_raw_socket(
                hyper_util::rt::TokioIo::new(upgraded),
                Role::Server,
                Some(config),
            )
            .await;
            run_websocket_session(
                stream,
                rx,
                channel,
                session,
                messaging,
                idle_timeout,
                max_text,
                max_binary,
            )
            .await;
        });

        let mut upgrade = Response::new(101)
            .with_header("Upgrade", "websocket")
            .with_header("Connection", "Upgrade")
            .with_header("Sec-WebSocket-Accept", accept);
        for header in response.headers.iter() {
            if header.name().eq_ignore_ascii_case("content-length")
                || header.name().eq_ignore_ascii_case("transfer-encoding")
                || header.name().eq_ignore_ascii_case("content-type")
            {
                continue;
            }
            for value in header.values() {
                upgrade.headers.append(header.name(), value.clone());
            }
        }
        if let Some(protocol) = request.header("sec-websocket-protocol")
            && let Some(first) = protocol.split(',').next().map(str::trim)
            && !first.is_empty()
        {
            upgrade
                .headers
                .insert("Sec-WebSocket-Protocol", first.to_owned());
        }
        HandlerOutcome::Response(upgrade)
    }

    fn open_sse(&self, request: &Request, response: Response) -> HandlerOutcome {
        let (channel, receiver) = SseMessageChannel::new(request.clone());
        if let Err(error) = self
            .messaging
            .register_channel(Arc::clone(&channel) as Arc<dyn rm_messaging::MessageChannel>)
        {
            tracing::warn!(%error, "failed to register SSE channel");
        }
        let mut headers = Headers::new();
        headers.insert("Content-Type", "text/event-stream");
        headers.insert("Cache-Control", "no-cache");
        for header in response.headers.iter() {
            if header.name().eq_ignore_ascii_case("content-length")
                || header.name().eq_ignore_ascii_case("transfer-encoding")
                || header.name().eq_ignore_ascii_case("content-type")
            {
                continue;
            }
            for value in header.values() {
                headers.append(header.name(), value.clone());
            }
        }
        let cleanup = SseCleanup {
            messaging: Arc::clone(&self.messaging),
            channel: Arc::clone(&channel),
        };
        let stream = SseBodyStream {
            receiver: std::sync::Mutex::new(Some(receiver)),
            _cleanup: cleanup,
        };
        HandlerOutcome::Streaming(StreamingResponse::from_fallible(200, headers, stream))
    }
}

fn websocket_config(max_message_size: usize) -> WebSocketConfig {
    let mut config = WebSocketConfig::default();
    config.max_message_size = Some(max_message_size);
    config.max_frame_size = Some(max_message_size);
    config
}

fn websocket_accept(request: &Request) -> Option<String> {
    if request.method != rm_core::RequestMethod::get() {
        return None;
    }
    let upgrade = request.header("upgrade")?;
    if !upgrade.eq_ignore_ascii_case("websocket") {
        return None;
    }
    let version = request.header("sec-websocket-version").unwrap_or("13");
    if version != "13" {
        return None;
    }
    let key = request.header("sec-websocket-key")?;
    let decoded = STANDARD.decode(key.trim()).ok()?;
    if decoded.len() != 16 {
        return None;
    }
    let mut hasher = Sha1::new();
    hasher.update(key.trim().as_bytes());
    hasher.update(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    Some(STANDARD.encode(hasher.finalize()))
}

enum WsOutbound {
    Message(Message),
    Close,
}

struct TungsteniteWebSocketSession {
    sender: std::sync::Mutex<Option<mpsc::Sender<WsOutbound>>>,
    open: std::sync::atomic::AtomicBool,
}

impl TungsteniteWebSocketSession {
    fn new(sender: mpsc::Sender<WsOutbound>) -> Self {
        Self {
            sender: std::sync::Mutex::new(Some(sender)),
            open: std::sync::atomic::AtomicBool::new(true),
        }
    }

    fn mark_closed(&self) {
        self.open.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait]
impl WebSocketSession for TungsteniteWebSocketSession {
    fn is_open(&self) -> bool {
        self.open.load(std::sync::atomic::Ordering::SeqCst)
    }

    async fn send_message(&self, message: Message) -> Result<(), rm_messaging::MessagingError> {
        if !self.is_open() {
            return Ok(());
        }
        let sender = self
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(sender) = sender else {
            return Ok(());
        };
        match tokio::time::timeout(
            Duration::from_secs(5),
            sender.send(WsOutbound::Message(message)),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                self.mark_closed();
                Ok(())
            }
            Err(_) => {
                self.mark_closed();
                Err(rm_messaging::MessagingError::Internal(
                    "timed out sending WebSocket message".to_owned(),
                ))
            }
        }
    }

    async fn close(&self) {
        self.mark_closed();
        if let Some(sender) = self
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            let _ = sender.try_send(WsOutbound::Close);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_websocket_session(
    mut stream: WebSocketStream<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    mut outbound: mpsc::Receiver<WsOutbound>,
    channel: Arc<dyn rm_messaging::MessageChannel>,
    session: Arc<TungsteniteWebSocketSession>,
    messaging: Arc<MessagingService>,
    idle_timeout: Duration,
    max_text: usize,
    max_binary: usize,
) {
    let mut shutdown = messaging.subscribe_shutdown();
    let idle_timeout = if idle_timeout.is_zero() {
        Duration::from_secs(60 * 60 * 24 * 365)
    } else {
        idle_timeout
    };
    let mut close_code = CloseCode::Normal;
    let mut close_reason = Utf8Bytes::from_static("closed");
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    break;
                }
            }
            outgoing = outbound.recv() => {
                match outgoing {
                    Some(WsOutbound::Message(message)) => {
                        if stream.send(to_ws_message(message)).await.is_err() {
                            break;
                        }
                    }
                    Some(WsOutbound::Close) | None => break,
                }
            }
            incoming = tokio::time::timeout(idle_timeout, stream.next()) => {
                match incoming {
                    Err(_) => {
                        close_code = CloseCode::Away;
                        close_reason = Utf8Bytes::from_static("idle timeout");
                        break;
                    }
                    Ok(None) => break,
                    Ok(Some(Err(error))) => {
                        tracing::debug!(%error, "WebSocket connection error");
                        break;
                    }
                    Ok(Some(Ok(message))) => {
                        match message {
                            WsMessage::Text(text) => {
                                if text.len() > max_text {
                                    close_code = CloseCode::Size;
                                    close_reason = Utf8Bytes::from_static("message too large");
                                    break;
                                }
                                let message = Message::text(text.as_str());
                                if let Err(error) = messaging.process_incoming(Arc::clone(&channel), message).await {
                                    tracing::warn!(%error, "failed to process WebSocket message");
                                }
                            }
                            WsMessage::Binary(data) => {
                                if data.len() > max_binary {
                                    close_code = CloseCode::Size;
                                    close_reason = Utf8Bytes::from_static("message too large");
                                    break;
                                }
                                let message = Message::binary(data.to_vec());
                                if let Err(error) = messaging.process_incoming(Arc::clone(&channel), message).await {
                                    tracing::warn!(%error, "failed to process WebSocket message");
                                }
                            }
                            WsMessage::Ping(payload) => {
                                let _ = stream.send(WsMessage::Pong(payload)).await;
                            }
                            WsMessage::Close(_) => break,
                            WsMessage::Pong(_) | WsMessage::Frame(_) => {}
                        }
                    }
                }
            }
        }
    }
    session.mark_closed();
    messaging.channels().remove(channel.id());
    let _ = stream
        .send(WsMessage::Close(Some(CloseFrame {
            code: close_code,
            reason: close_reason,
        })))
        .await;
    let _ = stream.close(None).await;
}

fn to_ws_message(message: Message) -> WsMessage {
    match message.body {
        rm_messaging::ResolvedBody::Binary(data) => WsMessage::Binary(bytes::Bytes::from(data)),
        rm_messaging::ResolvedBody::Empty => WsMessage::Text(Utf8Bytes::from_static("")),
        rm_messaging::ResolvedBody::Text(text) => WsMessage::Text(Utf8Bytes::from(text)),
        rm_messaging::ResolvedBody::Json(value) => {
            WsMessage::Text(Utf8Bytes::from(value.to_string()))
        }
    }
}

struct SseCleanup {
    messaging: Arc<MessagingService>,
    channel: Arc<SseMessageChannel>,
}

impl Drop for SseCleanup {
    fn drop(&mut self) {
        self.channel.mark_closed();
        self.messaging.channels().remove(self.channel.id());
    }
}

struct SseBodyStream {
    receiver: std::sync::Mutex<Option<mpsc::Receiver<bytes::Bytes>>>,
    _cleanup: SseCleanup,
}

impl Stream for SseBodyStream {
    type Item = Result<bytes::Bytes, rm_http::FaultError>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let mut receiver = self
            .receiver
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let polled = receiver.as_mut().map(|receiver| receiver.poll_recv(cx));
        match polled {
            Some(std::task::Poll::Ready(Some(bytes))) => std::task::Poll::Ready(Some(Ok(bytes))),
            Some(std::task::Poll::Ready(None)) => {
                *receiver = None;
                std::task::Poll::Ready(None)
            }
            Some(std::task::Poll::Pending) => std::task::Poll::Pending,
            None => std::task::Poll::Ready(None),
        }
    }
}

fn stub_preflight(request: &Request) -> Response {
    let mut response = Response::new(200);
    if let Some(origin) = request.header("origin") {
        response
            .headers
            .insert("Access-Control-Allow-Origin", origin);
        response.headers.insert("Vary", "Origin");
    }
    response.headers.insert(
        "Access-Control-Allow-Methods",
        "OPTIONS,GET,POST,PUT,PATCH,DELETE",
    );
    response.headers.insert(
        "Access-Control-Allow-Headers",
        request
            .header("access-control-request-headers")
            .unwrap_or("*"),
    );
    response
}

fn with_stub_cors(
    mut response: Response,
    origin: Option<&str>,
    requested_headers: Option<&str>,
) -> Response {
    if let Some(origin) = origin {
        response
            .headers
            .insert("Access-Control-Allow-Origin", origin);
        response.headers.insert("Vary", "Origin");
    } else if !response.headers.contains("Access-Control-Allow-Origin") {
        response.headers.insert("Access-Control-Allow-Origin", "*");
    }
    response.headers.insert(
        "Access-Control-Allow-Methods",
        "OPTIONS,GET,POST,PUT,PATCH,DELETE",
    );
    response.headers.insert(
        "Access-Control-Allow-Headers",
        requested_headers.unwrap_or("*"),
    );
    response
}

/// Builder for an embedded server.
struct ExtensionStopGuard {
    registry: Arc<ExtensionRegistry>,
    armed: bool,
}

impl ExtensionStopGuard {
    fn new(registry: Arc<ExtensionRegistry>) -> Self {
        Self {
            registry,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ExtensionStopGuard {
    fn drop(&mut self) {
        if self.armed {
            self.registry.stop_all();
        }
    }
}
struct TracingNotifier;

impl Notifier for TracingNotifier {
    fn info(&self, message: &str) {
        tracing::info!("{message}");
    }

    fn error(&self, message: &str, error: Option<&(dyn std::error::Error + 'static)>) {
        match error {
            Some(error) => tracing::error!("{message}: {error}"),
            None => tracing::error!("{message}"),
        }
    }
}

struct BuiltinExtension {
    name: rm_extension_api::ExtensionName,
}

impl BuiltinExtension {
    fn new(name: &str) -> Self {
        Self {
            name: rm_extension_api::ExtensionName::new(name).expect("built-in extension name"),
        }
    }
}

impl Extension for BuiltinExtension {
    fn name(&self) -> &rm_extension_api::ExtensionName {
        &self.name
    }
}

struct ExtensionHelperProvider(Arc<dyn Extension>);

impl TemplateHelperProvider for ExtensionHelperProvider {
    fn register(
        &self,
        handlebars: &mut rm_template::handlebars::Handlebars<'static>,
    ) -> Result<(), String> {
        match self.0.as_template_helper_provider() {
            Some(provider) => provider.register(handlebars),
            None => Ok(()),
        }
    }
}

struct ExtensionModelProvider(Arc<dyn Extension>);

impl TemplateModelProvider for ExtensionModelProvider {
    fn provide(
        &self,
        request: &rm_core::Request,
        definition: &rm_core::ResponseDefinition,
    ) -> Result<serde_json::Map<String, serde_json::Value>, rm_template::TemplateError> {
        let Some(provider) = self.0.as_template_model_data_provider() else {
            return Ok(serde_json::Map::new());
        };
        let mut event = rm_extension_api::ServeEvent::new(request.clone());
        event.response_definition = Some(definition.clone());
        event.was_matched = true;
        provider
            .provide(&event)
            .map_err(|error| rm_template::TemplateError::Configuration(error.to_string()))
    }
}

struct ExtensionMessageActionTransformer(Arc<dyn Extension>);

impl ExtensionMessageActionTransformer {
    fn new(extension: Arc<dyn Extension>) -> Self {
        Self(extension)
    }
}

impl MessageActionTransformer for ExtensionMessageActionTransformer {
    fn name(&self) -> &str {
        self.0.name().as_str()
    }

    fn apply_globally(&self) -> bool {
        self.0
            .as_message_action_transformer()
            .is_none_or(MessageActionTransformer::apply_globally)
    }

    fn transform(&self, action: MessageAction, context: &MessageActionContext) -> MessageAction {
        match self.0.as_message_action_transformer() {
            Some(transformer) => transformer.transform(action, context),
            None => action,
        }
    }
}

struct ExtensionChannelProviderDriver(Arc<dyn Extension>);

impl ExtensionChannelProviderDriver {
    fn new(extension: Arc<dyn Extension>) -> Self {
        Self(extension)
    }
}

#[async_trait]
impl ChannelProviderDriver for ExtensionChannelProviderDriver {
    fn driver_type(&self) -> &str {
        self.0
            .as_channel_provider_driver()
            .map_or("", ChannelProviderDriver::driver_type)
    }

    async fn create_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        sink: Arc<dyn InboundMessageSink>,
    ) -> Result<(), MessagingError> {
        match self.0.as_channel_provider_driver() {
            Some(driver) => driver.create_channel(provider, channel_name, sink).await,
            None => Err(MessagingError::Internal(
                "extension does not implement channel providers".to_owned(),
            )),
        }
    }

    async fn send(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError> {
        match self.0.as_channel_provider_driver() {
            Some(driver) => driver.send(provider, channel_name, message).await,
            None => Err(MessagingError::Internal(
                "extension does not implement channel providers".to_owned(),
            )),
        }
    }

    async fn delete_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
    ) -> Result<(), MessagingError> {
        match self.0.as_channel_provider_driver() {
            Some(driver) => driver.delete_channel(provider, channel_name).await,
            None => Err(MessagingError::Internal(
                "extension does not implement channel providers".to_owned(),
            )),
        }
    }

    fn message_validator(&self) -> Option<Arc<dyn rm_messaging::MessageValidator>> {
        self.0
            .as_channel_provider_driver()
            .and_then(ChannelProviderDriver::message_validator)
    }
}

fn validate_configured_extensions(
    config: &RmockConfig,
    registry: &ExtensionRegistry,
) -> Result<(), ServerError> {
    for name in &config.extensions {
        if !registry.contains(name) {
            return Err(ExtensionError::UnknownExtension(name.clone()).into());
        }
    }
    Ok(())
}

#[derive(Default)]
pub struct RmockServerBuilder {
    config: RmockConfig,
    tls_config: Option<Arc<ServerConfig>>,
    admin_request_filters: Vec<Arc<dyn AdminRequestFilter>>,
    stub_request_filters: Vec<Arc<dyn StubRequestFilter>>,
    recording_transformers: RecordingTransformers,
    extension_factories: Vec<Arc<dyn ExtensionFactory>>,
    extensions: Vec<Arc<dyn Extension>>,
}

impl std::fmt::Debug for RmockServerBuilder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RmockServerBuilder")
            .field("config", &self.config)
            .field("tls_config", &self.tls_config.is_some())
            .field("admin_request_filters", &self.admin_request_filters.len())
            .field("stub_request_filters", &self.stub_request_filters.len())
            .field("extension_factories", &self.extension_factories.len())
            .field("extensions", &self.extensions.len())
            .finish_non_exhaustive()
    }
}

impl RmockServerBuilder {
    /// Creates a builder with default configuration.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the full configuration.
    #[must_use]
    pub fn config(mut self, config: RmockConfig) -> Self {
        self.config = config;
        self
    }

    /// Mutates the configuration in place for settings without dedicated
    /// builder methods.
    #[must_use]
    pub fn configure(mut self, configure: impl FnOnce(&mut RmockConfig)) -> Self {
        configure(&mut self.config);
        self
    }

    /// Sets the HTTP port. `0` asks the OS for a free port.
    #[must_use]
    pub fn port(mut self, port: u16) -> Self {
        self.config.port = port;
        self
    }

    /// Alias for [`Self::port`].
    #[must_use]
    pub fn http_port(self, port: u16) -> Self {
        self.port(port)
    }

    /// Enables HTTPS on the supplied port. `0` asks the OS for a free port.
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

    /// Binds to `127.0.0.1`.
    #[must_use]
    pub fn bind_localhost(self) -> Self {
        self.bind_address(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST))
    }

    /// Sets the root directory for mappings, files and message mappings.
    #[must_use]
    pub fn root_dir(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config.root_dir = path.into();
        self
    }

    /// Sets an explicit `__files` directory.
    #[must_use]
    pub fn files_root(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config = self.config.clone().with_files_root(path.into());
        self
    }

    /// Enables or disables the plain HTTP listener.
    #[must_use]
    pub fn disable_http(mut self, disable: bool) -> Self {
        self.config.disable_http = disable;
        self
    }

    /// Enables response templating.
    #[must_use]
    pub fn templating_enabled(mut self, enabled: bool) -> Self {
        self.config.templating_enabled = enabled;
        self
    }

    /// Applies response templating to every response.
    #[must_use]
    pub fn global_response_templating(mut self, enabled: bool) -> Self {
        self.config.global_templating = enabled;
        self
    }

    /// Enables or disables the request journal.
    #[must_use]
    pub fn request_journal_enabled(mut self, enabled: bool) -> Self {
        self.config.request_journal_disabled = !enabled;
        self
    }

    /// Sets admin API authentication.
    #[must_use]
    pub fn admin_auth(mut self, auth: AdminAuth) -> Self {
        self.config.admin_auth = auth;
        self
    }

    /// Requires HTTPS for admin API requests.
    #[must_use]
    pub fn admin_require_https(mut self, require: bool) -> Self {
        self.config.admin_require_https = require;
        self
    }

    /// Enables browser proxying.
    #[must_use]
    pub fn browser_proxying_enabled(mut self, enabled: bool) -> Self {
        self.config.browser_proxying_enabled = enabled;
        self
    }

    /// Enables CORS headers on stub responses.
    #[must_use]
    pub fn enable_stub_cors(mut self, enabled: bool) -> Self {
        self.config.enable_stub_cors = enabled;
        self
    }

    /// Adds an explicitly configured extension name.
    #[must_use]
    pub fn extension_named(mut self, name: impl Into<String>) -> Self {
        self.config.extensions.push(name.into());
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

    /// Sets the HTTPS keystore.
    #[must_use]
    pub fn https_keystore(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config.https_keystore = Some(path.into());
        self
    }

    /// Sets the HTTPS keystore password.
    #[must_use]
    pub fn https_keystore_password(mut self, password: impl Into<rm_core::SecretString>) -> Self {
        self.config.https_keystore_password = password.into();
        self
    }

    /// Sets the HTTPS key manager password.
    #[must_use]
    pub fn key_manager_password(mut self, password: impl Into<rm_core::SecretString>) -> Self {
        self.config.key_manager_password = password.into();
        self
    }

    /// Sets the HTTPS keystore type.
    #[must_use]
    pub fn https_keystore_type(mut self, kind: rm_core::KeyStoreType) -> Self {
        self.config.https_keystore_type = kind;
        self
    }

    /// Sets the HTTPS truststore.
    #[must_use]
    pub fn https_truststore(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config.https_truststore = Some(path.into());
        self
    }

    /// Sets the HTTPS truststore password.
    #[must_use]
    pub fn https_truststore_password(mut self, password: impl Into<rm_core::SecretString>) -> Self {
        self.config.https_truststore_password = password.into();
        self
    }

    /// Sets the HTTPS truststore type.
    #[must_use]
    pub fn https_truststore_type(mut self, kind: rm_core::KeyStoreType) -> Self {
        self.config.https_truststore_type = kind;
        self
    }

    /// Requires client certificates on the HTTPS listener.
    #[must_use]
    pub fn require_client_auth(mut self, require: bool) -> Self {
        self.config.require_client_auth = require;
        self
    }

    /// Sets the CA keystore used for browser proxying.
    #[must_use]
    pub fn ca_keystore(mut self, path: impl Into<std::path::PathBuf>) -> Self {
        self.config.ca_keystore = Some(path.into());
        self
    }

    /// Sets the CA keystore password.
    #[must_use]
    pub fn ca_keystore_password(mut self, password: impl Into<rm_core::SecretString>) -> Self {
        self.config.ca_keystore_password = password.into();
        self
    }

    /// Sets the CA keystore type.
    #[must_use]
    pub fn ca_keystore_type(mut self, kind: rm_core::KeyStoreType) -> Self {
        self.config.ca_keystore_type = kind;
        self
    }

    /// Disables HTTP/2 over TLS.
    #[must_use]
    pub fn disable_http2_tls(mut self, disable: bool) -> Self {
        self.config.disable_http2_tls = disable;
        self
    }

    /// Trusts all upstream proxy targets, disabling TLS validation.
    #[must_use]
    pub fn trust_all_proxy_targets(mut self, trust: bool) -> Self {
        self.config.trust_all_proxy_targets = trust;
        self
    }

    /// Adds explicitly trusted upstream proxy targets.
    #[must_use]
    pub fn trusted_proxy_targets<I, S>(mut self, targets: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.config.trusted_proxy_targets = targets.into_iter().map(Into::into).collect();
        self
    }

    /// Enables or disables browser proxy pass-through.
    #[must_use]
    pub fn proxy_pass_through(mut self, pass_through: bool) -> Self {
        self.config.proxy_pass_through = pass_through;
        self
    }

    /// Sets the webhook thread pool size.
    #[must_use]
    pub fn webhook_threadpool_size(mut self, size: usize) -> Self {
        self.config.webhook_threadpool_size = size;
        self
    }

    /// Enables verbose logging.
    #[must_use]
    pub fn verbose(mut self, verbose: bool) -> Self {
        self.config.verbose = verbose;
        self
    }

    /// Enables or disables the startup banner.
    #[must_use]
    pub fn print_banner(mut self, print: bool) -> Self {
        self.config.print_banner = print;
        self
    }

    /// Sets the WebSocket idle timeout in milliseconds.
    #[must_use]
    pub fn websocket_idle_timeout_ms(mut self, milliseconds: u64) -> Self {
        self.config.websocket_idle_timeout_ms = milliseconds;
        self
    }

    /// Sets the maximum WebSocket text message size.
    #[must_use]
    pub fn websocket_max_text_message_size(mut self, bytes: usize) -> Self {
        self.config.websocket_max_text_message_size = bytes;
        self
    }

    /// Sets the maximum WebSocket binary message size.
    #[must_use]
    pub fn websocket_max_binary_message_size(mut self, bytes: usize) -> Self {
        self.config.websocket_max_binary_message_size = bytes;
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

    /// Sets the maximum number of cached response templates.
    #[must_use]
    pub fn max_template_cache_entries(mut self, entries: u64) -> Self {
        self.config.max_template_cache_entries = Some(entries);
        self
    }

    /// Sets the maximum number of request journal entries.
    #[must_use]
    pub fn max_request_journal_entries(mut self, entries: usize) -> Self {
        self.config.max_request_journal_entries = Some(entries);
        self
    }

    /// Sets the maximum logged response body size.
    #[must_use]
    pub fn logged_response_body_size_limit(mut self, bytes: usize) -> Self {
        self.config.logged_response_body_size_limit = Some(bytes);
        self
    }

    /// Disables gzip.
    #[must_use]
    pub fn disable_gzip(mut self, disable: bool) -> Self {
        self.config.disable_gzip = disable;
        self
    }

    /// Configures HTTP Basic admin authentication.
    #[must_use]
    pub fn admin_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.config.admin_auth = AdminAuth::basic(username, password);
        self
    }

    /// Configures token admin authentication.
    #[must_use]
    pub fn admin_token_auth(mut self, token: impl Into<String>) -> Self {
        self.config.admin_auth = AdminAuth::token(token);
        self
    }

    /// Configures single-header admin authentication.
    #[must_use]
    pub fn admin_header_auth(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.admin_auth = AdminAuth::header(name, value);
        self
    }

    /// Configures an upstream proxy.
    #[must_use]
    pub fn proxy_via(mut self, proxy: impl Into<String>) -> Self {
        self.config.proxy_via = Some(proxy.into());
        self
    }

    /// Adds an allowed upstream proxy target expression.
    #[must_use]
    pub fn allow_proxy_target(mut self, target: impl Into<String>) -> Self {
        self.config.allow_proxy_targets.push(target.into());
        self
    }

    /// Adds a denied upstream proxy target expression.
    #[must_use]
    pub fn deny_proxy_target(mut self, target: impl Into<String>) -> Self {
        self.config.deny_proxy_targets.push(target.into());
        self
    }

    /// Sets the TLS configuration used by the HTTPS listener.
    #[must_use]
    pub fn tls_config(mut self, config: Arc<ServerConfig>) -> Self {
        self.tls_config = Some(config);
        self
    }

    /// Adds an admin request filter.
    #[must_use]
    pub fn admin_request_filter(mut self, filter: Arc<dyn AdminRequestFilter>) -> Self {
        self.admin_request_filters.push(filter);
        self
    }

    /// Adds a stub request filter.
    #[must_use]
    pub fn stub_request_filter(mut self, filter: Arc<dyn StubRequestFilter>) -> Self {
        self.stub_request_filters.push(filter);
        self
    }

    /// Sets recording transformer hooks.
    #[must_use]
    pub fn recording_transformers(mut self, transformers: RecordingTransformers) -> Self {
        self.recording_transformers = transformers;
        self
    }

    /// Registers a native extension instance.
    #[must_use]
    pub fn extension(mut self, extension: Arc<dyn Extension>) -> Self {
        self.extensions.push(extension);
        self
    }

    /// Registers an extension factory evaluated at startup.
    #[must_use]
    pub fn extension_factory(mut self, factory: Arc<dyn ExtensionFactory>) -> Self {
        self.extension_factories.push(factory);
        self
    }

    /// Builds and starts the server.
    pub async fn start(self) -> Result<RmockServer, ServerError> {
        RmockServer::start_with_extensions(
            self.config,
            self.tls_config,
            self.admin_request_filters,
            self.stub_request_filters,
            self.recording_transformers,
            self.extension_factories,
            self.extensions,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::RmockServerBuilder;

    #[test]
    fn builder_has_defaults() {
        let builder = RmockServerBuilder::new();
        assert!(builder.tls_config.is_none());
    }
}
