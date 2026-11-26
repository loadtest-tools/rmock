// SPDX-License-Identifier: Apache-2.0

//! Browser proxy runtime: dynamic MITM certificates and CONNECT limits.

use std::{sync::Arc, time::Duration};

use rm_core::url::Host;
use rustls::{RootCertStore, ServerConfig};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::tls::{
    DynamicCertResolver, LeafCertCache, LeafKeyKind, TlsError, build_mitm_server_config,
};

/// Default time allowed for a client TLS handshake after CONNECT.
pub const DEFAULT_MITM_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Default maximum number of concurrent CONNECT tunnels.
pub const DEFAULT_MAX_CONCURRENT_CONNECTS: usize = 100;

/// Options for a browser proxy runtime.
#[derive(Clone, Debug)]
pub struct BrowserProxyOptions {
    /// Leaf certificate cache, including the CA used to sign leaves.
    pub cache: Arc<LeafCertCache>,
    /// Enable HTTP/2 over the intercepted TLS connection.
    pub enable_http2: bool,
    /// Client authentication roots, when the HTTPS listener requires a client
    /// certificate.
    pub client_auth_roots: Option<Arc<RootCertStore>>,
    /// Maximum number of concurrent CONNECT tunnels.
    pub max_concurrent_connects: usize,
    /// Time allowed for the client TLS handshake.
    pub handshake_timeout: Duration,
}

impl BrowserProxyOptions {
    /// Creates options with default limits.
    pub fn new(cache: Arc<LeafCertCache>) -> Self {
        Self {
            cache,
            enable_http2: true,
            client_auth_roots: None,
            max_concurrent_connects: DEFAULT_MAX_CONCURRENT_CONNECTS,
            handshake_timeout: DEFAULT_MITM_HANDSHAKE_TIMEOUT,
        }
    }
}

/// Runtime state shared by all browser proxy CONNECT handlers.
pub struct BrowserProxyRuntime {
    cache: Arc<LeafCertCache>,
    base_config: Arc<ServerConfig>,
    permits: Arc<Semaphore>,
    handshake_timeout: Duration,
}

impl std::fmt::Debug for BrowserProxyRuntime {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("BrowserProxyRuntime")
            .field("handshake_timeout", &self.handshake_timeout)
            .field("max_concurrent_connects", &self.permits.available_permits())
            .finish()
    }
}

impl BrowserProxyRuntime {
    /// Builds a browser proxy runtime.
    pub fn new(options: BrowserProxyOptions) -> Result<Self, TlsError> {
        let base_config = build_mitm_server_config(
            Arc::clone(&options.cache),
            options.client_auth_roots,
            options.enable_http2,
        )?;
        Ok(Self {
            cache: options.cache,
            base_config,
            permits: Arc::new(Semaphore::new(options.max_concurrent_connects.max(1))),
            handshake_timeout: options.handshake_timeout,
        })
    }

    /// Returns the CA certificate PEM.
    pub fn ca_pem(&self) -> Arc<str> {
        self.cache.ca_pem()
    }

    /// Returns the CA certificate DER.
    pub fn ca_der(&self) -> Vec<u8> {
        self.cache.ca_der()
    }

    /// Returns a per-CONNECT rustls configuration using `fallback_host` when
    /// the client does not send SNI.
    pub fn server_config(&self, fallback_host: &str) -> Arc<ServerConfig> {
        let mut config = (*self.base_config).clone();
        config.cert_resolver = Arc::new(DynamicCertResolver::new(
            Arc::clone(&self.cache),
            fallback_host,
            LeafKeyKind::Rsa2048,
        ));
        Arc::new(config)
    }

    /// Returns the handshake timeout.
    pub fn handshake_timeout(&self) -> Duration {
        self.handshake_timeout
    }

    /// Reserves a CONNECT slot, or returns `None` when the limit is reached.
    pub fn try_acquire(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.permits).try_acquire_owned().ok()
    }
}

/// Errors produced while parsing a CONNECT authority.
#[derive(Clone, Copy, Debug, Error, PartialEq, Eq)]
pub enum ConnectAuthorityError {
    /// The CONNECT request did not carry an authority.
    #[error("CONNECT requires an authority")]
    MissingAuthority,
    /// The authority did not include a port.
    #[error("CONNECT authority must include a port")]
    MissingPort,
    /// The port was zero.
    #[error("CONNECT authority has an invalid port")]
    InvalidPort,
    /// The host was not a valid host name or IP address.
    #[error("CONNECT authority has an invalid host")]
    InvalidHost,
}

/// Parses a CONNECT authority into a host and port.
pub fn parse_connect_authority(
    authority: &http::uri::Authority,
) -> Result<(String, u16), ConnectAuthorityError> {
    let host = authority.host();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    if host.is_empty() {
        return Err(ConnectAuthorityError::InvalidHost);
    }
    if host.parse::<std::net::IpAddr>().is_err() {
        Host::parse(host).map_err(|_| ConnectAuthorityError::InvalidHost)?;
    }
    let port = authority
        .port_u16()
        .ok_or(ConnectAuthorityError::MissingPort)?;
    if port == 0 {
        return Err(ConnectAuthorityError::InvalidPort);
    }
    Ok((host.to_owned(), port))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        BrowserProxyOptions, BrowserProxyRuntime, ConnectAuthorityError, parse_connect_authority,
    };
    use crate::tls::{CertificateAuthority, LeafCacheOptions, LeafCertCache};

    #[test]
    fn mitm_configuration_advertises_http2_unless_disabled() {
        let ca = Arc::new(CertificateAuthority::generate().expect("ca"));
        let cache = Arc::new(LeafCertCache::new(ca, LeafCacheOptions::default()));
        let runtime = BrowserProxyRuntime::new(BrowserProxyOptions::new(Arc::clone(&cache)))
            .expect("runtime");
        let config = runtime.server_config("example.test");
        assert_eq!(
            config.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()]
        );
        assert_eq!(config.send_tls13_tickets, 0);

        let mut options = BrowserProxyOptions::new(cache);
        options.enable_http2 = false;
        let runtime = BrowserProxyRuntime::new(options).expect("runtime");
        let config = runtime.server_config("example.test");
        assert_eq!(config.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    #[test]
    fn parses_ipv4_and_ipv6_authorities() {
        let (host, port) = parse_connect_authority(&"example.test:443".parse().expect("authority"))
            .expect("parsed");
        assert_eq!(host, "example.test");
        assert_eq!(port, 443);

        let (host, port) =
            parse_connect_authority(&"[::1]:8443".parse().expect("authority")).expect("parsed");
        assert_eq!(host, "::1");
        assert_eq!(port, 8443);
    }

    #[test]
    fn rejects_missing_port_and_zero_port() {
        assert_eq!(
            parse_connect_authority(&"example.test".parse().expect("authority")),
            Err(ConnectAuthorityError::MissingPort)
        );
        assert_eq!(
            parse_connect_authority(&"example.test:0".parse().expect("authority")),
            Err(ConnectAuthorityError::InvalidPort)
        );
    }
}
