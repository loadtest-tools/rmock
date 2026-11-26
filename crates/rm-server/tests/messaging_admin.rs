// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
    time::Duration,
};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};

fn base_config() -> RmockConfig {
    RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config")
}

async fn start(config: RmockConfig) -> RmockServer {
    RmockServer::start_with(config).await.expect("server")
}

async fn json_body(response: reqwest::Response) -> Value {
    response.json().await.expect("json")
}

async fn create_provider_and_channel(client: &reqwest::Client, url: &str) {
    let provider = client
        .post(format!("{url}/__admin/channel-providers"))
        .json(&json!({ "name": "events", "driverType": "in-memory" }))
        .send()
        .await
        .expect("provider");
    assert_eq!(provider.status(), 201);
    let channel = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "orders" }))
        .send()
        .await
        .expect("channel");
    assert_eq!(channel.status(), 201);
}

async fn send_fixed(client: &reqwest::Client, url: &str, body: &str) {
    let response = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "FIXED",
            "providerName": "events",
            "channelName": "orders",
            "message": { "body": body }
        }))
        .send()
        .await
        .expect("send");
    assert_eq!(response.status(), 200);
}

async fn wait_for_events(client: &reqwest::Client, url: &str, expected: usize) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events: Value = client
            .get(format!("{url}/__admin/messages"))
            .send()
            .await
            .expect("messages")
            .json()
            .await
            .expect("json");
        if events["messageServeEvents"]
            .as_array()
            .is_some_and(|events| events.len() >= expected)
        {
            return events;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "message events not found: {events}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn message_mapping_crud_metadata_and_validation() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let created: Value = json_body(
        client
            .post(format!("{url}/__admin/message-mappings"))
            .json(&json!({
                "name": "Original",
                "priority": 7,
                "unknownField": "ignored",
                "metadata": { "group": "alpha" },
                "trigger": {
                    "type": "message",
                    "channel": { "type": "fixed", "channelProvider": "events" },
                    "message": { "body": { "contains": "ping" } }
                },
                "actions": [{
                    "type": "send",
                    "message": { "body": "pong" },
                    "channelTarget": { "type": "originating" }
                }]
            }))
            .send()
            .await
            .expect("create"),
    )
    .await;
    let id = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["name"], "Original");
    assert_eq!(created["priority"], 7);

    let listed: Value = json_body(
        client
            .get(format!("{url}/__admin/message-mappings"))
            .send()
            .await
            .expect("list"),
    )
    .await;
    assert_eq!(listed["meta"]["total"], 1);
    assert_eq!(listed["messageMappings"][0]["id"], id);

    let fetched: Value = json_body(
        client
            .get(format!("{url}/__admin/message-mappings/{id}"))
            .send()
            .await
            .expect("get"),
    )
    .await;
    assert_eq!(fetched["name"], "Original");

    let updated: Value = json_body(
        client
            .put(format!("{url}/__admin/message-mappings/{id}"))
            .json(&json!({
                "name": "Renamed",
                "trigger": { "type": "message" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "changed" },
                    "channelTarget": { "type": "originating" }
                }]
            }))
            .send()
            .await
            .expect("update"),
    )
    .await;
    assert_eq!(updated["id"], id);
    assert_eq!(updated["name"], "Renamed");

    let by_metadata: Value = json_body(
        client
            .post(format!("{url}/__admin/message-mappings/find-by-metadata"))
            .json(&json!({ "contains": "alpha" }))
            .send()
            .await
            .expect("find metadata"),
    )
    .await;
    // The update replaced metadata with an empty map.
    assert_eq!(by_metadata["meta"]["total"], 0);

    client
        .post(format!("{url}/__admin/message-mappings/remove-by-metadata"))
        .json(&json!({ "contains": "nothing" }))
        .send()
        .await
        .expect("remove metadata");

    assert_eq!(
        client
            .delete(format!("{url}/__admin/message-mappings/{id}"))
            .send()
            .await
            .expect("delete")
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{url}/__admin/message-mappings/{id}"))
            .send()
            .await
            .expect("get deleted")
            .status(),
        404
    );

    let invalid_uuid = client
        .get(format!("{url}/__admin/message-mappings/not-a-uuid"))
        .send()
        .await
        .expect("invalid uuid");
    assert_eq!(invalid_uuid.status(), 400);

    let validation_cases = [
        (
            json!({
                "actions": [{
                    "type": "send",
                    "channelTarget": { "type": "originating" }
                }]
            }),
            "message",
            "message is required",
        ),
        (
            json!({
                "actions": [{
                    "type": "send",
                    "message": { "body": "test" },
                    "channelTarget": { "type": "fixed-channel", "channelName": "x" }
                }]
            }),
            "providerName",
            "providerName is required",
        ),
        (
            json!({
                "actions": [{
                    "type": "send",
                    "message": { "body": "test" },
                    "channelTarget": { "type": "fixed-channel", "providerName": "events" }
                }]
            }),
            "channelName",
            "channelName is required",
        ),
        (
            json!({
                "trigger": { "type": "http-request" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "test" },
                    "channelTarget": { "type": "originating" }
                }]
            }),
            "requestPattern",
            "requestPattern is required",
        ),
        (
            json!({
                "trigger": { "type": "http-stub" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "test" },
                    "channelTarget": { "type": "originating" }
                }]
            }),
            "stubId",
            "stubId is required",
        ),
    ];
    for (mapping, pointer, title) in validation_cases {
        let response = client
            .post(format!("{url}/__admin/message-mappings"))
            .json(&mapping)
            .send()
            .await
            .expect("invalid mapping");
        assert_eq!(response.status(), 422, "{mapping}");
        let error: Value = response.json().await.expect("json");
        assert_eq!(error["errors"][0]["source"]["pointer"], pointer);
        assert_eq!(error["errors"][0]["title"], title);
    }

    let provider_without_name = client
        .post(format!("{url}/__admin/channel-providers"))
        .json(&json!({ "driverType": "in-memory" }))
        .send()
        .await
        .expect("provider");
    assert_eq!(provider_without_name.status(), 422);
    let provider_error: Value = provider_without_name.json().await.expect("json");
    assert_eq!(provider_error["errors"][0]["source"]["pointer"], "name");

    let channel_without_provider = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "channelName": "orders" }))
        .send()
        .await
        .expect("channel");
    assert_eq!(channel_without_provider.status(), 422);

    let send_without_message = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "WEBSOCKET",
            "initiatingRequest": { "urlPath": "/ws" }
        }))
        .send()
        .await
        .expect("send");
    assert_eq!(send_without_message.status(), 422);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn message_journal_count_find_remove_wait_and_event_crud() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    create_provider_and_channel(&client, &url).await;

    send_fixed(&client, &url, "one").await;
    send_fixed(&client, &url, "two").await;
    let events = wait_for_events(&client, &url, 2).await;
    let events = events["messageServeEvents"].as_array().expect("events");
    assert_eq!(events[0]["message"]["body"], "two");
    assert_eq!(events[1]["message"]["body"], "one");
    assert_eq!(events[0]["wasMatched"], false);
    assert_eq!(events[0]["eventType"], "received");
    let event_id = events[0]["id"].as_str().expect("id").to_owned();

    let count: Value = json_body(
        client
            .post(format!("{url}/__admin/messages/count"))
            .json(&json!({ "body": { "equalTo": "one" } }))
            .send()
            .await
            .expect("count"),
    )
    .await;
    assert_eq!(count["count"], 1);
    assert_eq!(count["messageJournalDisabled"], false);

    let found: Value = json_body(
        client
            .post(format!("{url}/__admin/messages/find"))
            .json(&json!({ "body": { "equalTo": "one" } }))
            .send()
            .await
            .expect("find"),
    )
    .await;
    assert_eq!(
        found["messageServeEvents"]
            .as_array()
            .expect("events")
            .len(),
        1
    );

    let removed: Value = json_body(
        client
            .post(format!("{url}/__admin/messages/remove"))
            .json(&json!({ "body": { "equalTo": "one" } }))
            .send()
            .await
            .expect("remove"),
    )
    .await;
    assert_eq!(
        removed["messageServeEvents"]
            .as_array()
            .expect("events")
            .len(),
        1
    );

    let timeout_wait: Value = json_body(
        client
            .post(format!("{url}/__admin/messages/wait"))
            .json(&json!({
                "pattern": { "body": { "equalTo": "missing" } },
                "timeoutMillis": 50
            }))
            .send()
            .await
            .expect("wait"),
    )
    .await;
    assert_eq!(timeout_wait, Value::Null);

    let partial: Value = json_body(
        client
            .post(format!("{url}/__admin/messages/wait-for-count"))
            .json(&json!({
                "pattern": {},
                "timeoutMillis": 50,
                "count": 5
            }))
            .send()
            .await
            .expect("wait count"),
    )
    .await;
    assert!(
        partial["messageServeEvents"]
            .as_array()
            .expect("events")
            .len()
            <= 1
    );

    let event: Value = json_body(
        client
            .get(format!("{url}/__admin/messages/{event_id}"))
            .send()
            .await
            .expect("event"),
    )
    .await;
    assert_eq!(event["id"], event_id);

    assert_eq!(
        client
            .delete(format!("{url}/__admin/messages/{event_id}"))
            .send()
            .await
            .expect("delete event")
            .status(),
        200
    );

    assert_eq!(
        client
            .delete(format!("{url}/__admin/messages"))
            .send()
            .await
            .expect("reset journal")
            .status(),
        200
    );
    let remaining: Value = json_body(
        client
            .get(format!("{url}/__admin/messages"))
            .send()
            .await
            .expect("messages"),
    )
    .await;
    assert_eq!(remaining["messageServeEvents"], json!([]));

    let missing: Value = json_body(
        client
            .get(format!(
                "{url}/__admin/messages/11111111-1111-1111-1111-111111111111"
            ))
            .send()
            .await
            .expect("missing event"),
    )
    .await;
    assert_eq!(missing, Value::Null);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn message_journal_disabled_mode() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .request_journal_enabled(false)
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    create_provider_and_channel(&client, &url).await;
    send_fixed(&client, &url, "ignored").await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    let events: Value = json_body(
        client
            .get(format!("{url}/__admin/messages"))
            .send()
            .await
            .expect("messages"),
    )
    .await;
    assert_eq!(events["messageServeEvents"], json!([]));
    assert_eq!(events["messageJournalDisabled"], true);

    let count = client
        .post(format!("{url}/__admin/messages/count"))
        .json(&json!({}))
        .send()
        .await
        .expect("count");
    assert_eq!(count.status(), 500);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn message_mappings_load_persist_and_reset() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mappings_dir = dir.path().join("message-mappings");
    std::fs::create_dir_all(&mappings_dir).expect("dir");
    let fixture = json!({
        "messageMappings": [
            {
                "name": "file-one",
                "trigger": { "type": "message" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "one" },
                    "channelTarget": { "type": "originating" }
                }]
            },
            {
                "name": "file-two",
                "trigger": { "type": "message" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "two" },
                    "channelTarget": { "type": "originating" }
                }]
            }
        ]
    });
    std::fs::write(
        mappings_dir.join("multi.json"),
        serde_json::to_string(&fixture).expect("json"),
    )
    .expect("write");

    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(dir.path().to_path_buf())
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let listed: Value = json_body(
        client
            .get(format!("{url}/__admin/message-mappings"))
            .send()
            .await
            .expect("list"),
    )
    .await;
    assert_eq!(listed["meta"]["total"], 2);

    let created: Value = json_body(
        client
            .post(format!("{url}/__admin/message-mappings"))
            .json(&json!({
                "name": "runtime",
                "trigger": { "type": "message" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "runtime" },
                    "channelTarget": { "type": "originating" }
                }]
            }))
            .send()
            .await
            .expect("create"),
    )
    .await;
    let runtime_id = created["id"].as_str().expect("id");
    assert!(Path::new(&mappings_dir.join(format!("{runtime_id}.json"))).exists());

    assert_eq!(
        client
            .delete(format!("{url}/__admin/message-mappings"))
            .send()
            .await
            .expect("clear")
            .status(),
        200
    );
    let cleared: Value = json_body(
        client
            .get(format!("{url}/__admin/message-mappings"))
            .send()
            .await
            .expect("list cleared"),
    )
    .await;
    assert_eq!(cleared["meta"]["total"], 0);

    assert_eq!(
        client
            .post(format!("{url}/__admin/reset"))
            .send()
            .await
            .expect("reset")
            .status(),
        200
    );
    let reset: Value = json_body(
        client
            .get(format!("{url}/__admin/message-mappings"))
            .send()
            .await
            .expect("list reset"),
    )
    .await;
    assert_eq!(reset["meta"]["total"], 3);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn http_stub_trigger_sends_message_to_fixed_channel() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    create_provider_and_channel(&client, &url).await;

    let stub_id = "11111111-1111-1111-1111-111111111111";
    let mapping = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "id": stub_id,
            "request": { "method": "GET", "urlPath": "/trigger" },
            "response": { "status": 200, "body": "ok" }
        }))
        .send()
        .await
        .expect("mapping");
    assert_eq!(mapping.status(), 201);

    let message_stub = client
        .post(format!("{url}/__admin/message-mappings"))
        .json(&json!({
            "trigger": { "type": "http-stub", "stubId": stub_id },
            "actions": [{
                "type": "send",
                "message": { "body": "triggered" },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }))
        .send()
        .await
        .expect("message stub");
    assert_eq!(message_stub.status(), 201);

    assert_eq!(
        client
            .get(format!("{url}/trigger"))
            .send()
            .await
            .expect("trigger")
            .status(),
        200
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let events: Value = json_body(
            client
                .get(format!("{url}/__admin/messages"))
                .send()
                .await
                .expect("messages"),
        )
        .await;
        if events["messageServeEvents"]
            .as_array()
            .is_some_and(|events| {
                events.iter().any(|event| {
                    event["eventType"] == "sent" && event["message"]["body"] == "triggered"
                })
            })
        {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "http stub trigger event not found: {events}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    server.stop().await.expect("stop");
}
