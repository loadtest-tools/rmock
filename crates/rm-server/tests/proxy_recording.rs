// SPDX-License-Identifier: Apache-2.0

use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use async_trait::async_trait;
use flate2::{Compression, write::GzEncoder};
use rm_core::{Entity, Metadata, Request, Response, RmockConfig};
use rm_engine::{RecordingStubMappingTransformer, RecordingTransformers};
use rm_http::{Handler, HttpServerOptions, ServerHandle};
use rm_server::{RmockServer, RmockServerBuilder};
use rm_store::StubMapping;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

fn base_config() -> RmockConfig {
    RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config")
}

async fn start_wm(config: RmockConfig) -> RmockServer {
    RmockServer::start_with(config).await.expect("server")
}

#[derive(Default)]
struct Upstream {
    requests: Mutex<Vec<Request>>,
    counter: AtomicUsize,
}

impl Upstream {
    fn requests(&self) -> Vec<Request> {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[async_trait]
impl Handler for Upstream {
    async fn handle(&self, request: Request) -> Response {
        self.requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(request.clone());
        let path = request.path().as_str();
        let count = self.counter.fetch_add(1, Ordering::SeqCst) + 1;

        match path {
            "/redirect" => Response::new(302).with_header("Location", "/target"),
            "/gzip" => {
                let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
                encoder.write_all(b"compressed-body").expect("gzip write");
                let bytes = encoder.finish().expect("gzip finish");
                Response::new(200)
                    .with_header("Content-Type", "text/plain")
                    .with_header("Content-Encoding", "gzip")
                    .with_body(Entity::binary(bytes))
            }
            "/big" => Response::new(200).with_body(Entity::text("x".repeat(1024 * 1024))),
            "/slow" => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                Response::new(200).with_body(Entity::text("slow"))
            }
            "/secure" => Response::new(200).with_body(Entity::text("secure")),
            "/repeat" => Response::new(200).with_body(Entity::text(format!("response-{count}"))),
            path if path.starts_with("/base/orders") => Response::new(201)
                .with_header("Content-Type", "text/plain")
                .with_header("X-Upstream", "yes")
                .with_header("X-Override", "upstream")
                .with_header("Connection", "keep-alive")
                .with_body(Entity::text("upstream-body")),
            path if path.starts_with("/browser") => Response::new(200).with_body(Entity::text(
                format!("browser:{}", request.path_and_query.as_str()),
            )),
            _ => Response::new(201)
                .with_header("Content-Type", "application/json")
                .with_header("X-Upstream", "recorded")
                .with_body(Entity::json(json!({
                    "ok": true,
                    "path": path,
                    "count": count
                }))),
        }
    }
}

async fn start_upstream() -> (String, Arc<Upstream>, ServerHandle) {
    let upstream = Arc::new(Upstream::default());
    let handle = rm_http::start(
        HttpServerOptions {
            http_port: Some(0),
            https_port: None,
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            ..HttpServerOptions::default()
        },
        Arc::clone(&upstream),
    )
    .await
    .expect("upstream");
    let url = handle.http_url().expect("upstream url");
    (url, upstream, handle)
}

fn self_signed_tls() -> Arc<rustls::ServerConfig> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let params =
        rcgen::CertificateParams::new(vec!["localhost".to_owned(), "127.0.0.1".to_owned()])
            .expect("params");
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256).expect("key");
    let certificate = params.self_signed(&key).expect("certificate");
    let certificate = certificate.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![certificate], key)
            .expect("tls config"),
    )
}

async fn add_mapping(client: &reqwest::Client, url: &str, mapping: Value) -> Value {
    let response = client
        .post(format!("{url}/__admin/mappings"))
        .json(&mapping)
        .send()
        .await
        .expect("create mapping");
    let status = response.status();
    let body = response.text().await.expect("mapping body");
    assert_eq!(status, 201, "{body}");
    serde_json::from_str(&body).expect("mapping json")
}

fn proxy_mapping(path: &str, response: Value) -> Value {
    json!({
        "request": { "method": "GET", "urlPath": path },
        "response": response
    })
}

