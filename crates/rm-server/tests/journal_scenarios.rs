// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};

async fn start_server(root: &Path, journal_disabled: bool) -> RmockServer {
    let mut config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root)
        .build()
        .expect("config");
    config.request_journal_disabled = journal_disabled;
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

async fn json(response: reqwest::Response) -> Value {
    serde_json::from_str(&response.text().await.expect("body")).expect("json")
}

async fn create_stub(client: &reqwest::Client, url: &str, stub: &Value) {
    let response = post_json(client, format!("{url}/__admin/mappings"), stub).await;
    assert_eq!(response.status(), 201);
}

#[tokio::test]
async fn journal_supports_verification_and_removal() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_stub(
        &client,
        &url,
        &json!({
            "request": { "method": "GET", "urlPath": "/hello" },
            "response": { "status": 200, "body": "Hello" }
        }),
    )
    .await;

    let stub_response = client
        .get(format!("{url}/hello"))
        .send()
        .await
        .expect("request");
    assert_eq!(stub_response.status(), 200);

    let events = json(
        client
            .get(format!("{url}/__admin/requests"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(events["meta"]["total"], 1);
    assert_eq!(events["requests"][0]["wasMatched"], true);
    let event_id = events["requests"][0]["id"]
        .as_str()
        .expect("event id")
        .to_owned();

    let count = post_json(
        &client,
        format!("{url}/__admin/requests/count"),
        &json!({ "method": "GET", "urlPath": "/hello" }),
    )
    .await;
    assert_eq!(json(count).await["count"], 1);

    let found = post_json(
        &client,
        format!("{url}/__admin/requests/find"),
        &json!({ "method": "GET", "urlPath": "/hello" }),
    )
    .await;
    assert_eq!(
        json(found).await["requests"]
            .as_array()
            .expect("requests")
            .len(),
        1
    );

    let single = client
        .get(format!("{url}/__admin/requests/{event_id}"))
        .send()
        .await
        .expect("request");
    assert_eq!(single.status(), 200);
    assert_eq!(json(single).await["request"]["method"], "GET");

    let unmatched = client
        .get(format!("{url}/__admin/requests/unmatched"))
        .send()
        .await
        .expect("request");
    assert_eq!(json(unmatched).await["requests"], json!([]));

    let missing = client
        .get(format!("{url}/missing"))
        .send()
        .await
        .expect("request");
    assert_eq!(missing.status(), 404);
    let unmatched = json(
        client
            .get(format!("{url}/__admin/requests/unmatched"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(unmatched["requests"].as_array().expect("requests").len(), 1);

    let cleared = client
        .delete(format!("{url}/__admin/requests"))
        .send()
        .await
        .expect("request");
    assert_eq!(cleared.status(), 200);
    let events = json(
        client
            .get(format!("{url}/__admin/requests"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(events["meta"]["total"], 0);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn scenario_state_is_advanced_and_can_be_reset() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_stub(
        &client,
        &url,
        &json!({
            "scenarioName": "flow",
            "requiredScenarioState": "Started",
            "newScenarioState": "Second",
            "request": { "urlPath": "/flow" },
            "response": { "body": "first" }
        }),
    )
    .await;
    create_stub(
        &client,
        &url,
        &json!({
            "scenarioName": "flow",
            "requiredScenarioState": "Second",
            "request": { "urlPath": "/flow" },
            "response": { "body": "second" }
        }),
    )
    .await;

    assert_eq!(
        client
            .get(format!("{url}/flow"))
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
        "first"
    );
    assert_eq!(
        client
            .get(format!("{url}/flow"))
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
        "second"
    );

    let scenarios = json(
        client
            .get(format!("{url}/__admin/scenarios"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(scenarios["scenarios"][0]["state"], "Second");
    assert_eq!(
        scenarios["scenarios"][0]["possibleStates"],
        json!(["Second", "Started"])
    );

    let set = client
        .put(format!("{url}/__admin/scenarios/flow/state"))
        .header("Content-Type", "application/json")
        .body(r#"{"state":"Started"}"#)
        .send()
        .await
        .expect("request");
    assert_eq!(set.status(), 200);
    assert_eq!(
        client
            .get(format!("{url}/flow"))
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
        "first"
    );

    let invalid = client
        .put(format!("{url}/__admin/scenarios/flow/state"))
        .header("Content-Type", "application/json")
        .body(r#"{"state":"Nope"}"#)
        .send()
        .await
        .expect("request");
    assert_eq!(invalid.status(), 400);
    assert_eq!(json(invalid).await["errors"][0]["code"], 11);

    let reset = client
        .post(format!("{url}/__admin/scenarios/reset"))
        .send()
        .await
        .expect("request");
    assert_eq!(reset.status(), 200);
    assert_eq!(
        client
            .get(format!("{url}/flow"))
            .send()
            .await
            .expect("request")
            .text()
            .await
            .expect("body"),
        "first"
    );

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn near_misses_are_available_for_requests_and_patterns() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), false).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_stub(
        &client,
        &url,
        &json!({
            "request": { "method": "GET", "urlPath": "/hello" },
            "response": { "status": 200, "body": "Hello" }
        }),
    )
    .await;

    let missing = client
        .get(format!("{url}/goodbye"))
        .send()
        .await
        .expect("request");
    assert_eq!(missing.status(), 404);

    let unmatched = json(
        client
            .get(format!("{url}/__admin/requests/unmatched/near-misses"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(
        unmatched["nearMisses"]
            .as_array()
            .expect("near misses")
            .len(),
        1
    );
    assert!(unmatched["nearMisses"][0]["stubMapping"]["id"].is_string());

    let by_request = post_json(
        &client,
        format!("{url}/__admin/near-misses/request"),
        &json!({ "method": "GET", "url": "/hello" }),
    )
    .await;
    assert_eq!(by_request.status(), 200);
    assert_eq!(
        json(by_request).await["nearMisses"]
            .as_array()
            .expect("near misses")
            .len(),
        1
    );

    let by_pattern = post_json(
        &client,
        format!("{url}/__admin/near-misses/request-pattern"),
        &json!({ "method": "GET", "urlPath": "/nope" }),
    )
    .await;
    assert_eq!(by_pattern.status(), 200);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn disabled_journal_reports_disabled_state() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path(), true).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let events = json(
        client
            .get(format!("{url}/__admin/requests"))
            .send()
            .await
            .expect("request"),
    )
    .await;
    assert_eq!(events["requestJournalDisabled"], true);

    let count = post_json(
        &client,
        format!("{url}/__admin/requests/count"),
        &json!({ "method": "GET", "urlPath": "/anything" }),
    )
    .await;
    assert_eq!(json(count).await["count"], -1);

    server.stop().await.expect("stop");
}
