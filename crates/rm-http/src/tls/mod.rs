// SPDX-License-Identifier: Apache-2.0

//! TLS material loading and rustls configuration for the HTTPS listener, the
//! MITM proxy and upstream proxy clients.

mod ca;
mod keystore;

use std::sync::Arc;

use rm_core::NetworkAddressRules;
use rustls::{
    ClientConfig, Error as RustlsError, RootCertStore, ServerConfig, SignatureScheme,
    client::{
        WebPkiServerVerifier,
        danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    },
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::{ParsedCertificate, WebPkiClientVerifier},
};

pub use ca::{
    CaKeyStoreSettings, CertificateAuthority, DEFAULT_LEAF_CACHE_ENTRIES, DEFAULT_LEAF_CACHE_TTL,
    DynamicCertResolver, LeafCacheOptions, LeafCertCache, LeafKeyKind, default_ca_keystore_path,
    encode_pem_mime, generate_self_signed_material, load_or_generate_ca,
};
pub use keystore::{
    KeyStoreSettings, LoadedKeyMaterial, TlsError, load_explicit_root_store, load_key_material,
    load_root_store,
};

/// Builds a rustls server configuration for the HTTPS listener.
pub fn build_server_config(
    material: LoadedKeyMaterial,
    roots: Option<Arc<RootCertStore>>,
    require_client_auth: bool,
    disable_http2_tls: bool,
) -> Result<Arc<ServerConfig>, TlsError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsError::Configuration(error.to_string()))?;

    let builder = if require_client_auth {
        let roots = roots.ok_or(TlsError::ClientAuthWithoutTrustStore)?;
        let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider)
            .build()
            .map_err(|error| TlsError::Configuration(error.to_string()))?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };

    let mut config = builder
        .with_single_cert(material.cert_chain, material.private_key)
        .map_err(|error| TlsError::Configuration(error.to_string()))?;
    config.alpn_protocols = alpn_protocols(!disable_http2_tls);
    Ok(Arc::new(config))
}

/// Builds the base rustls configuration used by the MITM listener.
///
/// The certificate resolver is replaced per CONNECT with the CONNECT authority
/// as fallback. Client authentication settings mirror the HTTPS listener.
pub fn build_mitm_server_config(
    cache: Arc<LeafCertCache>,
    roots: Option<Arc<RootCertStore>>,
    enable_http2: bool,
) -> Result<Arc<ServerConfig>, TlsError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsError::Configuration(error.to_string()))?;

    let builder = if let Some(roots) = roots {
        let verifier = WebPkiClientVerifier::builder_with_provider(roots, provider)
            .build()
            .map_err(|error| TlsError::Configuration(error.to_string()))?;
        builder.with_client_cert_verifier(verifier)
    } else {
        builder.with_no_client_auth()
    };

    let resolver = Arc::new(DynamicCertResolver::new(
        cache,
        String::new(),
        LeafKeyKind::Rsa2048,
    ));
    let mut config = builder.with_cert_resolver(resolver);
    config.alpn_protocols = alpn_protocols(enable_http2);
    // Leaf certificates vary per SNI, so TLS tickets must not be shared
    // between intercepted hosts.
    config.session_storage = Arc::new(rustls::server::NoServerSessionStorage {});
    config.send_tls13_tickets = 0;
    Ok(Arc::new(config))
}

/// Builds a rustls client configuration used for proxied upstream requests.
///
/// Hostname verification is always enabled except when `trust_all` is set.
/// Hosts listed in `trusted` skip chain validation but still require a
/// matching subject alternative name.
pub fn build_client_config(
    roots: Arc<RootCertStore>,
    trust_all: bool,
    trusted: &[String],
) -> Result<Arc<ClientConfig>, TlsError> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::clone(&roots), provider.clone())
        .build()
        .map_err(|error| TlsError::Configuration(error.to_string()))?;
    let trusted_rules = NetworkAddressRules::from_expressions(
        trusted.iter().map(String::as_str),
        Vec::<&str>::new(),
    )
    .map_err(|error| TlsError::Configuration(error.to_string()))?;
    let verifier = Arc::new(ProxyCertVerifier {
        inner,
        trust_all,
        trusted: trusted_rules,
        has_trusted: !trusted.is_empty(),
    });

    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| TlsError::Configuration(error.to_string()))?
        .with_root_certificates((*roots).clone())
        .with_no_client_auth();
    config.dangerous().set_certificate_verifier(verifier);
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}

fn alpn_protocols(enable_http2: bool) -> Vec<Vec<u8>> {
    if enable_http2 {
        vec![b"h2".to_vec(), b"http/1.1".to_vec()]
    } else {
        vec![b"http/1.1".to_vec()]
    }
}

#[derive(Debug)]
struct ProxyCertVerifier {
    inner: Arc<WebPkiServerVerifier>,
    trust_all: bool,
    trusted: NetworkAddressRules,
    has_trusted: bool,
}

impl ServerCertVerifier for ProxyCertVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, RustlsError> {
        if self.trust_all {
            return Ok(ServerCertVerified::assertion());
        }

        if self.has_trusted && self.is_trusted(server_name) {
            let certificate = ParsedCertificate::try_from(end_entity)?;
            rustls::client::verify_server_name(&certificate, server_name)?;
            return Ok(ServerCertVerified::assertion());
        }

        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, RustlsError> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

impl ProxyCertVerifier {
    fn is_trusted(&self, server_name: &ServerName<'_>) -> bool {
        match server_name {
            ServerName::DnsName(name) => self.trusted.is_allowed(name.as_ref()),
            ServerName::IpAddress(address) => {
                let address = match address {
                    rustls::pki_types::IpAddr::V4(address) => {
                        std::net::IpAddr::V4((*address).into())
                    }
                    rustls::pki_types::IpAddr::V6(address) => {
                        std::net::IpAddr::V6((*address).into())
                    }
                };
                self.trusted.is_allowed(&address.to_string())
            }
            _ => false,
        }
    }
}
