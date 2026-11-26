// SPDX-License-Identifier: Apache-2.0

//! Command line interface for the standalone `rmock` server.

use std::{net::IpAddr, path::PathBuf, process::ExitCode, str::FromStr};

use clap::{CommandFactory, FromArgMatches, Parser};
use rm_core::{
    KeyStoreType, LogFormat, RmockConfig, TracingOptions, init_tracing_with,
    logging::redact_url_credentials, url::AbsoluteUrl,
};
use rm_server::RmockServer;

/// Version and build commit printed by `--version`.
pub const LONG_VERSION: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " (commit ",
    env!("RMOCK_GIT_COMMIT"),
    ")"
);

/// Builds the clap command so tools can render help and compare flags.
pub fn command() -> clap::Command {
    Cli::command()
        .version(LONG_VERSION)
        .long_version(LONG_VERSION)
}

#[derive(Parser)]
#[command(
    name = "rmock",
    about = "Rmock mock server implemented in Rust",
    long_about = None,
    after_help = ENV_HELP
)]
pub struct Cli {
    // ---------------------------------------------------------------- Listener
    /// The port number for the server to listen on (default: 8080). 0 for
    /// dynamic port selection.
    #[arg(long, env = "RMOCK_PORT", help_heading = "Listener")]
    pub port: Option<u16>,

