// SPDX-License-Identifier: Apache-2.0

use std::{
    fs,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::Path,
    sync::Arc,
    time::SystemTime,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rcgen::{
    BasicConstraints, CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose,
    PKCS_ECDSA_P256_SHA256,
};
use rm_core::{Entity, KeyStoreType, Request, Response};
use rm_http::{
    Handler, HttpServerOptions,
    tls::{KeyStoreSettings, build_server_config, load_explicit_root_store, load_key_material},
};
use rustls::{
    ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, ServerName},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};
use tokio_rustls::TlsConnector;

struct OkHandler;

#[async_trait::async_trait]
impl Handler for OkHandler {
    async fn handle(&self, request: Request) -> Response {
        Response::new(200).with_body(Entity::text(format!(
            "{} {}",
            request.protocol.as_str(),
            request.path().as_str()
        )))
    }
}

struct ServerMaterial {
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    cert_chain: Vec<Vec<u8>>,
}

fn ecdsa_key() -> KeyPair {
    KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256).expect("key")
}

fn self_signed(hosts: &[&str], ca: bool) -> (ServerMaterial, KeyPair, rcgen::Certificate) {
    let key = ecdsa_key();
    let mut params = CertificateParams::new(
        hosts
            .iter()
            .map(|host| (*host).to_owned())
            .collect::<Vec<_>>(),
    )
    .expect("params");
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, hosts[0]);
    if ca {
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    }
    let certificate = params.self_signed(&key).expect("certificate");
    let der = certificate.der().to_vec();
    let key_der = key.serialize_der();
    (
        ServerMaterial {
            cert_der: der.clone(),
            key_der: key_der.clone(),
            cert_chain: vec![der],
        },
        key,
        certificate,
    )
}

fn signed_leaf(hosts: &[&str], ca: &rcgen::Certificate, ca_key: &KeyPair) -> ServerMaterial {
    let key = ecdsa_key();
    let mut params = CertificateParams::new(
        hosts
            .iter()
            .map(|host| (*host).to_owned())
            .collect::<Vec<_>>(),
    )
    .expect("params");
    params.distinguished_name = rcgen::DistinguishedName::new();
    params.distinguished_name.push(DnType::CommonName, hosts[0]);
    let certificate = params.signed_by(&key, ca, ca_key).expect("leaf");
    let der = certificate.der().to_vec();
    ServerMaterial {
        cert_der: der.clone(),
        key_der: key.serialize_der(),
        cert_chain: vec![der, ca.der().to_vec()],
    }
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

fn write_keystore(path: &Path, kind: KeyStoreType, material: &ServerMaterial, password: &str) {
    match kind {
        KeyStoreType::Pem => {
            let mut contents = pem_encode("PRIVATE KEY", &material.key_der);
            for cert in &material.cert_chain {
                contents.push_str(&pem_encode("CERTIFICATE", cert));
            }
            fs::write(path, contents).expect("write pem");
        }
        KeyStoreType::Jks => {
            let mut store = jks::KeyStore::with_options(jks::KeyStoreOptions {
                min_password_len: 0,
                ..jks::KeyStoreOptions::default()
            });
            store
                .set_private_key_entry(
                    "rmock",
                    jks::PrivateKeyEntry {
                        creation_time: SystemTime::now(),
                        private_key: material.key_der.clone(),
                        certificate_chain: material
                            .cert_chain
                            .iter()
                            .cloned()
                            .map(|content| jks::Certificate {
                                cert_type: "X509".to_owned(),
                                content,
                            })
                            .collect(),
                    },
                    password.as_bytes(),
                )
                .expect("jks entry");
            let file = fs::File::create(path).expect("create jks");
            store.store(file, password.as_bytes()).expect("write jks");
        }
        KeyStoreType::Pkcs12 => {
            let mut store = p12_keystore::KeyStore::new();
            let key = p12_keystore::PrivateKey::from_der(&material.key_der).expect("key");
            let certs = material
                .cert_chain
                .iter()
                .map(|cert| p12_keystore::Certificate::from_der(cert).expect("cert"))
                .collect::<Vec<_>>();
            store.add_entry(
                "rmock",
                p12_keystore::KeyStoreEntry::PrivateKeyChain(p12_keystore::PrivateKeyChain::new(
                    "rmock", key, certs,
                )),
            );
            let encoded = store.writer(password).write().expect("write p12");
            fs::write(path, encoded).expect("write pkcs12");
        }
    }
}

fn write_truststore(path: &Path, kind: KeyStoreType, certs: &[Vec<u8>], password: &str) {
    match kind {
        KeyStoreType::Pem => {
            let mut contents = String::new();
            for cert in certs {
                contents.push_str(&pem_encode("CERTIFICATE", cert));
            }
            fs::write(path, contents).expect("write pem truststore");
        }
        KeyStoreType::Jks => {
            let mut store = jks::KeyStore::with_options(jks::KeyStoreOptions {
                min_password_len: 0,
                ..jks::KeyStoreOptions::default()
            });
            for (index, cert) in certs.iter().enumerate() {
                store
                    .set_trusted_certificate_entry(
                        &format!("ca-{index}"),
                        jks::TrustedCertificateEntry {
                            creation_time: SystemTime::now(),
                            certificate: jks::Certificate {
                                cert_type: "X509".to_owned(),
                                content: cert.clone(),
                            },
                        },
                    )
                    .expect("jks trust entry");
            }
            let file = fs::File::create(path).expect("create jks");
            store.store(file, password.as_bytes()).expect("write jks");
        }
        KeyStoreType::Pkcs12 => {
            let mut store = p12_keystore::KeyStore::new();
            for (index, cert) in certs.iter().enumerate() {
                store.add_entry(
                    &format!("ca-{index}"),
                    p12_keystore::KeyStoreEntry::Certificate(
                        p12_keystore::Certificate::from_der(cert).expect("cert"),
                    ),
                );
            }
            let encoded = store.writer(password).write().expect("write p12");
            fs::write(path, encoded).expect("write pkcs12");
        }
    }
}

async fn start_tls_server(
    material: &ServerMaterial,
    require_client_auth: bool,
    disable_h2: bool,
) -> (Arc<ServerConfig>, u16, rm_http::ServerHandle) {
    let tls = build_server_config(
        rm_http::tls::LoadedKeyMaterial {
            cert_chain: material
                .cert_chain
                .iter()
                .cloned()
                .map(CertificateDer::from)
                .collect(),
            private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(material.key_der.clone())),
        },
        None,
        require_client_auth,
        disable_h2,
    )
    .expect("tls config");
    let handle = rm_http::start(
        HttpServerOptions {
            http_port: None,
            https_port: Some(0),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            tls_config: Some(Arc::clone(&tls)),
            ..HttpServerOptions::default()
        },
        Arc::new(OkHandler),
    )
    .await
    .expect("server");
    let port = handle.https_port().expect("https port");
    (tls, port, handle)
}

