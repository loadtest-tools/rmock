// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
    time::Instant,
};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};

async fn start_server(root: &Path, cors: bool) -> RmockServer {
    let mut config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root)
        .build()
        .expect("config");
    config.enable_stub_cors = cors;
    RmockServer::start_with(config).await.expect("server")
}

async fn post_json(client: &reqwest::Client, url: String, value: &Value) -> reqwest::Response {
    client
        .post(url)
        .header("Content-Type", "application/json")
        .body(serde_json::to_string(value).expect("json"))
        .send()
        .await
        .expect("request")
}

#[tokio::test]
async fn renders_fixed_delay_and_debug_headers() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "name": "delayed stub",
            "request": { "method": "GET", "urlPath": "/delayed" },
            "response": {
                "status": 200,
                "body": "delayed",
                "fixedDelayMilliseconds": 60
            }
        }),
    )
    .await;

    let started = Instant::now();
    let response = client
        .get(format!("{url}/delayed"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert!(started.elapsed().as_millis() >= 55);
    assert_eq!(
        response
            .headers()
            .get("matched-stub-name")
            .and_then(|v| v.to_str().ok()),
        Some("delayed stub")
    );
    assert!(response.headers().get("matched-stub-id").is_some());
    assert_eq!(response.text().await.expect("body"), "delayed");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn renders_body_file_and_json_content_type() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files = dir.path().join("__files");
    std::fs::create_dir_all(&files).expect("files dir");
    std::fs::write(files.join("body.txt"), "file body").expect("write body");

    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/file" },
            "response": { "status": 200, "bodyFileName": "body.txt" }
        }),
    )
    .await;
    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/json" },
            "response": { "status": 200, "jsonBody": { "a": 1 } }
        }),
    )
    .await;

    let file = client
        .get(format!("{url}/file"))
        .send()
        .await
        .expect("request");
    assert_eq!(file.status(), 200);
    assert_eq!(file.text().await.expect("body"), "file body");

    let json_response = client
        .get(format!("{url}/json"))
        .send()
        .await
        .expect("request");
    assert_eq!(json_response.headers()["content-type"], "application/json");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn gzip_and_cors_headers_are_applied() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), true).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::builder()
        .no_gzip()
        .no_brotli()
        .no_deflate()
        .build()
        .expect("client");

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/gzip" },
            "response": {
                "status": 200,
                "body": "hello",
                "headers": { "Content-Encoding": "gzip" }
            }
        }),
    )
    .await;

    let response = client
        .get(format!("{url}/gzip"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("content-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("gzip")
    );
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );
    let bytes = response.bytes().await.expect("body");
    assert_eq!(&bytes[..2], [0x1f, 0x8b]);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn chunked_dribble_streams_body() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/dribble" },
            "response": {
                "status": 200,
                "body": "0123456789",
                "chunkedDribbleDelay": { "numberOfChunks": 5, "totalDuration": 100 }
            }
        }),
    )
    .await;

    let started = Instant::now();
    let response = client
        .get(format!("{url}/dribble"))
        .send()
        .await
        .expect("request");
    assert_eq!(
        response
            .headers()
            .get("transfer-encoding")
            .and_then(|v| v.to_str().ok()),
        Some("chunked")
    );
    assert_eq!(response.text().await.expect("body"), "0123456789");
    assert!(started.elapsed().as_millis() >= 70);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn fault_closes_connection() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/fault" },
            "response": { "status": 200, "fault": "EMPTY_RESPONSE" }
        }),
    )
    .await;

    let result = client.get(format!("{url}/fault")).send().await;
    assert!(result.is_err(), "fault must close the connection");

    server.stop().await.expect("stop");
}