    /// If this option is present Rmock will enable HTTPS on the specified
    /// port. -1 disables HTTPS (default: -1).
    #[arg(
        long,
        allow_hyphen_values = true,
        env = "RMOCK_HTTPS_PORT",
        help_heading = "Listener"
    )]
    pub https_port: Option<i32>,

    /// The IP address to listen on (default: 0.0.0.0).
    #[arg(long, env = "RMOCK_BIND_ADDRESS", help_heading = "Listener")]
    pub bind_address: Option<IpAddr>,

    /// Disable the default HTTP listener.
    #[arg(long, help_heading = "Listener")]
    pub disable_http: bool,

    /// Disable HTTP/2 on plain text (HTTP) connections.
    #[arg(long, help_heading = "Listener")]
    pub disable_http2_plain: bool,

    /// Disable HTTP/2 on TLS (HTTPS) connections.
    #[arg(long, help_heading = "Listener")]
    pub disable_http2_tls: bool,

    /// The number of container threads (default: 25).
    #[arg(long, help_heading = "Listener")]
    pub container_threads: Option<usize>,

    // ---------------------------------------------------------------- Timeouts
    /// The default global timeout in milliseconds (default: 300000).
    #[arg(long, help_heading = "Timeouts")]
    pub timeout: Option<u64>,

    /// Timeout in milliseconds for requests to proxy (default: 300000).
    #[arg(long, help_heading = "Timeouts")]
    pub proxy_timeout: Option<u64>,

    // --------------------------------------------------------------------- TLS
    /// Path to an alternative keystore for HTTPS.
    #[arg(long, help_heading = "TLS")]
    pub https_keystore: Option<PathBuf>,

    /// Password for the alternative keystore (default: password).
    #[arg(long, default_value = "password", help_heading = "TLS")]
    pub keystore_password: String,

    /// The HTTPS keystore type (default: JKS).
    #[arg(long, default_value = "JKS", value_parser = parse_keystore_type, help_heading = "TLS")]
    pub keystore_type: KeyStoreType,

    /// Key manager password for use with the alternative keystore
    /// (default: password).
    #[arg(long, default_value = "password", help_heading = "TLS")]
    pub key_manager_password: String,

    /// Path to an alternative truststore for HTTPS client certificates.
    #[arg(long, help_heading = "TLS")]
    pub https_truststore: Option<PathBuf>,

    /// Password for the truststore (default: password).
    #[arg(long, default_value = "password", help_heading = "TLS")]
    pub truststore_password: String,

    /// The HTTPS truststore type (default: JKS).
    #[arg(long, default_value = "JKS", value_parser = parse_keystore_type, help_heading = "TLS")]
    pub truststore_type: KeyStoreType,

    /// Make the server require a trusted client certificate.
    #[arg(long, help_heading = "TLS")]
    pub https_require_client_cert: bool,

    /// Allow Rmock to be set as a browser's proxy server.
    #[arg(long, alias = "browser-proxy", help_heading = "TLS")]
    pub enable_browser_proxying: bool,

    /// Path to an alternative CA keystore for browser proxying.
    #[arg(long, help_heading = "TLS")]
    pub ca_keystore: Option<PathBuf>,

    /// Password for the alternative CA keystore (default: password).
    #[arg(long, default_value = "password", help_heading = "TLS")]
    pub ca_keystore_password: String,

    /// Type of the alternative CA keystore (default: jks).
    #[arg(long, default_value = "jks", value_parser = parse_keystore_type, help_heading = "TLS")]
    pub ca_keystore_type: KeyStoreType,

    // ------------------------------------------------------------------- Proxy
    /// Create a proxy mapping for /* to the specified URL.
    #[arg(long, value_name = "URL", help_heading = "Proxy")]
    pub proxy_all: Option<String>,

    /// Specifies a proxy server to use when routing proxy mapped requests.
    #[arg(long, value_name = "URL", help_heading = "Proxy")]
    pub proxy_via: Option<String>,

    /// Transfer the original Host header from the client to the proxied
    /// service.
    #[arg(long, help_heading = "Proxy")]
    pub preserve_host_header: bool,

    /// Transfer the original User-Agent header from the client to the proxied
    /// service.
    #[arg(long, help_heading = "Proxy")]
    pub preserve_user_agent_proxy_header: bool,

    /// Trust all certificates presented by origins when browser proxying.
    #[arg(long, help_heading = "Proxy")]
    pub trust_all_proxy_targets: bool,

    /// Trust any certificate presented by this origin when browser proxying.
    #[arg(long, value_name = "HOST", help_heading = "Proxy")]
    pub trust_proxy_target: Vec<String>,

    /// Comma separated list of allowed proxy targets.
    #[arg(long, value_name = "TARGETS", help_heading = "Proxy")]
    pub allow_proxy_targets: Option<String>,

    /// Comma separated list of denied proxy targets.
    #[arg(long, value_name = "TARGETS", help_heading = "Proxy")]
    pub deny_proxy_targets: Option<String>,

    /// Flag to control browser proxy pass through.
    #[arg(long, value_name = "BOOLEAN", help_heading = "Proxy")]
    pub proxy_pass_through: Option<bool>,

    /// Maximum connections for the HTTP client (default: 1000).
    #[arg(long, help_heading = "Proxy")]
    pub max_http_client_connections: Option<usize>,

    /// Disable HTTP connection reuse (default: true).
    #[arg(
        long,
        default_value = "true",
        value_name = "BOOLEAN",
        help_heading = "Proxy"
    )]
    pub disable_connection_reuse: Option<bool>,

    /// Comma separated list of supported Accept-Encoding values when proxying.
    #[arg(long, value_name = "ENCODINGS", help_heading = "Proxy")]
    pub supported_proxy_encodings: Option<String>,

    // --------------------------------------------------------------- Recording
    /// Enable recording of all (non-admin) requests as mapping files.
    #[arg(long, help_heading = "Recording")]
    pub record_mappings: bool,

    /// Request headers to capture when recording through a proxy, comma
    /// separated.
    #[arg(long, value_name = "HEADERS", help_heading = "Recording")]
    pub match_headers: Option<String>,

    /// Specifies the path for storing recordings (parent for mappings and
    /// __files folders) (default: .).
    #[arg(
        long,
        default_value = ".",
        env = "RMOCK_ROOT_DIR",
        help_heading = "Recording"
    )]
    pub root_dir: PathBuf,

    /// Add a filename template for recorded mapping files.
    #[arg(long, value_name = "TEMPLATE", help_heading = "Recording")]
    pub filename_template: Option<String>,

    // -------------------------------------------------------------- Templating
    /// Preprocess all responses with Handlebars templates.
    #[arg(long, help_heading = "Templating")]
    pub global_response_templating: bool,

    /// Preprocess selected responses with Handlebars templates.
    #[arg(long, help_heading = "Templating")]
    pub local_response_templating: bool,

    /// Disable processing of responses with Handlebars templates.
    #[arg(long, help_heading = "Templating")]
    pub disable_response_templating: bool,

    /// The maximum number of cached response templates (default: 1000).
    /// Supplied without a value to disable the limit.
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "COUNT", help_heading = "Templating")]
    pub max_template_cache_entries: Option<String>,

    /// Comma separated case-insensitive regular expressions for permitted
    /// systemValue keys.
    #[arg(long, num_args = 0..=1, default_missing_value = "", value_name = "REGEX", help_heading = "Templating")]
    pub permitted_system_keys: Option<String>,

    // ----------------------------------------------------------------- Journal
    /// Disable the request journal.
    #[arg(long, help_heading = "Journal")]
    pub no_request_journal: bool,

    /// Maximum number of entries in the request journal.
    #[arg(long, help_heading = "Journal")]
    pub max_request_journal_entries: Option<usize>,

    /// Maximum response body size stored in the request journal.
    #[arg(long, help_heading = "Journal")]
    pub logged_response_body_size_limit: Option<usize>,

    // ---------------------------------------------------------------- Response
    /// Disable gzipping of request and response bodies.
    #[arg(long, help_heading = "Response")]
    pub disable_gzip: bool,

    /// Enable automatic sending of CORS headers with stub responses.
    #[arg(long, help_heading = "Response")]
    pub enable_stub_cors: bool,

    // --------------------------------------------------------------- Admin API
    /// Require HTTP Basic authentication for admin API calls in
    /// username:password format.
    #[arg(
        long,
        value_name = "USER:PASSWORD",
        conflicts_with_all = ["admin_api_token", "admin_api_single_header"],
        help_heading = "Admin API"
    )]
    pub admin_api_basic_auth: Option<String>,

    /// Require HTTPS to be used to access the admin API.
    #[arg(long, help_heading = "Admin API")]
    pub admin_api_require_https: bool,

    /// Protect the admin API with a bearer token (Rust extension).
    #[arg(
        long,
        value_name = "TOKEN",
        env = "RMOCK_ADMIN_API_TOKEN",
        hide_env_values = true,
        conflicts_with_all = ["admin_api_basic_auth", "admin_api_single_header"],
        help_heading = "Admin API"
    )]
    pub admin_api_token: Option<String>,

    /// Protect the admin API with a single header NAME:VALUE (Rust extension).
    #[arg(
        long,
        value_name = "NAME:VALUE",
        conflicts_with_all = ["admin_api_basic_auth", "admin_api_token"],
        help_heading = "Admin API"
    )]
    pub admin_api_single_header: Option<String>,

    // -------------------------------------------------------------- Extensions
    /// Matching and/or response transformer extension names, comma separated.
    #[arg(long, value_name = "NAMES", help_heading = "Extensions")]
    pub extensions: Option<String>,

    /// The size of the webhook thread pool (default: 10).
    #[arg(long, help_heading = "Extensions")]
    pub webhook_threadpool_size: Option<usize>,

    // ---------------------------------------------------------------- Messaging
    /// Idle timeout in milliseconds for WebSocket connections
    /// (default: 300000).
    #[arg(long, value_name = "MILLISECONDS", help_heading = "Messaging")]
    pub websocket_idle_timeout: Option<u64>,

    /// Maximum size in bytes for WebSocket text messages (default: 10485760).
    #[arg(long, value_name = "BYTES", help_heading = "Messaging")]
    pub websocket_max_text_message_size: Option<usize>,

    /// Maximum size in bytes for WebSocket binary messages
    /// (default: 10485760).
    #[arg(long, value_name = "BYTES", help_heading = "Messaging")]
    pub websocket_max_binary_message_size: Option<usize>,

    // ------------------------------------------------------------ Observability
    /// Log format: compact, json or pretty (default: compact).
    #[arg(
        long,
        default_value = "compact",
        env = "RMOCK_LOG_FORMAT",
        value_parser = parse_log_format,
        help_heading = "Observability"
    )]
    pub log_format: LogFormat,

    /// Enable verbose logging to stdout.
    #[arg(long, help_heading = "Observability")]
    pub verbose: bool,

    /// Print all raw incoming and outgoing network traffic to the console.
    #[arg(long, help_heading = "Observability")]
    pub print_all_network_traffic: bool,

    /// Disable logging of stub requests and responses.
    #[arg(long, help_heading = "Observability")]
    pub disable_request_logging: bool,

    // -------------------------------------------------------------------- Misc
    /// Disable the startup banner.
    #[arg(long, help_heading = "Misc")]
    pub disable_banner: bool,
}

