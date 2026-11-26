// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

use bytes::Bytes;
use futures_util::StreamExt as _;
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

async fn create_mapping(client: &reqwest::Client, url: &str, body: Value) -> Value {
    let response = client
        .post(format!("{url}/__admin/mappings"))
        .json(&body)
        .send()
        .await
        .expect("create mapping");
    assert_eq!(response.status(), 201);
    response.json().await.expect("json")
}

async fn create_message_mapping(
    client: &reqwest::Client,
    url: &str,
    body: Value,
) -> reqwest::Response {
    client
        .post(format!("{url}/__admin/message-mappings"))
        .json(&body)
        .send()
        .await
        .expect("create message mapping")
}

async fn read_until<S>(stream: &mut S, needle: &str, buffer: &mut String) -> String
where
    S: futures_util::Stream<Item = Result<Bytes, reqwest::Error>> + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(index) = buffer.find(needle) {
            return buffer[..index + needle.len()].to_owned();
        }
        let next = tokio::time::timeout(Duration::from_secs(5), stream.next())
            .await
            .expect("sse read timeout")
            .expect("sse stream ended")
            .expect("sse chunk");
        buffer.push_str(&String::from_utf8_lossy(&next));
        assert!(
            tokio::time::Instant::now() < deadline,
            "sse frame not found: {buffer}"
        );
    }
}

#[tokio::test]
async fn sse_service_headers_are_templated_from_the_triggering_request() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "urlPath": "/tmpl-trigger" },
            "response": { "status": 200 }
        }),
    )
    .await;
    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "urlPath": "/tmpl-stream" },
            "response": { "status": 200, "openSseChannel": true }
        }),
    )
    .await;

    let response = client
        .get(format!("{url}/tmpl-stream"))
        .send()
        .await
        .expect("sse");
    assert_eq!(response.status(), 200);
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    read_until(&mut stream, ": ok", &mut buffer).await;

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "http-request",
                "requestPattern": { "urlPath": "/tmpl-trigger" }
            },
            "actions": [{
                "type": "send",
                "message": {
                    "body": "templated-body",
                    "headers": {
                        "event": "{{request.path}}",
                        "id": "{{request.method}}"
                    }
                },
                "channelTarget": {
                    "type": "request-initiated",
                    "channelType": "sse",
                    "requestPattern": { "urlPath": "/tmpl-stream" }
                }
            }]
        }),
    )
    .await;

    client
        .get(format!("{url}/tmpl-trigger"))
        .send()
        .await
        .expect("trigger")
        .error_for_status()
        .expect("status");

    buffer.clear();
    let frame = read_until(&mut stream, "data: templated-body\r\n", &mut buffer).await;
    assert!(frame.contains("event: /tmpl-trigger\r\n"), "{frame}");
    assert!(frame.contains("id: GET\r\n"), "{frame}");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn sse_streams_events_with_service_fields_and_binary_base64() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "urlPath": "/sse" },
            "response": { "status": 200, "openSseChannel": true }
        }),
    )
    .await;

    let response = client.get(format!("{url}/sse")).send().await.expect("sse");
    assert_eq!(response.status(), 200);
    assert!(
        response.headers()["content-type"]
            .to_str()
            .expect("header")
            .starts_with("text/event-stream")
    );
    let mut stream = response.bytes_stream();
    let mut buffer = String::new();
    let initial = read_until(&mut stream, ": ok", &mut buffer).await;
    assert!(initial.contains(": ok"));

    let sent = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "SSE",
            "initiatingRequest": { "urlPath": "/sse" },
            "message": {
                "body": "hello",
                "headers": {
                    "event": "greeting",
                    "id": "evt-1",
                    "retry": "1000",
                    "comment": "keep-alive"
                }
            }
        }))
        .send()
        .await
        .expect("send");
    assert_eq!(sent.status(), 200);
    let body: Value = sent.json().await.expect("json");
    assert_eq!(body["channelsMessaged"], 1);

    buffer.clear();
    let frame = read_until(&mut stream, "data: hello\r\n", &mut buffer).await;
    assert!(frame.contains(": keep-alive\r\n"), "{frame}");
    assert!(frame.contains("id: evt-1\r\n"), "{frame}");
    assert!(frame.contains("event: greeting\r\n"), "{frame}");
    assert!(frame.contains("retry: 1000\r\n"), "{frame}");
    assert!(frame.contains("data: hello\r\n"), "{frame}");

    client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "SSE",
            "initiatingRequest": { "urlPath": "/sse" },
            "message": {
                "body": { "base64Data": "AQID" },
                "headers": { "event": "binary" }
            }
        }))
        .send()
        .await
        .expect("send binary")
        .error_for_status()
        .expect("status");
    buffer.clear();
    let binary = read_until(&mut stream, "data: AQID\r\n", &mut buffer).await;
    assert!(binary.contains("event: binary\r\n"), "{binary}");

    client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "SSE",
            "initiatingRequest": { "urlPath": "/sse" },
            "message": {
                "body": "safe",
                "headers": { "event": "bad\nname", "id": "ok" }
            }
        }))
        .send()
        .await
        .expect("send unsafe")
        .error_for_status()
        .expect("status");
    buffer.clear();
    let safe = read_until(&mut stream, "data: safe\r\n", &mut buffer).await;
    assert!(!safe.contains("event:"), "CRLF injected: {safe}");
    assert!(safe.contains("id: ok\r\n"), "{safe}");

    drop(stream);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let channels: Value = client
            .get(format!("{url}/__admin/channels"))
            .send()
            .await
            .expect("channels")
            .json()
            .await
            .expect("json");
        if channels["channels"].as_array().is_some_and(Vec::is_empty) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "sse channel was not cleaned up: {channels}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn sse_rejects_line_breaks_in_stub_service_fields() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    for body in [
        json!({ "body": "a\nb" }),
        json!({ "body": "hello", "headers": { "event": "a\r\nb" } }),
        json!({ "body": "hello", "headers": { "comment": "a\nb" } }),
    ] {
        let response = create_message_mapping(
            &client,
            &url,
            json!({
                "trigger": {
                    "type": "message",
                    "channel": { "type": "sse" }
                },
                "actions": [{
                    "type": "send",
                    "message": body,
                    "channelTarget": {
                        "type": "request-initiated",
                        "channelType": "sse",
                        "requestPattern": { "urlPath": "/sse" }
                    }
                }]
            }),
        )
        .await;
        assert_eq!(response.status(), 422, "{body}");
        let error: Value = response.json().await.expect("json");
        assert_eq!(error["errors"][0]["code"], 10);
    }

    server.stop().await.expect("stop");
}

