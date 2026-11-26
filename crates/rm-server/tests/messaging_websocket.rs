// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    time::Duration,
};

use futures_util::{SinkExt as _, StreamExt as _};
use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message as WsMessage;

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

async fn create_message_mapping(client: &reqwest::Client, url: &str, body: Value) -> Value {
    let response = client
        .post(format!("{url}/__admin/message-mappings"))
        .json(&body)
        .send()
        .await
        .expect("create message mapping");
    assert_eq!(response.status(), 201);
    response.json().await.expect("json")
}

async fn open_websocket_stub(client: &reqwest::Client, url: &str, path: &str) {
    create_mapping(
        client,
        url,
        json!({
            "request": { "method": "GET", "urlPath": path },
            "response": { "status": 200, "openWebsocketChannel": true }
        }),
    )
    .await;
}

async fn ws_connect(
    url: &str,
    path: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let ws_url = format!("ws://{}{path}", url.trim_start_matches("http://"));
    let (stream, response) = tokio_tungstenite::connect_async(ws_url)
        .await
        .expect("websocket connect");
    assert_eq!(response.status(), 101);
    stream
}

async fn next_ws(
    stream: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> WsMessage {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("websocket read timeout")
        .expect("websocket closed")
        .expect("websocket message")
}

async fn wait_for_journal(
    client: &reqwest::Client,
    url: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let body: Value = client
            .get(format!("{url}/__admin/messages"))
            .send()
            .await
            .expect("messages")
            .json()
            .await
            .expect("json");
        if let Some(events) = body["messageServeEvents"].as_array()
            && let Some(event) = events.iter().find(|event| predicate(event))
        {
            return event.clone();
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("journal event not found: {body}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn websocket_upgrade_echo_journal_and_cleanup() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": {
                    "type": "websocket",
                    "initiatingRequestPattern": { "urlPath": "/ws" }
                },
                "message": { "body": { "equalTo": "hello" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "world" },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;

    let mut ws = ws_connect(&url, "/ws").await;
    ws.send(WsMessage::Text("hello".into()))
        .await
        .expect("send");
    assert_eq!(next_ws(&mut ws).await, WsMessage::Text("world".into()));

    let received = wait_for_journal(&client, &url, |event| {
        event["eventType"] == "received" && event["message"]["body"] == "hello"
    })
    .await;
    assert_eq!(received["wasMatched"], true);
    assert_eq!(received["channel"]["type"], "websocket");
    assert_eq!(received["channel"]["open"], true);
    assert_eq!(received["channel"]["initiatingRequest"]["url"], "/ws");
    assert!(received["stubMapping"]["id"].is_string());

    let sent = wait_for_journal(&client, &url, |event| {
        event["eventType"] == "sent" && event["message"]["body"] == "world"
    })
    .await;
    assert_eq!(sent["channel"]["type"], "websocket");

    ws.close(None).await.expect("close");
    drop(ws);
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
            "channel was not cleaned up: {channels}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn websocket_binary_messages_and_multiple_clients() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": { "type": "websocket" },
                "message": { "body": { "equalTo": "broadcast" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "fan-out" },
                "channelTarget": {
                    "type": "request-initiated",
                    "channelType": "websocket",
                    "requestPattern": { "urlPath": "/ws" }
                }
            }]
        }),
    )
    .await;

    let mut first = ws_connect(&url, "/ws").await;
    let mut second = ws_connect(&url, "/ws").await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    first
        .send(WsMessage::Text("broadcast".into()))
        .await
        .expect("send");
    assert_eq!(next_ws(&mut first).await, WsMessage::Text("fan-out".into()));
    assert_eq!(
        next_ws(&mut second).await,
        WsMessage::Text("fan-out".into())
    );

    let mut third = ws_connect(&url, "/ws").await;
    third
        .send(WsMessage::Binary(vec![1, 2, 3].into()))
        .await
        .expect("send binary");
    let event = wait_for_journal(&client, &url, |event| {
        event["eventType"] == "received" && event["message"]["base64Body"] == "AQID"
    })
    .await;
    assert_eq!(event["wasMatched"], false);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn websocket_idle_timeout_and_max_message_size_close_connections() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .websocket_idle_timeout_ms(200)
        .websocket_max_text_message_size(4)
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;

    let mut idle = ws_connect(&url, "/ws").await;
    let message = tokio::time::timeout(Duration::from_secs(3), idle.next())
        .await
        .expect("idle timeout read")
        .expect("stream ended");
    match message {
        Ok(WsMessage::Close(Some(frame))) => assert_eq!(u16::from(frame.code), 1001),
        Ok(WsMessage::Close(None)) => {}
        Err(_) => {}
        Ok(other) => panic!("unexpected idle message: {other:?}"),
    }

    let mut size = ws_connect(&url, "/ws").await;
    size.send(WsMessage::Text("hello".into()))
        .await
        .expect("send");
    let message = tokio::time::timeout(Duration::from_secs(3), size.next())
        .await
        .expect("size timeout read")
        .expect("stream ended");
    match message {
        Ok(WsMessage::Close(Some(frame))) => {
            assert_eq!(u16::from(frame.code), 1009);
        }
        Ok(WsMessage::Close(None)) | Err(_) => {}
        Ok(other) => panic!("unexpected size message: {other:?}"),
    }

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn websocket_admin_send_and_http_triggers() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;
    let mut ws = ws_connect(&url, "/ws").await;

    let sent = client
        .post(format!("{url}/__admin/channels/send"))
        .json(&json!({
            "type": "WEBSOCKET",
            "initiatingRequest": { "urlPath": "/ws" },
            "message": { "body": "from-admin" }
        }))
        .send()
        .await
        .expect("send channel message");
    assert_eq!(sent.status(), 200);
    let body: Value = sent.json().await.expect("json");
    assert_eq!(body["channelsMessaged"], 1);
    assert_eq!(next_ws(&mut ws).await, WsMessage::Text("from-admin".into()));

    // HTTP request trigger sends to a fixed channel.
    client
        .post(format!("{url}/__admin/channel-providers"))
        .json(&json!({ "name": "events", "driverType": "in-memory" }))
        .send()
        .await
        .expect("provider");
    let created: Value = client
        .post(format!("{url}/__admin/channels"))
        .json(&json!({ "providerName": "events", "channelName": "orders" }))
        .send()
        .await
        .expect("channel")
        .json()
        .await
        .expect("json");
    assert_eq!(created["type"], "fixed");

    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "urlPath": "/api/orders" },
            "response": { "status": 200, "body": "ok" }
        }),
    )
    .await;
    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "http-request",
                "requestPattern": { "urlPath": "/api/orders" }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "order-created" },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }),
    )
    .await;

    let response = client
        .get(format!("{url}/api/orders"))
        .send()
        .await
        .expect("http");
    assert_eq!(response.status(), 200);

    let event = wait_for_journal(&client, &url, |event| {
        event["eventType"] == "sent" && event["message"]["body"] == "order-created"
    })
    .await;
    assert_eq!(event["channel"]["type"], "fixed");
    assert_eq!(event["channel"]["providerName"], "events");
    assert_eq!(event["channel"]["channelName"], "orders");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn websocket_message_bodies_resolve_files_and_stores() {
    let dir = tempfile::tempdir().expect("tempdir");
    let files = dir.path().join("__files");
    std::fs::create_dir_all(&files).expect("files dir");
    std::fs::write(files.join("message-body.txt"), "Hello from file!").expect("text file");
    std::fs::write(
        files.join("binary-body.bin"),
        [0x01, 0x02, 0x03, 0x04, 0x05],
    )
    .expect("binary file");

    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(dir.path().to_path_buf())
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;
    let mut ws = ws_connect(&url, "/ws").await;

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": { "type": "message", "message": { "body": { "equalTo": "file" } } },
            "actions": [{
                "type": "send",
                "message": { "body": { "filePath": "message-body.txt" } },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;
    ws.send(WsMessage::Text("file".into())).await.expect("send");
    assert_eq!(
        next_ws(&mut ws).await,
        WsMessage::Text("Hello from file!".into())
    );

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": { "type": "message", "message": { "body": { "equalTo": "binfile" } } },
            "actions": [{
                "type": "send",
                "message": { "body": { "format": "binary", "filePath": "binary-body.bin" } },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;
    ws.send(WsMessage::Text("binfile".into()))
        .await
        .expect("send");
    assert_eq!(
        next_ws(&mut ws).await,
        WsMessage::Binary(vec![0x01, 0x02, 0x03, 0x04, 0x05].into())
    );

    server.messaging().stores().put_blob(
        "binaryStore",
        "binaryKey",
        vec![0x10, 0x20, 0x30, 0x40, 0x50],
    );
    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": { "type": "message", "message": { "body": { "equalTo": "storebin" } } },
            "actions": [{
                "type": "send",
                "message": {
                    "body": {
                        "format": "binary",
                        "dataStore": "binaryStore",
                        "dataRef": "binaryKey"
                    }
                },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;
    ws.send(WsMessage::Text("storebin".into()))
        .await
        .expect("send");
    assert_eq!(
        next_ws(&mut ws).await,
        WsMessage::Binary(vec![0x10, 0x20, 0x30, 0x40, 0x50].into())
    );

    server.messaging().stores().put_object(
        "objectStore",
        "objectKey",
        json!({ "key": "value", "number": 42 }),
    );
    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": { "type": "message", "message": { "body": { "equalTo": "storeobject" } } },
            "actions": [{
                "type": "send",
                "message": {
                    "body": {
                        "dataStore": "objectStore",
                        "dataRef": "objectKey"
                    }
                },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;
    ws.send(WsMessage::Text("storeobject".into()))
        .await
        .expect("send");
    let text = match next_ws(&mut ws).await {
        WsMessage::Text(text) => text.to_string(),
        other => panic!("expected text, got {other:?}"),
    };
    let parsed: Value = serde_json::from_str(&text).expect("json");
    assert_eq!(parsed, json!({ "key": "value", "number": 42 }));

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn websocket_message_templating_uses_incoming_message() {
    let server = start(base_config()).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();
    open_websocket_stub(&client, &url, "/ws").await;

    create_message_mapping(
        &client,
        &url,
        json!({
            "trigger": {
                "type": "message",
                "channel": { "type": "websocket" },
                "message": { "body": { "equalTo": "hi" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": "Received: {{message.body}}" },
                "channelTarget": { "type": "originating" }
            }]
        }),
    )
    .await;

    let mut ws = ws_connect(&url, "/ws").await;
    ws.send(WsMessage::Text("hi".into())).await.expect("send");
    assert_eq!(
        next_ws(&mut ws).await,
        WsMessage::Text("Received: hi".into())
    );

    server.stop().await.expect("stop");
}