fn client_config(
    roots: Vec<Vec<u8>>,
    versions: Option<&[&'static rustls::SupportedProtocolVersion]>,
    alpn: Vec<Vec<u8>>,
    client_auth: Option<(Vec<Vec<u8>>, Vec<u8>)>,
) -> Arc<ClientConfig> {
    let mut store = RootCertStore::empty();
    for cert in roots {
        store.add(CertificateDer::from(cert)).expect("root");
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(versions.unwrap_or(rustls::DEFAULT_VERSIONS))
        .expect("versions")
        .with_root_certificates(store);
    let mut config = match client_auth {
        Some((chain, key)) => builder
            .with_client_auth_cert(
                chain.into_iter().map(CertificateDer::from).collect(),
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key)),
            )
            .expect("client auth"),
        None => builder.with_no_client_auth(),
    };
    config.alpn_protocols = alpn;
    Arc::new(config)
}

async fn handshake(
    port: u16,
    config: Arc<ClientConfig>,
) -> Result<tokio_rustls::client::TlsStream<TcpStream>, std::io::Error> {
    let connector = TlsConnector::from(config);
    let stream = TcpStream::connect(SocketAddr::from(([127, 0, 0, 1], port)))
        .await
        .expect("connect");
    let name = ServerName::try_from("localhost").expect("name");
    connector
        .connect(name, stream)
        .await
        .map_err(std::io::Error::other)
}

async fn read_http(stream: &mut tokio_rustls::client::TlsStream<TcpStream>) -> String {
    stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    String::from_utf8_lossy(&response).into_owned()
}

