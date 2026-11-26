// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    sync::Arc,
    time::Instant,
};

use async_trait::async_trait;
use rm_core::{ChunkedDribbleDelay, Entity, Fault, Request, Response};
use rm_http::{Handler, HttpServerOptions, ServerHandle, start};
use serde_json::{Value, json};

struct EchoHandler;

#[async_trait]
impl Handler for EchoHandler {
    async fn handle(&self, request: Request) -> Response {
        match request.path().as_str() {
            "/delay" => {
                return Response::ok()
                    .with_delay(50)
                    .with_body(Entity::text("delayed"));
            }
            "/dribble" => {
                return Response::ok()
                    .with_body(Entity::text("0123456789"))
                    .with_chunked_dribble(ChunkedDribbleDelay {
                        number_of_chunks: 5,
                        total_duration: 100,
                    });
            }
            "/fault" => {
                return Response::ok().with_fault(Fault::EmptyResponse);
            }
            "/204" => {
                return Response::new(204).with_body(Entity::text("ignored"));
            }
            "/status" => {
                return Response::new(418).with_status_message("I am a teapot");
            }
            _ => {}
        }

        let body = request
            .body
            .as_text()
            .map(ToOwned::to_owned)
            .or_else(|| {
                request
                    .body
                    .as_bytes()
                    .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
            })
            .unwrap_or_default();

        let headers: serde_json::Map<String, Value> = request
            .headers
            .iter()
            .map(|header| {
                let values: Vec<Value> = header
                    .values()
                    .iter()
                    .map(|value| Value::String(value.clone()))
                    .collect();
                (
                    header.name().to_owned(),
                    if values.len() == 1 {
                        values[0].clone()
                    } else {
                        Value::Array(values)
                    },
                )
            })
            .collect();

        Response::new(200)
            .with_header("Content-Type", "application/json")
            .with_body(Entity::json(json!({
                "method": request.method.as_str(),
                "path": request.path().as_str(),
                "query": request.query().as_str(),
                "headers": headers,
                "body": body,
                "protocol": request.protocol.as_str(),
                "clientIp": request.client_ip.map(|ip| ip.to_string()),
                "scheme": request.scheme.as_str(),
            })))
    }
}

async fn start_echo(max_body_size: usize) -> (ServerHandle, String) {
    let options = HttpServerOptions {
        bind_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
        http_port: Some(0),
        max_request_body_size: max_body_size,
        ..HttpServerOptions::default()
    };
    let handle = start(options, Arc::new(EchoHandler))
        .await
        .expect("start server");
    let url = handle.http_url().expect("HTTP URL");
    (handle, url)
}

#[tokio::test]
async fn http11_preserves_path_query_headers_and_body() {
    let (server, url) = start_echo(1024).await;

    let response = reqwest::Client::new()
        .get(format!("{url}/hello?a=1&a=2"))
        .header("X-Test", "one")
        .header("X-Test", "two")
        .send()
        .await
        .expect("request");

    assert_eq!(response.status(), 200);
    let body: Value = serde_json::from_str(&response.text().await.expect("body")).expect("json");
    assert_eq!(body["method"], "GET");
    assert_eq!(body["path"], "/hello");
    assert_eq!(body["query"], "a=1&a=2");
    let headers = body["headers"].as_object().expect("headers object");
    let x_test = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("x-test"))
        .map(|(_, value)| value)
        .expect("x-test header");
    assert_eq!(x_test, &json!(["one", "two"]));
    assert_eq!(body["protocol"], "HTTP/1.1");
    assert_eq!(body["scheme"], "http");

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn post_body_reaches_the_handler() {
    let (server, url) = start_echo(1024).await;

    let response = reqwest::Client::new()
        .post(format!("{url}/echo"))
        .body("hello body")
        .send()
        .await
        .expect("request");

    let body: Value = serde_json::from_str(&response.text().await.expect("body")).expect("json");
    assert_eq!(body["body"], "hello body");

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn h2c_prior_knowledge_is_supported() {
    let (server, url) = start_echo(1024).await;

    let client = reqwest::Client::builder()
        .http2_prior_knowledge()
        .build()
        .expect("client");
    let response = client
        .get(format!("{url}/hello"))
        .send()
        .await
        .expect("request");

    assert_eq!(response.version(), reqwest::Version::HTTP_2);
    let body: Value = serde_json::from_str(&response.text().await.expect("body")).expect("json");
    assert_eq!(body["protocol"], "HTTP/2");

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn oversized_body_returns_413() {
    let (server, url) = start_echo(4).await;

    let response = reqwest::Client::new()
        .post(format!("{url}/echo"))
        .body("12345")
        .send()
        .await
        .expect("request");

    assert_eq!(response.status(), 413);
    let body: Value = serde_json::from_str(&response.text().await.expect("body")).expect("json");
    assert_eq!(body["errors"][0]["code"], 10);

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn head_returns_headers_without_body() {
    let (server, url) = start_echo(1024).await;

    let response = reqwest::Client::new()
        .head(format!("{url}/hello"))
        .send()
        .await
        .expect("request");

    assert_eq!(response.status(), 200);
    let content_length = response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    assert!(content_length > 0);
    assert!(response.bytes().await.expect("body").is_empty());

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn graceful_shutdown_stops_accepting_requests() {
    let (server, url) = start_echo(1024).await;

    let response = reqwest::get(format!("{url}/hello")).await.expect("request");
    assert_eq!(response.status(), 200);

    server.shutdown().await.expect("shutdown");

    let error = reqwest::get(format!("{url}/hello")).await;
    assert!(error.is_err());
}

#[tokio::test]
async fn delay_is_applied_before_response() {
    let (server, url) = start_echo(1024).await;
    let started = Instant::now();

    let response = reqwest::get(format!("{url}/delay")).await.expect("request");
    assert_eq!(response.status(), 200);
    assert!(started.elapsed().as_millis() >= 45, "delay was not applied");
    assert_eq!(response.text().await.expect("body"), "delayed");

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn chunked_dribble_uses_chunked_transfer_encoding() {
    let (server, url) = start_echo(1024).await;
    let started = Instant::now();

    let response = reqwest::get(format!("{url}/dribble"))
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("transfer-encoding")
            .and_then(|value| value.to_str().ok()),
        Some("chunked")
    );
    assert_eq!(response.text().await.expect("body"), "0123456789");
    assert!(
        started.elapsed().as_millis() >= 70,
        "dribble delay was too short"
    );

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn fault_closes_the_connection() {
    let (server, url) = start_echo(1024).await;

    let result = reqwest::get(format!("{url}/fault")).await;
    assert!(result.is_err(), "fault must not produce a normal response");

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn no_content_has_no_body() {
    let (server, url) = start_echo(1024).await;

    let response = reqwest::get(format!("{url}/204")).await.expect("request");
    assert_eq!(response.status(), 204);
    assert!(response.bytes().await.expect("body").is_empty());

    server.shutdown().await.expect("shutdown");
}

#[tokio::test]
async fn http11_status_message_is_sent() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    let (server, url) = start_echo(1024).await;
    let address = url.trim_start_matches("http://").to_owned();
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream
        .write_all(b"GET /status HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("read");
    let response = String::from_utf8_lossy(&response);
    assert!(
        response.starts_with("HTTP/1.1 418 I am a teapot"),
        "{response}"
    );

    server.shutdown().await.expect("shutdown");
}