async fn wait_for_sent(client: &reqwest::Client, url: &str, body: &str) -> Value {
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
        if let Some(event) = events["messageServeEvents"].as_array().and_then(|events| {
            events
                .iter()
                .find(|event| event["eventType"] == "sent" && event["message"]["body"] == body)
        }) {
            return event.clone();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "sent event not found: {events}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn fixed_channels_send_echo_template_and_conflicts() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let provider = client
        .post(format!("{url}/__admin/channel-providers"))
        .json(&json!({ "name": "events", "driverType": "in-memory" }))
        .send()
        .await
        .expect("provider");
    assert_eq!(provider.status(), 201);

    let channel: Value = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "orders" }))
        .send()
        .await
        .expect("channel")
        .json()
        .await
        .expect("json");
    assert_eq!(channel["type"], "fixed");
    assert_eq!(channel["providerName"], "events");
    assert_eq!(channel["channelName"], "orders");

    let conflict = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "orders" }))
        .send()
        .await
        .expect("conflict");
    assert_eq!(conflict.status(), 409);

    let missing = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "missing" }))
        .send()
        .await
        .expect("missing");
    assert_eq!(missing.status(), 201);

    let unknown_provider = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "nope", "channelName": "orders" }))
        .send()
        .await
        .expect("unknown provider");
    assert_eq!(unknown_provider.status(), 422);

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": {
                    "type": "fixed",
                    "channelProvider": "events",
                    "channelName": { "equalTo": "orders" }
                },
                "message": { "body": { "equalTo": "ping" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "pong" },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }),
    )
    .await;

    let sent = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "FIXED",
            "providerName": "events",
            "channelName": "orders",
            "message": { "body": "ping" }
        }))
        .send()
        .await
        .expect("send");
    assert_eq!(sent.status(), 200);
    let event = wait_for_sent(&client, &url, "pong").await;
    assert_eq!(event["channel"]["type"], "fixed");

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": { "type": "fixed", "channelProvider": "events" },
                "message": { "body": { "equalTo": "hello" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "Received: {{message.body}}" },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }),
    )
    .await;
    client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "FIXED",
            "providerName": "events",
            "channelName": "orders",
            "message": { "body": "hello" }
        }))
        .send()
        .await
        .expect("send hello")
        .error_for_status()
        .expect("status");
    wait_for_sent(&client, &url, "Received: hello").await;

    let missing_endpoint = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "FIXED",
            "providerName": "events",
            "channelName": "notifications",
            "message": { "body": "x" }
        }))
        .send()
        .await
        .expect("send missing");
    assert_eq!(missing_endpoint.status(), 404);

    // An action targeting a non-existent fixed channel aborts the send.
    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": { "type": "fixed", "channelProvider": "events" },
                "message": { "body": { "equalTo": "trigger" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "response" },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "notifications"
                }
            }]
        }),
    )
    .await;
    let action_error = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "FIXED",
            "providerName": "events",
            "channelName": "orders",
            "message": { "body": "trigger" }
        }))
        .send()
        .await
        .expect("send trigger");
    assert_eq!(action_error.status(), 404);

    let channels: Value = client
        .get(format!("{url}/__admin/channels"))
        .send()
        .await
        .expect("channels")
        .json()
        .await
        .expect("json");
    assert_eq!(channels["meta"]["total"], 2);

    assert_eq!(
        client
            .delete(format!(
                "{url}/__admin/channels/{}",
                channel["id"].as_str().expect("id")
            ))
            .send()
            .await
            .expect("delete channel")
            .status(),
        200
    );

    server.stop().await.expect("stop");
}