const ENV_HELP: &str = "\
Environment:
  RMOCK_PORT                 HTTP port
  RMOCK_HTTPS_PORT           HTTPS port
  RMOCK_BIND_ADDRESS         Bind address
  RMOCK_ROOT_DIR             Root directory for mappings and __files
  RMOCK_ADMIN_API_TOKEN      Admin API bearer token
  RUST_LOG                      Tracing filter expression
  RMOCK_LOG_FORMAT           Log format when --log-format is not supplied
  RMOCK_GIT_COMMIT           Commit shown by --version (build time)

Precedence: command line > environment > defaults. Sensitive values are never
printed in help or logs.

Exit codes: 0 success, 1 configuration/startup error, 2 argument error.

Examples:
  rmock --port 8080 --root-dir ./rmock
  rmock --disable-http --https-port 8443 --https-keystore server.p12
  rmock --proxy-all https://api.example.test --record-mappings
  rmock --admin-api-basic-auth user:password
";

/// Parses arguments, starts the server, and maps failures to exit codes.
pub fn run() -> ExitCode {
    let matches = match command().try_get_matches() {
        Ok(matches) => matches,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(u8::try_from(code).unwrap_or(2));
        }
    };
    let cli = match Cli::from_arg_matches(&matches) {
        Ok(cli) => cli,
        Err(error) => {
            let code = error.exit_code();
            let _ = error.print();
            return ExitCode::from(u8::try_from(code).unwrap_or(2));
        }
    };

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(
            cli.container_threads
                .unwrap_or(rm_core::config::DEFAULT_CONTAINER_THREADS)
                .max(1),
        )
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("rmock: failed to create runtime: {error}");
            return ExitCode::from(1);
        }
    };

    match runtime.block_on(async_main(cli)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("rmock: {error}");
            ExitCode::from(1)
        }
    }
}