async fn assert_rejected(port: u16, config: Arc<ClientConfig>) {
    let Ok(mut stream) = handshake(port, config).await else {
        return;
    };
    let _ = stream
        .write_all(b"GET /ping HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await;
    let mut response = Vec::new();
    let _ = stream.read_to_end(&mut response).await;
    let text = String::from_utf8_lossy(&response);
    assert!(
        !text.starts_with("HTTP/1.1 200"),
        "request unexpectedly succeeded: {text}"
    );
}

#[tokio::test]
async fn https_listener_supports_pem_jks_and_pkcs12() {
    let (material, _, _) = self_signed(&["localhost"], false);
    let dir = tempfile::tempdir().expect("tempdir");
    for (kind, name) in [
        (KeyStoreType::Pem, "server.pem"),
        (KeyStoreType::Jks, "server.jks"),
        (KeyStoreType::Pkcs12, "server.p12"),
    ] {
        let path = dir.path().join(name);
        write_keystore(&path, kind, &material, "password");
        let settings = KeyStoreSettings::new(&path, "password", kind);
        let loaded = load_key_material(&settings).expect("load");
        let tls = build_server_config(loaded, None, false, false).expect("tls");
        let handle = rm_http::start(
            HttpServerOptions {
                http_port: None,
                https_port: Some(0),
                bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                tls_config: Some(tls),
                ..HttpServerOptions::default()
            },
            Arc::new(OkHandler),
        )
        .await
        .expect("server");
        let port = handle.https_port().expect("port");
        let config = client_config(
            vec![material.cert_der.clone()],
            None,
            vec![b"http/1.1".to_vec()],
            None,
        );
        let mut stream = handshake(port, config).await.expect("handshake");
        let response = read_http(&mut stream).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{kind:?}: {response}");
        handle.shutdown().await.expect("shutdown");
    }
}

#[tokio::test]
async fn https_listener_rejects_wrong_password_and_missing_file() {
    let (material, _, _) = self_signed(&["localhost"], false);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.jks");
    write_keystore(&path, KeyStoreType::Jks, &material, "password");

    let wrong = KeyStoreSettings::new(&path, "super-secret", KeyStoreType::Jks);
    let error = load_key_material(&wrong).expect_err("wrong password");
    let message = error.to_string();
    assert!(message.contains("wrong password"), "{message}");
    assert!(
        !message.contains("super-secret"),
        "must not echo the password"
    );

    let missing = KeyStoreSettings::new(
        dir.path().join("missing.jks"),
        "password",
        KeyStoreType::Jks,
    );
    assert!(load_key_material(&missing).is_err());
}

#[tokio::test]
async fn negotiates_tls12_tls13_and_alpn() {
    let (material, _, _) = self_signed(&["localhost"], false);
    let (_, port, handle) = start_tls_server(&material, false, false).await;

    let tls13 = client_config(
        vec![material.cert_der.clone()],
        Some(&[&rustls::version::TLS13]),
        vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        None,
    );
    let stream = handshake(port, tls13).await.expect("tls13");
    {
        let (_, session) = stream.get_ref();
        assert_eq!(
            session.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_3)
        );
        assert_eq!(session.alpn_protocol(), Some(&b"h2"[..]));
    }
    drop(stream);

    let tls12 = client_config(
        vec![material.cert_der.clone()],
        Some(&[&rustls::version::TLS12]),
        vec![b"http/1.1".to_vec()],
        None,
    );
    let stream = handshake(port, tls12).await.expect("tls12");
    {
        let (_, session) = stream.get_ref();
        assert_eq!(
            session.protocol_version(),
            Some(rustls::ProtocolVersion::TLSv1_2)
        );
        assert_eq!(session.alpn_protocol(), Some(&b"http/1.1"[..]));
    }
    drop(stream);
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn disable_http2_tls_restricts_alpn() {
    let (material, _, _) = self_signed(&["localhost"], false);
    let (_, port, handle) = start_tls_server(&material, false, true).await;
    let config = client_config(
        vec![material.cert_der.clone()],
        None,
        vec![b"h2".to_vec(), b"http/1.1".to_vec()],
        None,
    );
    let stream = handshake(port, config).await.expect("handshake");
    {
        let (_, session) = stream.get_ref();
        assert_eq!(session.alpn_protocol(), Some(&b"http/1.1"[..]));
    }
    drop(stream);
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn client_auth_requires_a_trusted_certificate() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (ca_material, ca_key, ca_cert) = self_signed(&["test-client-ca"], true);
    let (other_ca_material, other_ca_key, other_ca_cert) = self_signed(&["other-ca"], true);
    let server = signed_leaf(&["localhost"], &ca_cert, &ca_key);
    let client = signed_leaf(&["client"], &ca_cert, &ca_key);
    let wrong_client = signed_leaf(&["client"], &other_ca_cert, &other_ca_key);

    let trust_path = dir.path().join("truststore.jks");
    write_truststore(
        &trust_path,
        KeyStoreType::Jks,
        std::slice::from_ref(&ca_material.cert_der),
        "password",
    );
    let roots = load_explicit_root_store(&KeyStoreSettings::new(
        &trust_path,
        "password",
        KeyStoreType::Jks,
    ))
    .expect("roots");
    let tls = build_server_config(
        rm_http::tls::LoadedKeyMaterial {
            cert_chain: server
                .cert_chain
                .iter()
                .cloned()
                .map(CertificateDer::from)
                .collect(),
            private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(server.key_der.clone())),
        },
        Some(roots),
        true,
        false,
    )
    .expect("tls");
    let handle = rm_http::start(
        HttpServerOptions {
            http_port: None,
            https_port: Some(0),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            tls_config: Some(tls),
            ..HttpServerOptions::default()
        },
        Arc::new(OkHandler),
    )
    .await
    .expect("server");
    let port = handle.https_port().expect("port");

    let no_client = client_config(
        vec![ca_material.cert_der.clone()],
        None,
        vec![b"http/1.1".to_vec()],
        None,
    );
    assert_rejected(port, no_client).await;

    let wrong = client_config(
        vec![ca_material.cert_der.clone()],
        None,
        vec![b"http/1.1".to_vec()],
        Some((
            vec![
                wrong_client.cert_der.clone(),
                other_ca_material.cert_der.clone(),
            ],
            wrong_client.key_der.clone(),
        )),
    );
    assert_rejected(port, wrong).await;

    let valid = client_config(
        vec![ca_material.cert_der.clone()],
        None,
        vec![b"http/1.1".to_vec()],
        Some((
            vec![client.cert_der.clone(), ca_material.cert_der.clone()],
            client.key_der.clone(),
        )),
    );
    let mut stream = handshake(port, valid).await.expect("valid client cert");
    let response = read_http(&mut stream).await;
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    handle.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn missing_ca_reports_clear_error() {
    let error = build_server_config(
        rm_http::tls::LoadedKeyMaterial {
            cert_chain: vec![CertificateDer::from(vec![0_u8; 1])],
            private_key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(vec![0_u8; 1])),
        },
        None,
        true,
        false,
    )
    .expect_err("client auth without truststore");
    assert!(error.to_string().contains("requires an HTTPS truststore"));
}

