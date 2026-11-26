// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    net::{IpAddr, Ipv4Addr},
    path::Path,
    sync::Arc,
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rcgen::CertificateParams;
use rm_core::{Entity, KeyStoreType, Request, Response, RmockConfig};
use rm_http::{Handler, HttpServerOptions, ServerHandle};
use rm_server::RmockServer;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

struct Upstream;

#[async_trait]
impl Handler for Upstream {
    async fn handle(&self, request: Request) -> Response {
        Response::new(200).with_body(Entity::text(format!(
            "upstream:{}:{}",
            request.method.as_str(),
            request.path().as_str()
        )))
    }
}

fn upstream_tls() -> (Arc<rustls::ServerConfig>, Vec<u8>) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let mut params = CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
        .expect("params");
    params.distinguished_name = rcgen::DistinguishedName::new();
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "localhost");
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
    let certificate = params.self_signed(&key).expect("certificate");
    let cert_der = certificate.der().to_vec();
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der())),
        )
        .expect("config");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    (Arc::new(config), cert_der)
}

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

async fn start_upstream() -> (String, u16, ServerHandle, Vec<u8>) {
    let (tls_config, cert_der) = upstream_tls();
    let handle = rm_http::start(
        HttpServerOptions {
            http_port: None,
            https_port: Some(0),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            tls_config: Some(tls_config),
            ..HttpServerOptions::default()
        },
        Arc::new(Upstream),
    )
    .await
    .expect("upstream");
    let port = handle.https_port().expect("port");
    (format!("https://localhost:{port}"), port, handle, cert_der)
}

fn base_config(dir: &Path) -> RmockConfig {
    RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .browser_proxying_enabled(true)
        .ca_keystore(dir.join("ca-keystore.jks"))
        .build()
        .expect("config")
}

async fn start_proxy(dir: &Path, configure: impl FnOnce(&mut RmockConfig)) -> RmockServer {
    let mut config = base_config(dir);
    configure(&mut config);
    RmockServer::start_with(config).await.expect("proxy")
}

fn proxy_client(proxy_url: &str, ca_pem: &str) -> reqwest::Client {
    reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(proxy_url).expect("proxy"))
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).expect("ca"))
        .build()
        .expect("client")
}

async fn read_until_headers(stream: &mut TcpStream) -> String {
    let mut response = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        let read = stream.read(&mut byte).await.expect("read");
        if read == 0 {
            break;
        }
        response.push(byte[0]);
        if response.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&response).into_owned()
}