async fn async_main(cli: Cli) -> Result<(), String> {
    let (config, warnings) = build_config(&cli)?;

    init_tracing_with(TracingOptions::new(config.verbose).with_format(cli.log_format))
        .map_err(|error| error.to_string())?;

    for warning in warnings {
        tracing::warn!(target: "rmock", "{warning}");
    }

    if config.print_banner && !cli.disable_banner {
        print_banner();
    }

    ensure_root_dirs(&config).map_err(|error| {
        format!(
            "failed to prepare root directory {}: {error}",
            config.root_dir.display()
        )
    })?;

    tracing::info!(
        target: "rmock",
        version = rm_core::VERSION,
        commit = env!("RMOCK_GIT_COMMIT"),
        http_port = config.port,
        https_port = ?config.https_port,
        bind_address = %config.bind_address,
        root_dir = %config.root_dir.display(),
        "starting Rmock Rust port"
    );

    let server = RmockServer::start_with(config)
        .await
        .map_err(|error| error.to_string())?;

    if let Some(url) = &cli.proxy_all {
        add_proxy_mapping(&server, url).await?;
    }
    let recording = cli.record_mappings;
    if recording {
        start_recording(&server, &cli).await?;
    }

    if let Some(uri) = server.uri() {
        println!("Listening on {uri}");
    }
    if let Some(uri) = server.https_uri() {
        println!("Listening on {uri}");
    }
    tracing::info!(
        target: "rmock",
        http_port = server.http_port(),
        https_port = server.https_port(),
        "listeners ready"
    );

    wait_for_shutdown().await;
    tracing::info!(target: "rmock", "shutdown signal received; stopping server");

    if recording {
        match server.client().stop_recording().await {
            Ok(result) => {
                let mapping_count = result.mappings.len();
                tracing::info!(
                    target: "rmock",
                    mappings = mapping_count,
                    "recording snapshot saved"
                );
            }
            Err(error) => tracing::error!(target: "rmock", %error, "failed to stop recording"),
        }
    }

    server.stop().await.map_err(|error| error.to_string())?;
    tracing::info!(target: "rmock", "server stopped");
    Ok(())
}

