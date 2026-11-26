// SPDX-License-Identifier: Apache-2.0

use std::net::{IpAddr, Ipv4Addr};

use rm_core::{RmockConfig, VERSION};
use rm_server::RmockServer;
use serde_json::Value;

async fn start_server() -> RmockServer {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config");
    RmockServer::start_with(config).await.expect("server")
}

#[tokio::test]
async fn health_endpoint_returns_health_json() {
    let server = start_server().await;
    let url = server.uri().expect("HTTP URL");

    let response = reqwest::get(format!("{url}/__admin/health"))
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "application/json");

    let body: Value = serde_json::from_str(&response.text().await.expect("body")).expect("json");
    assert_eq!(body["status"], "healthy");
    assert_eq!(body["message"], "Rmock is ok");
    assert_eq!(body["version"], VERSION);
    assert!(body["uptimeInSeconds"].is_u64());
    assert!(body["timestamp"].is_string());

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn version_supports_json_and_plain_text() {
    let server = start_server().await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let json_response = client
        .get(format!("{url}/__admin/version"))
        .send()
        .await
        .expect("request");
    assert_eq!(json_response.status(), 200);
    let json_body: Value =
        serde_json::from_str(&json_response.text().await.expect("body")).expect("json");
    assert_eq!(json_body["version"], VERSION);

    let text_response = client
        .get(format!("{url}/__admin/version"))
        .header("Accept", "text/plain")
        .send()
        .await
        .expect("request");
    assert_eq!(text_response.status(), 200);
    assert_eq!(text_response.headers()["content-type"], "text/plain");
    assert_eq!(text_response.text().await.expect("body"), VERSION);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn admin_root_redirects_and_lists_mappings() {
    let server = start_server().await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client");

    let redirect = client
        .get(format!("{url}/__admin"))
        .send()
        .await
        .expect("request");
    assert_eq!(redirect.status(), 302);
    assert_eq!(redirect.headers()["location"], "/__admin/");

    let list = client
        .get(format!("{url}/__admin/"))
        .send()
        .await
        .expect("request");
    assert_eq!(list.status(), 200);
    let body: Value = serde_json::from_str(&list.text().await.expect("body")).expect("json");
    assert_eq!(body["mappings"], Value::Array(Vec::new()));
    assert_eq!(body["meta"]["total"], 0);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn unknown_admin_route_returns_404() {
    let server = start_server().await;
    let url = server.uri().expect("HTTP URL");

    let response = reqwest::get(format!("{url}/__admin/does-not-exist"))
        .await
        .expect("request");
    assert_eq!(response.status(), 404);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn non_admin_route_is_not_matched() {
    let server = start_server().await;
    let url = server.uri().expect("HTTP URL");

    let response = reqwest::get(format!("{url}/hello")).await.expect("request");
    assert_eq!(response.status(), 404);
    assert!(!response.text().await.expect("body").is_empty());

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn oversized_admin_request_returns_413() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .max_request_body_size(4)
        .build()
        .expect("config");
    let server = RmockServer::start_with(config).await.expect("server");
    let url = server.uri().expect("HTTP URL");

    let response = reqwest::Client::new()
        .post(format!("{url}/__admin/anything"))
        .body("12345")
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 413);

    server.stop().await.expect("stop");
}
