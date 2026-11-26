// SPDX-License-Identifier: Apache-2.0

use std::{net::IpAddr, sync::Arc, time::Duration};

use rm_core::config::{
    DEFAULT_BIND_ADDRESS, DEFAULT_MAX_HEADER_SIZE, DEFAULT_MAX_REQUEST_BODY_SIZE,
};
use rustls::ServerConfig;

use crate::browser_proxy::BrowserProxyRuntime;

/// Options for starting the HTTP runtime.
#[derive(Clone, Debug)]
pub struct HttpServerOptions {
    /// Address to bind.
    pub bind_address: IpAddr,
    /// HTTP port. `None` disables the plain listener.
    pub http_port: Option<u16>,
    /// HTTPS port. `None` disables the TLS listener.
    pub https_port: Option<u16>,
    /// TLS configuration for the HTTPS listener.
    pub tls_config: Option<Arc<ServerConfig>>,
    /// Maximum request body size.
    pub max_request_body_size: usize,
    /// Maximum HTTP/1 header buffer size.
    pub max_header_size: usize,
    /// Optional timeout for reading request headers.
    pub header_read_timeout: Option<Duration>,
    /// Disable HTTP/2 on cleartext connections.
    pub disable_http2_plain: bool,
    /// Time allowed for active connections to finish after shutdown.
    pub shutdown_timeout: Duration,
    /// Browser proxy runtime. When present, CONNECT requests are intercepted
    /// and HTTPS traffic is terminated with dynamically generated certificates.
    pub browser_proxy: Option<Arc<BrowserProxyRuntime>>,
}

impl Default for HttpServerOptions {
    fn default() -> Self {
        Self {
            bind_address: DEFAULT_BIND_ADDRESS,
            http_port: Some(8080),
            https_port: None,
            tls_config: None,
            max_request_body_size: DEFAULT_MAX_REQUEST_BODY_SIZE,
            max_header_size: DEFAULT_MAX_HEADER_SIZE,
            header_read_timeout: None,
            disable_http2_plain: false,
            shutdown_timeout: Duration::from_secs(10),
            browser_proxy: None,
        }
    }
}

impl HttpServerOptions {
    /// Validates listener and size options.
    pub fn validate(&self) -> Result<(), String> {
        if self.http_port.is_none() && self.https_port.is_none() {
            return Err("at least one of http_port or https_port must be enabled".to_owned());
        }
        if self.https_port.is_some() && self.tls_config.is_none() {
            return Err("https_port requires a TLS configuration".to_owned());
        }
        if let (Some(http), Some(https)) = (self.http_port, self.https_port)
            && http != 0
            && http == https
        {
            return Err("http_port and https_port must differ".to_owned());
        }
        if self.max_request_body_size == 0 {
            return Err("max_request_body_size must be greater than zero".to_owned());
        }
        if self.max_header_size < 8192 {
            return Err("max_header_size must be at least 8192 bytes".to_owned());
        }
        if self
            .header_read_timeout
            .is_some_and(|timeout| timeout.is_zero())
        {
            return Err("header_read_timeout must be greater than zero".to_owned());
        }
        if self.shutdown_timeout.is_zero() {
            return Err("shutdown_timeout must be greater than zero".to_owned());
        }
        Ok(())
    }
}