fn build_config(cli: &Cli) -> Result<(RmockConfig, Vec<String>), String> {
    let mut warnings = Vec::new();

    if cli.port.is_some() && cli.disable_http {
        return Err(
            "the HTTP listener can't have a port set and be disabled at the same time".to_owned(),
        );
    }
    if cli.disable_http && cli.https_port.unwrap_or(-1) < 0 {
        return Err("HTTPS must be enabled if HTTP is not".to_owned());
    }
    if cli.record_mappings && cli.no_request_journal {
        return Err("request journal must be enabled to record stubs".to_owned());
    }

    if cli.trust_all_proxy_targets {
        warnings.push(
            "--trust-all-proxy-targets disables upstream certificate validation; use only for testing"
                .to_owned(),
        );
    }

    if let Some(template) = &cli.filename_template {
        if !template.contains("{{") || !template.contains("}}") {
            return Err("format for filename template should contain a handlebar value".to_owned());
        }
        if template.contains('/') || template.contains('\\') {
            return Err("filename template must not contain path separators".to_owned());
        }
    }

    let mut builder = RmockConfig::builder()
        .port(cli.port.unwrap_or(rm_core::config::DEFAULT_PORT))
        .bind_address(
            cli.bind_address
                .unwrap_or(rm_core::config::DEFAULT_BIND_ADDRESS),
        )
        .root_dir(cli.root_dir.clone())
        .container_threads(
            cli.container_threads
                .unwrap_or(rm_core::config::DEFAULT_CONTAINER_THREADS),
        )
        .global_timeout_ms(cli.timeout.unwrap_or(rm_core::config::DEFAULT_TIMEOUT_MS))
        .proxy_timeout_ms(
            cli.proxy_timeout
                .unwrap_or(rm_core::config::DEFAULT_TIMEOUT_MS),
        )
        .disable_http(cli.disable_http)
        .disable_http2_plain(cli.disable_http2_plain)
        .disable_http2_tls(cli.disable_http2_tls)
        .templating_enabled(!cli.disable_response_templating)
        .global_templating(cli.global_response_templating)
        .disable_gzip(cli.disable_gzip)
        .enable_stub_cors(cli.enable_stub_cors)
        .request_journal_enabled(!cli.no_request_journal)
        .request_logging_enabled(!cli.disable_request_logging)
        .print_all_network_traffic(cli.print_all_network_traffic)
        .verbose(cli.verbose)
        .print_banner(!cli.disable_banner)
        .https_keystore_password(cli.keystore_password.clone())
        .key_manager_password(cli.key_manager_password.clone())
        .https_keystore_type(cli.keystore_type)
        .https_truststore_password(cli.truststore_password.clone())
        .https_truststore_type(cli.truststore_type)
        .require_client_auth(cli.https_require_client_cert)
        .ca_keystore_password(cli.ca_keystore_password.clone())
        .ca_keystore_type(cli.ca_keystore_type)
        .browser_proxying_enabled(cli.enable_browser_proxying)
        .trust_all_proxy_targets(cli.trust_all_proxy_targets)
        .webhook_threadpool_size(
            cli.webhook_threadpool_size
                .unwrap_or(rm_core::config::DEFAULT_WEBHOOK_THREADPOOL_SIZE),
        )
        .websocket_idle_timeout_ms(
            cli.websocket_idle_timeout
                .unwrap_or(rm_core::config::DEFAULT_WEBSOCKET_IDLE_TIMEOUT_MS),
        )
        .websocket_max_text_message_size(
            cli.websocket_max_text_message_size
                .unwrap_or(rm_core::config::DEFAULT_WEBSOCKET_MAX_TEXT_MESSAGE_SIZE),
        )
        .websocket_max_binary_message_size(
            cli.websocket_max_binary_message_size
                .unwrap_or(rm_core::config::DEFAULT_WEBSOCKET_MAX_BINARY_MESSAGE_SIZE),
        );

    if cli.local_response_templating {
        builder = builder.templating_enabled(true);
    }
    if cli.disable_response_templating {
        builder = builder.templating_enabled(false);
    }

    match cli.https_port {
        Some(-1) | None => {}
        Some(port) if (0..=u16::MAX as i32).contains(&port) => {
            builder = builder.https_port(port as u16);
        }
        Some(port) => {
            return Err(format!(
                "--https-port must be between -1 and 65535, got {port}"
            ));
        }
    }

    if let Some(path) = &cli.https_keystore {
        builder = builder.https_keystore(path);
    }
    if let Some(path) = &cli.https_truststore {
        builder = builder.https_truststore(path);
    }
    if let Some(path) = &cli.ca_keystore {
        builder = builder.ca_keystore(path);
    }

    if let Some(encodings) = &cli.supported_proxy_encodings {
        builder = builder.supported_proxy_encodings(split_list(encodings));
    }
    if let Some(proxy) = &cli.proxy_via {
        builder = builder.proxy_via(proxy);
    }
    builder = builder
        .preserve_host_header(cli.preserve_host_header)
        .preserve_user_agent_proxy_header(cli.preserve_user_agent_proxy_header);

    if let Some(url) = &cli.proxy_all {
        let parsed = AbsoluteUrl::parse(url.clone())
            .map_err(|error| format!("invalid --proxy-all URL '{url}': {error}"))?;
        let host = parsed.host().as_str().to_owned();
        let host_header = match parsed.port() {
            Some(port) => format!("{host}:{}", port.get()),
            None => host,
        };
        builder = builder.proxy_host_header(host_header);
    }
    if !cli.trust_proxy_target.is_empty() {
        builder = builder.trusted_proxy_targets(cli.trust_proxy_target.iter().cloned());
    }
    if let Some(targets) = &cli.allow_proxy_targets {
        builder = builder.allow_proxy_targets(split_list(targets));
    }
    if let Some(targets) = &cli.deny_proxy_targets {
        builder = builder.deny_proxy_targets(split_list(targets));
    }
    if let Some(pass_through) = cli.proxy_pass_through {
        builder = builder.proxy_pass_through(pass_through);
    }
    if let Some(connections) = cli.max_http_client_connections {
        builder = builder.max_http_client_connections(connections);
    }
    if let Some(disable) = cli.disable_connection_reuse {
        builder = builder.connection_reuse_enabled(!disable);
    }

    if let Some(entries) = &cli.max_template_cache_entries
        && !entries.is_empty()
    {
        let entries = entries
            .parse::<u64>()
            .map_err(|_| format!("invalid --max-template-cache-entries: {entries}"))?;
        builder = builder.max_template_cache_entries(entries);
    }
    if let Some(keys) = &cli.permitted_system_keys {
        builder = builder.permitted_system_keys(split_list(keys));
    }
    if let Some(entries) = cli.max_request_journal_entries {
        builder = builder.max_request_journal_entries(entries);
    }
    if let Some(limit) = cli.logged_response_body_size_limit {
        builder = builder.logged_response_body_size_limit(limit);
    }
    if let Some(template) = &cli.filename_template {
        builder = builder.filename_template(template);
    }
    if let Some(names) = &cli.extensions {
        builder = builder.extensions(split_list(names));
    }

    if let Some(credentials) = &cli.admin_api_basic_auth {
        let Some((username, password)) = credentials.split_once(':') else {
            return Err("--admin-api-basic-auth must use the USER:PASSWORD format".to_owned());
        };
        builder = builder.admin_basic_auth(username, password);
    }
    if let Some(token) = &cli.admin_api_token {
        builder = builder.admin_token_auth(token);
    }
    if let Some(header) = &cli.admin_api_single_header {
        let Some((name, value)) = header.split_once(':') else {
            return Err("--admin-api-single-header must use the NAME:VALUE format".to_owned());
        };
        builder = builder.admin_header_auth(name.trim(), value.trim());
    }
    builder = builder.admin_require_https(cli.admin_api_require_https);

    let config = builder.build().map_err(|error| error.to_string())?;
    Ok((config, warnings))
}

fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

fn parse_keystore_type(value: &str) -> Result<KeyStoreType, String> {
    KeyStoreType::from_str(value)
}

fn parse_log_format(value: &str) -> Result<LogFormat, String> {
    LogFormat::from_str(value)
}

fn ensure_root_dirs(config: &RmockConfig) -> std::io::Result<()> {
    std::fs::create_dir_all(config.mappings_root())?;
    std::fs::create_dir_all(config.files_root())?;
    std::fs::create_dir_all(config.message_mappings_root())?;
    Ok(())
}

async fn add_proxy_mapping(server: &RmockServer, url: &str) -> Result<(), String> {
    use rm_client::dsl::{any, proxy_base_url, url_pattern};

    let mapping = any(url_pattern(".*"))
        .priority(10)
        .will_return(proxy_base_url(url))
        .to_mapping()
        .map_err(|error| format!("failed to build proxy mapping: {error}"))?;
    server
        .client()
        .create_stub(&mapping)
        .await
        .map_err(|error| format!("failed to register --proxy-all mapping: {error}"))?;
    tracing::info!(
        target: "rmock",
        proxy_url = %redact_url_credentials(url),
        "proxy-all mapping registered"
    );
    Ok(())
}

async fn start_recording(server: &RmockServer, cli: &Cli) -> Result<(), String> {
    let mut spec = rm_client::RecordSpec::default()
        .persist(true)
        .repeats_as_scenarios(false)
        .extract_body_criteria(0, 0);
    if let Some(target) = &cli.proxy_all {
        spec = spec.target_base_url(target);
    }
    if let Some(headers) = &cli.match_headers {
        for header in split_list(headers) {
            spec = spec.capture_header(header, false);
        }
    }
    server
        .client()
        .start_recording(&spec)
        .await
        .map_err(|error| format!("failed to start recording: {error}"))?;
    tracing::info!(target: "rmock", "recording started");
    Ok(())
}

