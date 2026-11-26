// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};

async fn start_server(root: &Path, global: bool, enabled: bool) -> RmockServer {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root)
        .global_templating(global)
        .templating_enabled(enabled)
        .permitted_system_keys(["rmock.*".to_owned()])
        .max_template_cache_entries(16)
        .build()
        .expect("config");
    RmockServer::start_with(config).await.expect("server")
}

async fn post_json(client: &reqwest::Client, url: String, value: &Value) {
    let response = client
        .post(url)
        .header("Content-Type", "application/json")
        .body(serde_json::to_string(value).expect("json"))
        .send()
        .await
        .expect("request");
    assert!(
        response.status().is_success(),
        "status {}",
        response.status()
    );
}

fn stub(path: &str, body: &str, transformers: Option<&[&str]>) -> Value {
    let mut response = json!({ "status": 200, "body": body });
    if let Some(transformers) = transformers {
        response["transformers"] = json!(transformers);
    }
    json!({
        "request": { "method": "GET", "urlPath": path },
        "response": response
    })
}

#[tokio::test]
async fn local_templating_requires_the_transformer() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false, true).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &stub(
            "/templated",
            "Hello {{request.query.name}}",
            Some(&["response-template"]),
        ),
    )
    .await;
    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &stub("/plain", "Hello {{request.query.name}}", None),
    )
    .await;

    let body = client
        .get(format!("{url}/templated?name=Ram"))
        .send()
        .await
        .expect("request")
        .text()
        .await
        .expect("body");
    assert_eq!(body, "Hello Ram");

    let body = client
        .get(format!("{url}/plain?name=Ram"))
        .send()
        .await
        .expect("request")
        .text()
        .await
        .expect("body");
    assert_eq!(body, "Hello {{request.query.name}}");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn global_and_disabled_templating() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), true, true).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();
    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &stub("/plain", "Hello {{request.query.name}}", None),
    )
    .await;
    let body = client
        .get(format!("{url}/plain?name=Ram"))
        .send()
        .await
        .expect("request")
        .text()
        .await
        .expect("body");
    assert_eq!(body, "Hello Ram");
    server.stop().await.expect("stop");

    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false, false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();
    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &stub(
            "/templated",
            "Hello {{request.query.name}}",
            Some(&["response-template"]),
        ),
    )
    .await;
    let body = client
        .get(format!("{url}/templated?name=Ram"))
        .send()
        .await
        .expect("request")
        .text()
        .await
        .expect("body");
    assert_eq!(body, "Hello {{request.query.name}}");
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn template_errors_return_500_plain_text_and_are_journalled() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false, true).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();
    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &stub(
            "/broken",
            "{{noSuchHelper 1}}",
            Some(&["response-template"]),
        ),
    )
    .await;

    let response = client
        .get(format!("{url}/broken"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 500);
    assert_eq!(
        response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok()),
        Some("text/plain")
    );
    let body = response.text().await.expect("body");
    assert!(body.starts_with("[ERROR] "), "body was {body}");

    let journal = client
        .get(format!("{url}/__admin/requests"))
        .send()
        .await
        .expect("journal")
        .json::<Value>()
        .await
        .expect("json");
    let event = journal["requests"]
        .as_array()
        .and_then(|events| events.last())
        .expect("event");
    assert!(
        event["subEvents"]
            .as_array()
            .expect("sub events")
            .iter()
            .any(|event| event["type"] == "ERROR")
    );

    server.stop().await.expect("stop");
}