#[tokio::test]
async fn reverse_proxy_rewrites_headers_paths_and_keeps_status() {
    let (upstream_url, upstream, upstream_handle) = start_upstream().await;
    let mut config = base_config();
    config.supported_proxy_encodings = Some(vec!["gzip".to_owned()]);
    let server = start_wm(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .build()
        .expect("client");

    add_mapping(
        &client,
        &url,
        proxy_mapping(
            "/api/orders",
            json!({
                "proxyBaseUrl": format!("{upstream_url}/base"),
                "proxyUrlPrefixToRemove": "/api",
                "additionalProxyRequestHeaders": { "X-Added": "yes" },
                "removeProxyRequestHeaders": ["X-Remove"],
                "headers": { "X-Override": "definition" }
            }),
        ),
    )
    .await;

    let response = client
        .get(format!("{url}/api/orders?state=open"))
        .header("X-Custom", "one")
        .header("X-Remove", "remove-me")
        .header("Accept-Encoding", "gzip, br")
        .send()
        .await
        .expect("proxied request");
    assert_eq!(response.status(), 201);
    assert_eq!(response.headers().get("X-Upstream").expect("header"), "yes");
    assert_eq!(
        response.headers().get("X-Override").expect("header"),
        "definition"
    );
    assert!(!response.headers().contains_key("connection"));
    assert_eq!(response.text().await.expect("body"), "upstream-body");

    let requests = upstream.requests();
    let proxied = requests.last().expect("upstream request");
    assert_eq!(proxied.path_and_query.as_str(), "/base/orders?state=open");
    assert_eq!(
        proxied.headers.get_first("Host"),
        upstream_url.strip_prefix("http://")
    );
    assert_eq!(proxied.headers.get_first("X-Added"), Some("yes"));
    assert_eq!(proxied.headers.get_first("X-Custom"), Some("one"));
    assert!(!proxied.headers.contains("X-Remove"));
    assert_eq!(proxied.headers.get_first("Accept-Encoding"), Some("gzip"));

    add_mapping(
        &client,
        &url,
        proxy_mapping("/redirect", json!({ "proxyBaseUrl": upstream_url })),
    )
    .await;
    let redirect = client
        .get(format!("{url}/redirect"))
        .send()
        .await
        .expect("redirect");
    assert_eq!(redirect.status(), 302);
    assert_eq!(
        redirect.headers().get("Location").expect("location"),
        "/target"
    );

    add_mapping(
        &client,
        &url,
        proxy_mapping("/gzip", json!({ "proxyBaseUrl": upstream_url })),
    )
    .await;
    let gzip = client
        .get(format!("{url}/gzip"))
        .send()
        .await
        .expect("gzip");
    assert_eq!(gzip.status(), 200);
    assert!(!gzip.headers().contains_key("content-encoding"));
    assert_eq!(gzip.text().await.expect("gzip body"), "compressed-body");

    add_mapping(
        &client,
        &url,
        proxy_mapping("/big", json!({ "proxyBaseUrl": upstream_url })),
    )
    .await;
    let big = client.get(format!("{url}/big")).send().await.expect("big");
    assert_eq!(big.text().await.expect("big body").len(), 1024 * 1024);

    add_mapping(
        &client,
        &url,
        proxy_mapping(
            "/slow",
            json!({ "proxyBaseUrl": upstream_url, "fixedDelayMilliseconds": 80 }),
        ),
    )
    .await;
    let started = Instant::now();
    let slow = client
        .get(format!("{url}/slow"))
        .send()
        .await
        .expect("slow");
    assert_eq!(slow.status(), 200);
    assert!(started.elapsed() >= Duration::from_millis(80));

    add_mapping(
        &client,
        &url,
        proxy_mapping("/invalid", json!({ "proxyBaseUrl": "not a url" })),
    )
    .await;
    let invalid = client
        .get(format!("{url}/invalid"))
        .send()
        .await
        .expect("invalid");
    assert_eq!(invalid.status(), 500);
    assert_eq!(
        invalid.text().await.expect("invalid body"),
        "The target proxy address `not a url` is not an absolute URL."
    );

    add_mapping(
        &client,
        &url,
        proxy_mapping("/network", json!({ "proxyBaseUrl": "http://127.0.0.1:1" })),
    )
    .await;
    let network = client
        .get(format!("{url}/network"))
        .send()
        .await
        .expect("network error");
    assert_eq!(network.status(), 500);
    let network_body = network.text().await.expect("network body");
    assert!(
        network_body.starts_with("Network failure"),
        "unexpected body: {network_body}"
    );

    let journal: Value = client
        .get(format!("{url}/__admin/requests"))
        .send()
        .await
        .expect("journal")
        .json()
        .await
        .expect("journal json");
    let proxied_event = journal["requests"]
        .as_array()
        .expect("requests")
        .iter()
        .find(|event| event["request"]["url"] == "/api/orders?state=open")
        .expect("proxied event");
    assert_eq!(proxied_event["response"]["fromProxy"], true);

    server.stop().await.expect("stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn proxy_via_host_header_and_user_agent_options_are_applied() {
    #[derive(Default)]
    struct ForwardProxy {
        requests: Mutex<Vec<Request>>,
    }

    #[async_trait]
    impl Handler for ForwardProxy {
        async fn handle(&self, request: Request) -> Response {
            let absolute = request
                .absolute_url
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            self.requests
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(request);
            Response::new(200).with_body(Entity::text(absolute))
        }
    }

    let proxy = Arc::new(ForwardProxy::default());
    let proxy_handle = rm_http::start(
        HttpServerOptions {
            http_port: Some(0),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            ..HttpServerOptions::default()
        },
        Arc::clone(&proxy),
    )
    .await
    .expect("forward proxy");
    let proxy_url = proxy_handle.http_url().expect("proxy url");

    let (upstream_url, upstream, upstream_handle) = start_upstream().await;

    let mut via_config = base_config();
    via_config.proxy_via = Some(
        proxy_url
            .strip_prefix("http://")
            .expect("proxy address")
            .to_owned(),
    );
    let via_server = start_wm(via_config).await;
    let via_url = via_server.uri().expect("url");
    let client = reqwest::Client::new();
    add_mapping(
        &client,
        &via_url,
        proxy_mapping("/via", json!({ "proxyBaseUrl": "http://upstream.invalid" })),
    )
    .await;
    let response = client
        .get(format!("{via_url}/via"))
        .send()
        .await
        .expect("via");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.text().await.expect("via body"),
        "http://upstream.invalid/via"
    );
    assert_eq!(
        proxy
            .requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1
    );
    via_server.stop().await.expect("stop via");

    let mut preserve_config = base_config();
    preserve_config.preserve_host_header = true;
    preserve_config.preserve_user_agent_proxy_header = true;
    let preserve = start_wm(preserve_config).await;
    let preserve_url = preserve.uri().expect("url");
    add_mapping(
        &client,
        &preserve_url,
        proxy_mapping(
            "/preserve",
            json!({ "proxyBaseUrl": format!("{upstream_url}/base") }),
        ),
    )
    .await;
    client
        .get(format!("{preserve_url}/preserve"))
        .header("User-Agent", "custom-agent")
        .send()
        .await
        .expect("preserve request");
    let seen = upstream
        .requests()
        .last()
        .expect("upstream request")
        .clone();
    assert_eq!(
        seen.headers.get_first("Host"),
        preserve_url.strip_prefix("http://")
    );
    assert_eq!(seen.headers.get_first("User-Agent"), Some("custom-agent"));
    preserve.stop().await.expect("stop preserve");

    let mut host_config = base_config();
    host_config.proxy_host_header = Some("fixed.example".to_owned());
    let host_server = start_wm(host_config).await;
    let host_url = host_server.uri().expect("url");
    add_mapping(
        &client,
        &host_url,
        proxy_mapping(
            "/fixed-host",
            json!({ "proxyBaseUrl": format!("{upstream_url}/base") }),
        ),
    )
    .await;
    client
        .get(format!("{host_url}/fixed-host"))
        .send()
        .await
        .expect("fixed host request");
    let seen = upstream
        .requests()
        .last()
        .expect("upstream request")
        .clone();
    assert_eq!(seen.headers.get_first("Host"), Some("fixed.example"));
    host_server.stop().await.expect("stop host");

    proxy_handle.shutdown().await.expect("proxy stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn denied_targets_and_browser_pass_through() {
    let (upstream_url, upstream, upstream_handle) = start_upstream().await;
    let ca_dir = tempfile::tempdir().expect("ca tempdir");
    let ca_path = ca_dir.path().join("ca-keystore.jks");

    let mut denied_config = base_config();
    denied_config
        .deny_proxy_targets
        .push("127.0.0.1".to_owned());
    let denied_server = start_wm(denied_config).await;
    let denied_url = denied_server.uri().expect("url");
    let client = reqwest::Client::new();
    add_mapping(
        &client,
        &denied_url,
        proxy_mapping("/denied", json!({ "proxyBaseUrl": upstream_url })),
    )
    .await;
    let denied = client
        .get(format!("{denied_url}/denied"))
        .send()
        .await
        .expect("denied");
    assert_eq!(denied.status(), 500);
    assert_eq!(
        denied.text().await.expect("denied body"),
        "The target proxy address is denied in Rmock's configuration."
    );

    let upstream_port = upstream_url
        .strip_prefix("http://127.0.0.1:")
        .expect("upstream port");
    add_mapping(
        &client,
        &denied_url,
        proxy_mapping(
            "/denied-host",
            json!({ "proxyBaseUrl": format!("http://localhost:{upstream_port}") }),
        ),
    )
    .await;
    let denied_host = client
        .get(format!("{denied_url}/denied-host"))
        .send()
        .await
        .expect("denied host");
    assert_eq!(denied_host.status(), 500);
    assert_eq!(
        denied_host.text().await.expect("denied body"),
        "The target proxy address is denied in Rmock's configuration."
    );
    denied_server.stop().await.expect("stop denied");

    let mut browser_config = base_config();
    browser_config.browser_proxying_enabled = true;
    browser_config.ca_keystore = Some(ca_path.clone());
    let browser_server = start_wm(browser_config).await;
    let browser_url = browser_server.uri().expect("url");
    let browser_port = browser_server.http_port().expect("port");

    let mut stream = TcpStream::connect(("127.0.0.1", browser_port))
        .await
        .expect("connect");
    let upstream_port = upstream_url
        .strip_prefix("http://127.0.0.1:")
        .expect("upstream port");
    stream
        .write_all(
            format!(
                "GET http://127.0.0.1:{upstream_port}/browser?x=1 HTTP/1.1\r\nHost: ignored\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        response.contains("browser:/browser?x=1"),
        "unexpected response: {response}"
    );

    add_mapping(
        &client,
        &browser_url,
        json!({
            "request": { "urlPattern": ".*" },
            "response": { "browserProxyUrl": format!("{upstream_url}/browser?from=stub") }
        }),
    )
    .await;
    let mut stream = TcpStream::connect(("127.0.0.1", browser_port))
        .await
        .expect("connect");
    stream
        .write_all(
            format!(
                "GET http://127.0.0.1:{upstream_port}/ignored HTTP/1.1\r\nHost: ignored\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let response = String::from_utf8_lossy(&response);
    assert!(
        response.contains("browser:/browser?from=stub"),
        "unexpected response: {response}"
    );

    let requests = upstream.requests();
    assert!(
        requests
            .iter()
            .any(|request| request.path_and_query.as_str() == "/browser?from=stub")
    );

    browser_server.stop().await.expect("stop browser");

    let mut no_pass_config = base_config();
    no_pass_config.browser_proxying_enabled = true;
    no_pass_config.ca_keystore = Some(ca_path.clone());
    no_pass_config.proxy_pass_through = false;
    let no_pass_server = start_wm(no_pass_config).await;
    let no_pass_port = no_pass_server.http_port().expect("port");
    let mut stream = TcpStream::connect(("127.0.0.1", no_pass_port))
        .await
        .expect("connect");
    stream
        .write_all(
            format!(
                "GET http://127.0.0.1:{upstream_port}/no-pass HTTP/1.1\r\nHost: ignored\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let response = String::from_utf8_lossy(&response);
    assert!(response.starts_with("HTTP/1.1 404"), "{response}");
    no_pass_server.stop().await.expect("stop no pass");

    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn proxies_to_self_signed_tls_upstreams_when_trusted() {
    let upstream = Arc::new(Upstream::default());
    let upstream_handle = rm_http::start(
        HttpServerOptions {
            http_port: None,
            https_port: Some(0),
            tls_config: Some(self_signed_tls()),
            bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
            ..HttpServerOptions::default()
        },
        Arc::clone(&upstream),
    )
    .await
    .expect("tls upstream");
    let upstream_url = upstream_handle.https_url().expect("https url");

    let mut trusting = base_config();
    trusting.trust_all_proxy_targets = true;
    let trusted = start_wm(trusting).await;
    let trusted_url = trusted.uri().expect("url");
    let client = reqwest::Client::new();
    add_mapping(
        &client,
        &trusted_url,
        proxy_mapping("/secure", json!({ "proxyBaseUrl": &upstream_url })),
    )
    .await;
    let response = client
        .get(format!("{trusted_url}/secure"))
        .send()
        .await
        .expect("secure proxy");
    assert_eq!(response.status(), 200);
    assert_eq!(response.text().await.expect("body"), "secure");
    trusted.stop().await.expect("stop trusted");

    let mut trusted_hosts = base_config();
    trusted_hosts
        .trusted_proxy_targets
        .push("127.0.0.1".to_owned());
    let host_trust = start_wm(trusted_hosts).await;
    let host_trust_url = host_trust.uri().expect("url");
    add_mapping(
        &client,
        &host_trust_url,
        proxy_mapping("/secure", json!({ "proxyBaseUrl": &upstream_url })),
    )
    .await;
    let response = client
        .get(format!("{host_trust_url}/secure"))
        .send()
        .await
        .expect("trusted host proxy");
    assert_eq!(response.status(), 200);
    host_trust.stop().await.expect("stop host trust");

    let strict = start_wm(base_config()).await;
    let strict_url = strict.uri().expect("url");
    add_mapping(
        &client,
        &strict_url,
        proxy_mapping("/secure", json!({ "proxyBaseUrl": &upstream_url })),
    )
    .await;
    let response = client
        .get(format!("{strict_url}/secure"))
        .send()
        .await
        .expect("strict proxy");
    assert_eq!(response.status(), 500);
    let body = response.text().await.expect("body");
    assert!(body.starts_with("SSL failure"), "unexpected body: {body}");
    strict.stop().await.expect("stop strict");

    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn records_proxied_requests_and_persists_generated_stubs() {
    let (upstream_url, upstream, upstream_handle) = start_upstream().await;
    let root = tempfile::tempdir().expect("root");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root.path())
        .build()
        .expect("config");
    let server = start_wm(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let start = client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "captureHeaders": { "X-Token": { "caseInsensitive": true } }
        }))
        .send()
        .await
        .expect("start recording");
    assert_eq!(start.status(), 200);

    let status: Value = client
        .get(format!("{url}/__admin/recordings/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(status["status"], "Recording");

    let proxied = client
        .post(format!("{url}/items?q=1"))
        .header("X-Token", "abc")
        .json(&json!({ "a": 1 }))
        .send()
        .await
        .expect("proxy request");
    assert_eq!(proxied.status(), 201);
    assert_eq!(
        proxied.headers().get("X-Upstream").expect("header"),
        "recorded"
    );

    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop recording")
        .json()
        .await
        .expect("stop json");
    let mappings = stop["mappings"].as_array().expect("mappings");
    assert_eq!(mappings.len(), 1);
    assert!(stop["errors"].as_array().expect("errors").is_empty());

    let mapping = &mappings[0];
    assert_eq!(mapping["request"]["method"], "POST");
    assert_eq!(mapping["request"]["urlPath"], "/items");
    assert_eq!(mapping["request"]["queryParameters"]["q"]["equalTo"], "1");
    assert_eq!(mapping["request"]["headers"]["X-Token"]["equalTo"], "abc");
    assert_eq!(
        mapping["request"]["headers"]["X-Token"]["caseInsensitive"],
        true
    );
    let expected_json: Value = serde_json::from_str(
        mapping["request"]["bodyPatterns"][0]["equalToJson"]
            .as_str()
            .expect("json pattern"),
    )
    .expect("body json");
    assert_eq!(expected_json["a"], 1);
    assert_eq!(mapping["response"]["status"], 201);
    assert_eq!(mapping["response"]["headers"]["X-Upstream"], "recorded");
    assert_eq!(
        mapping["response"]["headers"]["Content-Type"],
        "application/json"
    );
    assert!(mapping["response"].get("bodyFileName").is_none());
    assert!(mapping["persistent"].as_bool().unwrap_or(false));

    let mapping_files = std::fs::read_dir(root.path().join("mappings"))
        .expect("mappings dir")
        .count();
    assert_eq!(mapping_files, 1);

    let before = upstream.requests().len();
    let replayed = client
        .post(format!("{url}/items?q=1"))
        .header("X-Token", "abc")
        .json(&json!({ "a": 1 }))
        .send()
        .await
        .expect("replay");
    assert_eq!(replayed.status(), 201);
    assert_eq!(
        replayed.headers().get("X-Upstream").expect("header"),
        "recorded"
    );
    assert_eq!(upstream.requests().len(), before);

    let status: Value = client
        .get(format!("{url}/__admin/recordings/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(status["status"], "Stopped");

    let recorder = client
        .get(format!("{url}/__admin/recorder"))
        .send()
        .await
        .expect("recorder");
    assert_eq!(recorder.status(), 200);
    assert!(
        recorder
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.contains("text/html"))
    );

    let not_recording = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop again");
    assert_eq!(not_recording.status(), 400);
    let error: Value = not_recording.json().await.expect("error");
    assert_eq!(error["errors"][0]["code"], 30);
    assert_eq!(error["errors"][0]["title"], "Not currently recording.");

    server.stop().await.expect("stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn recording_supports_ids_persistence_extraction_and_scenarios() {
    let (upstream_url, _upstream, upstream_handle) = start_upstream().await;
    let root = tempfile::tempdir().expect("root");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root.path())
        .build()
        .expect("config");
    let server = start_wm(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "outputFormat": "IDS",
            "persist": false
        }))
        .send()
        .await
        .expect("start ids");
    client
        .get(format!("{url}/only"))
        .send()
        .await
        .expect("only request");
    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop ids")
        .json()
        .await
        .expect("stop json");
    assert_eq!(stop["ids"].as_array().expect("ids").len(), 1);
    assert!(stop.get("mappings").is_none());
    let mapping_files = std::fs::read_dir(root.path().join("mappings"))
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(mapping_files, 0);

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "extractBodyCriteria": { "textSizeThreshold": "5" },
            "repeatsAsScenarios": false
        }))
        .send()
        .await
        .expect("start extract");
    client
        .get(format!("{url}/extracted"))
        .send()
        .await
        .expect("extracted request");
    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop extract")
        .json()
        .await
        .expect("stop json");
    let mappings = stop["mappings"].as_array().expect("mappings");
    assert_eq!(mappings.len(), 1);
    let body_file = mappings[0]["response"]["bodyFileName"]
        .as_str()
        .expect("body file name")
        .to_owned();
    assert!(body_file.ends_with(".json"));
    let extracted = std::fs::read_to_string(root.path().join("__files").join(body_file))
        .expect("extracted body");
    assert!(extracted.contains("\"ok\":true"));

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "repeatsAsScenarios": true
        }))
        .send()
        .await
        .expect("start scenarios");
    client
        .get(format!("{url}/repeat"))
        .send()
        .await
        .expect("repeat one");
    client
        .get(format!("{url}/repeat"))
        .send()
        .await
        .expect("repeat two");
    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop scenarios")
        .json()
        .await
        .expect("stop json");
    let mappings = stop["mappings"].as_array().expect("mappings");
    assert_eq!(mappings.len(), 2);
    let scenario = mappings[0]["scenarioName"].as_str().expect("scenario");
    assert_eq!(scenario, "scenario-1-repeat");
    assert_eq!(
        mappings[0]["requiredScenarioState"],
        format!("{scenario}-2").as_str()
    );
    assert!(mappings[0].get("newScenarioState").is_none());
    assert_eq!(mappings[1]["requiredScenarioState"], "Started");
    assert_eq!(
        mappings[1]["newScenarioState"],
        format!("{scenario}-2").as_str()
    );

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "repeatsAsScenarios": false,
            "filters": { "urlPath": "/only-filter" }
        }))
        .send()
        .await
        .expect("start repeated filter");
    client
        .get(format!("{url}/only-filter"))
        .send()
        .await
        .expect("filtered one");
    client
        .get(format!("{url}/only-filter"))
        .send()
        .await
        .expect("filtered two");
    client
        .get(format!("{url}/other"))
        .send()
        .await
        .expect("unfiltered");
    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop repeated filter")
        .json()
        .await
        .expect("stop json");
    let mappings = stop["mappings"].as_array().expect("mappings");
    assert_eq!(mappings.len(), 1);
    assert_eq!(mappings[0]["request"]["url"], "/only-filter");

    server.stop().await.expect("stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}

struct FailingTransformer;

impl RecordingStubMappingTransformer for FailingTransformer {
    fn name(&self) -> &str {
        "fail"
    }

    fn transform(
        &self,
        _: StubMapping,
        _: &Metadata,
        _: &rm_engine::ServeEvent,
    ) -> Result<StubMapping, String> {
        Err("transformer exploded".to_owned())
    }
}

#[tokio::test]
async fn recording_transformer_failures_are_reported() {
    let (upstream_url, _upstream, upstream_handle) = start_upstream().await;
    let server = RmockServerBuilder::new()
        .config(base_config())
        .recording_transformers(RecordingTransformers {
            serve_event: Vec::new(),
            stub_mapping: vec![Arc::new(FailingTransformer)],
        })
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({
            "targetBaseUrl": upstream_url,
            "transformers": ["fail"]
        }))
        .send()
        .await
        .expect("start");
    client
        .get(format!("{url}/transform"))
        .send()
        .await
        .expect("request");
    let stop: Value = client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop")
        .json()
        .await
        .expect("stop json");

    assert!(stop["mappings"].as_array().expect("mappings").is_empty());
    let errors = stop["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0]["errorType"], "stub-generation-failure");
    assert_eq!(errors[0]["reason"], "transformer exploded");
    assert!(errors[0]["originalServeEvent"].is_object());

    server.stop().await.expect("stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}

#[tokio::test]
async fn snapshot_route_imports_proxied_events_without_stopping() {
    let (upstream_url, _upstream, upstream_handle) = start_upstream().await;
    let root = tempfile::tempdir().expect("root");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root.path())
        .build()
        .expect("config");
    let server = start_wm(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({ "targetBaseUrl": upstream_url }))
        .send()
        .await
        .expect("start");
    client
        .get(format!("{url}/snapshot-item"))
        .send()
        .await
        .expect("request");
    let snapshot: Value = client
        .post(format!("{url}/__admin/recordings/snapshot"))
        .json(&json!({ "requestBodyPattern": { "matcher": "equalTo" } }))
        .send()
        .await
        .expect("snapshot")
        .json()
        .await
        .expect("snapshot json");
    assert_eq!(snapshot["mappings"].as_array().expect("mappings").len(), 1);

    let status: Value = client
        .get(format!("{url}/__admin/recordings/status"))
        .send()
        .await
        .expect("status")
        .json()
        .await
        .expect("status json");
    assert_eq!(status["status"], "Recording");

    client
        .post(format!("{url}/__admin/recordings/stop"))
        .send()
        .await
        .expect("stop");

    server.stop().await.expect("stop");
    upstream_handle.shutdown().await.expect("upstream stop");
}