fn print_banner() {
    println!("Rmock Rust port {}", rm_core::VERSION);
    println!("API mocking server");
}

async fn wait_for_shutdown() {
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    tokio::spawn(async move {
        let mut first = true;
        loop {
            wait_for_signal().await;
            if first {
                first = false;
                if tx.send(()).await.is_err() {
                    return;
                }
            } else {
                tracing::warn!(target: "rmock", "second shutdown signal; exiting immediately");
                std::process::exit(130);
            }
        }
    });
    let _ = rx.recv().await;
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};

        let mut terminate = match signal(SignalKind::terminate()) {
            Ok(signal) => Some(signal),
            Err(_) => None,
        };
        let mut interrupt = match signal(SignalKind::interrupt()) {
            Ok(signal) => Some(signal),
            Err(_) => None,
        };
        match (interrupt.as_mut(), terminate.as_mut()) {
            (Some(interrupt), Some(terminate)) => {
                tokio::select! {
                    _ = interrupt.recv() => {}
                    _ = terminate.recv() => {}
                }
            }
            (Some(interrupt), None) => {
                let _ = interrupt.recv().await;
            }
            (None, Some(terminate)) => {
                let _ = terminate.recv().await;
            }
            (None, None) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Blocks forever in a fresh runtime until a shutdown signal arrives.
///
/// Primarily useful for integration tests that exercise signal handling.
pub fn block_until_signal() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(wait_for_shutdown());
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::Cli;

    fn parse<const N: usize>(args: [&str; N]) -> Cli {
        Cli::try_parse_from(args).expect("arguments should parse")
    }

    #[test]
    fn parses_defaults() {
        let cli = parse(["rmock"]);
        assert_eq!(cli.port, None);
        assert!(cli.bind_address.is_none());
        assert_eq!(cli.root_dir, std::path::PathBuf::from("."));
        assert!(!cli.verbose);
        assert!(!cli.disable_http);
    }

    #[test]
    fn parses_listener_flags() {
        let cli = parse([
            "rmock",
            "--port",
            "0",
            "--https-port",
            "8443",
            "--bind-address",
            "127.0.0.1",
            "--disable-http2-plain",
            "--disable-http2-tls",
            "--container-threads",
            "4",
        ]);
        assert_eq!(cli.port, Some(0));
        assert_eq!(cli.https_port, Some(8443));
        assert_eq!(cli.bind_address.unwrap().to_string(), "127.0.0.1");
        assert!(cli.disable_http2_plain);
        assert!(cli.disable_http2_tls);
        assert_eq!(cli.container_threads, Some(4));
    }

    #[test]
    fn parses_proxy_and_recording_flags() {
        let cli = parse([
            "rmock",
            "--proxy-all",
            "https://example.test/api",
            "--proxy-via",
            "http://proxy.test:3128",
            "--preserve-host-header",
            "--preserve-user-agent-proxy-header",
            "--trust-proxy-target",
            "one",
            "--trust-proxy-target",
            "two",
            "--allow-proxy-targets",
            "10.0.0.0/8,*.example.test",
            "--deny-proxy-targets",
            "metadata.google.internal",
            "--proxy-pass-through",
            "false",
            "--max-http-client-connections",
            "50",
            "--disable-connection-reuse",
            "false",
            "--supported-proxy-encodings",
            "gzip,br",
            "--record-mappings",
            "--match-headers",
            "X-Test,Accept",
            "--filename-template",
            "{{{method}}}-{{{url}}}.json",
        ]);
        assert_eq!(cli.proxy_all.as_deref(), Some("https://example.test/api"));
        assert!(cli.preserve_host_header);
        assert_eq!(cli.trust_proxy_target, vec!["one", "two"]);
        assert_eq!(
            cli.allow_proxy_targets.as_deref(),
            Some("10.0.0.0/8,*.example.test")
        );
        assert_eq!(cli.proxy_pass_through, Some(false));
        assert_eq!(cli.max_http_client_connections, Some(50));
        assert_eq!(cli.disable_connection_reuse, Some(false));
        assert!(cli.record_mappings);
        assert_eq!(cli.match_headers.as_deref(), Some("X-Test,Accept"));
    }

    #[test]
    fn parses_journal_and_response_flags() {
        let cli = parse([
            "rmock",
            "--no-request-journal",
            "--max-request-journal-entries",
            "100",
            "--logged-response-body-size-limit",
            "2048",
            "--disable-gzip",
            "--enable-stub-cors",
        ]);
        assert!(cli.no_request_journal);
        assert_eq!(cli.max_request_journal_entries, Some(100));
        assert_eq!(cli.logged_response_body_size_limit, Some(2048));
        assert!(cli.disable_gzip);
        assert!(cli.enable_stub_cors);
    }

    #[test]
    fn parses_optional_template_values() {
        let cli = parse([
            "rmock",
            "--max-template-cache-entries",
            "--permitted-system-keys",
            "rmock.*,allowed.*",
        ]);
        assert_eq!(cli.max_template_cache_entries.as_deref(), Some(""));
        assert_eq!(
            cli.permitted_system_keys.as_deref(),
            Some("rmock.*,allowed.*")
        );
    }

    #[test]
    fn rejects_unknown_flags() {
        let error = match Cli::try_parse_from(["rmock", "--not-a-flag"]) {
            Ok(_) => panic!("unknown flag should not parse"),
            Err(error) => error,
        };
        assert_eq!(error.exit_code(), 2);
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn rejects_invalid_values() {
        for args in [
            vec!["rmock", "--port", "not-a-port"],
            vec!["rmock", "--keystore-type", "der"],
        ] {
            assert!(Cli::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn defaults_resolve_to_expected_values() {
        let cli = parse(["rmock"]);
        let (config, warnings) = super::build_config(&cli).expect("config");
        assert_eq!(config.port, rm_core::config::DEFAULT_PORT);
        assert_eq!(
            config.container_threads,
            rm_core::config::DEFAULT_CONTAINER_THREADS
        );
        assert_eq!(
            config.global_timeout_ms,
            rm_core::config::DEFAULT_TIMEOUT_MS
        );
        assert_eq!(config.proxy_timeout_ms, rm_core::config::DEFAULT_TIMEOUT_MS);
        assert_eq!(
            config.max_http_client_connections,
            rm_core::config::DEFAULT_MAX_HTTP_CONNECTIONS
        );
        assert!(config.disable_connection_reuse);
        assert_eq!(config.websocket_idle_timeout_ms, 300_000);
        assert!(warnings.is_empty());
    }
}
