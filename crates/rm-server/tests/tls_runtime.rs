// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{KeyStoreType, RmockConfig};
use rm_server::RmockServer;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

fn pem_encode(label: &str, der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let mut output = format!("-----BEGIN {label}-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        output.push_str(std::str::from_utf8(chunk).unwrap_or_default());
        output.push('\n');
    }
    output.push_str(&format!("-----END {label}-----\n"));
    output
}

fn test_tls_config() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let _ = rustls::crypto::ring::default_provider().install_default();

    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .expect("generate certificate");
    let certificate = certified.cert.der().clone();
    let certificate_bytes = certificate.as_ref().to_vec();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()));

    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("TLS config");
    config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];

    (Arc::new(config), certificate_bytes)
}

#[tokio::test]
async fn https_listener_negotiates_http2() {
    let (tls_config, certificate_bytes) = test_tls_config();

    let mut config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config");
    config.disable_http = true;
    config.https_port = Some(0);
    config.admin_require_https = true;

    let server = RmockServer::start_with_tls(config, Some(tls_config))
        .await
        .expect("server");
    let port = server.https_port().expect("HTTPS port");

    let certificate = reqwest::Certificate::from_der(&certificate_bytes).expect("certificate");
    let client = reqwest::Client::builder()
        .add_root_certificate(certificate)
        .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], port)))
        .build()
        .expect("client");

    let response = client
        .get(format!("https://localhost:{port}/__admin/health"))
        .send()
        .await
        .expect("request");

    assert_eq!(response.status(), 200);
    assert_eq!(response.version(), reqwest::Version::HTTP_2);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn https_listener_loads_a_configured_pem_keystore() {
    let certified = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()])
        .expect("generate certificate");
    let certificate = certified.cert.der().clone();
    let certificate_bytes = certificate.as_ref().to_vec();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.pem");
    let pem = format!(
        "{}{}",
        pem_encode("CERTIFICATE", certificate.as_ref()),
        pem_encode("PRIVATE KEY", &certified.key_pair.serialize_der()),
    );
    fs::write(&path, pem).expect("write pem");

    let mut config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .https_port(0)
        .https_keystore(&path)
        .https_keystore_type(KeyStoreType::Pem)
        .build()
        .expect("config");
    config.disable_http = true;
    config.admin_require_https = true;

    let server = RmockServer::start_with(config).await.expect("server");
    let port = server.https_port().expect("HTTPS port");

    let certificate = reqwest::Certificate::from_der(&certificate_bytes).expect("certificate");
    let client = reqwest::Client::builder()
        .add_root_certificate(certificate)
        .resolve("localhost", SocketAddr::from(([127, 0, 0, 1], port)))
        .build()
        .expect("client");

    let response = client
        .get(format!("https://localhost:{port}/__admin/health"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);

    server.stop().await.expect("stop");
}