#[tokio::test]
async fn jks_supports_a_separate_key_manager_password() {
    let (material, _, _) = self_signed(&["localhost"], false);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("server.jks");
    let mut store = jks::KeyStore::with_options(jks::KeyStoreOptions {
        min_password_len: 0,
        ..jks::KeyStoreOptions::default()
    });
    store
        .set_private_key_entry(
            "rmock",
            jks::PrivateKeyEntry {
                creation_time: SystemTime::now(),
                private_key: material.key_der.clone(),
                certificate_chain: vec![jks::Certificate {
                    cert_type: "X509".to_owned(),
                    content: material.cert_der.clone(),
                }],
            },
            b"key-password",
        )
        .expect("jks entry");
    let file = fs::File::create(&path).expect("create");
    store.store(file, b"store-password").expect("store");

    let settings = KeyStoreSettings::new(&path, "store-password", KeyStoreType::Jks)
        .with_key_password("key-password");
    let loaded = load_key_material(&settings).expect("load");
    assert_eq!(loaded.cert_chain.len(), 1);

    let wrong = KeyStoreSettings::new(&path, "store-password", KeyStoreType::Jks)
        .with_key_password("wrong-password");
    assert!(load_key_material(&wrong).is_err());
}

#[tokio::test]
async fn pkcs12_truststore_is_supported() {
    let (ca_material, _, _) = self_signed(&["test-ca"], true);
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("trust.p12");
    write_truststore(
        &path,
        KeyStoreType::Pkcs12,
        std::slice::from_ref(&ca_material.cert_der),
        "password",
    );
    let roots = load_explicit_root_store(&KeyStoreSettings::new(
        &path,
        "password",
        KeyStoreType::Pkcs12,
    ))
    .expect("roots");
    assert!(!roots.is_empty());
}

#[tokio::test]
async fn pem_truststore_is_supported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (ca_material, _, _) = self_signed(&["test-ca"], true);
    let path = dir.path().join("trust.pem");
    write_truststore(
        &path,
        KeyStoreType::Pem,
        std::slice::from_ref(&ca_material.cert_der),
        "password",
    );
    let roots =
        load_explicit_root_store(&KeyStoreSettings::new(&path, "password", KeyStoreType::Pem))
            .expect("roots");
    assert_eq!(roots.len(), 1);
}