#[tokio::test]
async fn mitm_passes_through_https() {
    let (upstream_url, _, upstream, _) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |config| {
        config.trust_all_proxy_targets = true;
    })
    .await;
    let proxy_url = proxy.uri().expect("proxy url");
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy_url, &ca_pem);

    let response = client
        .get(format!("{upstream_url}/hello?x=1"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.expect("body"), "upstream:GET:/hello");

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_supports_a_specific_trusted_target() {
    let (upstream_url, _, upstream, _) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |config| {
        config.trusted_proxy_targets = vec!["localhost".to_owned()];
    })
    .await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy.uri().expect("url"), &ca_pem);

    let response = client
        .get(format!("{upstream_url}/trusted"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.text().await.expect("body"),
        "upstream:GET:/trusted"
    );

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_reports_untrusted_upstream_tls_as_500() {
    let (upstream_url, _, upstream, _) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |_| {}).await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy.uri().expect("url"), &ca_pem);

    let response = client
        .get(format!("{upstream_url}/untrusted"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 500);
    let body = response.text().await.expect("body");
    assert!(
        body.contains("SSL failure trying to make a proxied request"),
        "{body}"
    );

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_denies_prohibited_targets() {
    let (upstream_url, _, upstream, _) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |config| {
        config.trust_all_proxy_targets = true;
        config.deny_proxy_targets = vec!["127.0.0.1".to_owned()];
    })
    .await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy.uri().expect("url"), &ca_pem);

    let response = client
        .get(format!("{upstream_url}/denied"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 500);
    assert_eq!(
        response.text().await.expect("body"),
        "The target proxy address is denied in Rmock's configuration."
    );

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_supports_ip_targets_without_sni() {
    let (_, upstream_port, upstream, _) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |config| {
        config.trust_all_proxy_targets = true;
    })
    .await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy.uri().expect("url"), &ca_pem);

    let response = client
        .get(format!("https://127.0.0.1:{upstream_port}/ip"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.expect("body"), "upstream:GET:/ip");

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_trusts_an_explicit_upstream_truststore() {
    let (upstream_url, _, upstream, cert_der) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");
    let trust_path = dir.path().join("upstream-trust.pem");
    fs::write(&trust_path, pem_encode("CERTIFICATE", &cert_der)).expect("truststore");
    let proxy = start_proxy(dir.path(), |config| {
        config.https_truststore = Some(trust_path);
        config.https_truststore_type = KeyStoreType::Pem;
    })
    .await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let client = proxy_client(&proxy.uri().expect("url"), &ca_pem);

    let response = client
        .get(format!("{upstream_url}/truststore"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.text().await.expect("body"),
        "upstream:GET:/truststore"
    );

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn mitm_requires_a_client_certificate_when_configured() {
    let (upstream_url, _, upstream, upstream_cert) = start_upstream().await;
    let dir = tempfile::tempdir().expect("tempdir");

    let ca_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("ca key");
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        rcgen::KeyUsagePurpose::KeyCertSign,
        rcgen::KeyUsagePurpose::CrlSign,
    ];
    let ca_cert = ca_params.self_signed(&ca_key).expect("ca");
    let client_key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
    let mut client_params =
        CertificateParams::new(vec!["rmock-client".to_owned()]).expect("client params");
    client_params.distinguished_name = rcgen::DistinguishedName::new();
    client_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "rmock-client");
    let client_cert = client_params
        .signed_by(&client_key, &ca_cert, &ca_key)
        .expect("client cert");

    let trust_path = dir.path().join("client-trust.pem");
    fs::write(
        &trust_path,
        format!(
            "{}{}",
            pem_encode("CERTIFICATE", ca_cert.der().as_ref()),
            pem_encode("CERTIFICATE", &upstream_cert),
        ),
    )
    .expect("truststore");
    let identity_pem = format!(
        "{}{}{}",
        pem_encode("CERTIFICATE", client_cert.der().as_ref()),
        pem_encode("CERTIFICATE", ca_cert.der().as_ref()),
        pem_encode("PRIVATE KEY", &client_key.serialize_der()),
    );

    let proxy = start_proxy(dir.path(), |config| {
        config.https_truststore = Some(trust_path);
        config.https_truststore_type = KeyStoreType::Pem;
        config.require_client_auth = true;
    })
    .await;
    let ca_pem = proxy.ca_certificate_pem().expect("ca pem");
    let url = format!("{upstream_url}/client-auth");

    let without_identity = proxy_client(&proxy.uri().expect("url"), &ca_pem);
    assert!(
        without_identity.get(&url).send().await.is_err(),
        "request without a client certificate must fail"
    );

    let identity = reqwest::Identity::from_pem(identity_pem.as_bytes()).expect("identity");
    let with_identity = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(proxy.uri().expect("url")).expect("proxy"))
        .add_root_certificate(reqwest::Certificate::from_pem(ca_pem.as_bytes()).expect("ca"))
        .identity(identity)
        .build()
        .expect("client");
    let response = with_identity
        .get(&url)
        .send()
        .await
        .expect("request with client certificate");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.text().await.expect("body"),
        "upstream:GET:/client-auth"
    );

    proxy.stop().await.expect("proxy");
    upstream.shutdown().await.expect("upstream");
}

#[tokio::test]
async fn malformed_connect_returns_400() {
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |_| {}).await;
    let port = proxy.http_port().expect("port");

    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect");
    stream
        .write_all(b"CONNECT localhost HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .await
        .expect("write");
    let response = read_until_headers(&mut stream).await;
    assert!(response.starts_with("HTTP/1.1 400"), "{response}");

    proxy.stop().await.expect("proxy");
}

#[tokio::test]
async fn ca_certificate_endpoint_serves_pem() {
    let dir = tempfile::tempdir().expect("tempdir");
    let proxy = start_proxy(dir.path(), |_| {}).await;
    let port = proxy.http_port().expect("port");
    let client = reqwest::Client::new();

    let response = client
        .get(format!(
            "http://127.0.0.1:{port}/__admin/certs/rmock-ca.crt"
        ))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("application/x-pem-file")
    );
    let body = response.text().await.expect("body");
    assert!(body.starts_with("-----BEGIN CERTIFICATE-----"));
    assert!(body.contains("-----END CERTIFICATE-----"));
    assert!(!body.contains("PRIVATE KEY"));

    proxy.stop().await.expect("proxy");
}

#[tokio::test]
async fn ca_certificate_endpoint_is_500_when_browser_proxying_is_disabled() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config");
    let server = RmockServer::start_with(config).await.expect("server");
    let port = server.http_port().expect("port");
    let response = reqwest::get(format!(
        "http://127.0.0.1:{port}/__admin/certs/rmock-ca.crt"
    ))
    .await
    .expect("request");
    assert_eq!(response.status(), 500);
    server.stop().await.expect("stop");
}
