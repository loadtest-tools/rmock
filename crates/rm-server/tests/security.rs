// SPDX-License-Identifier: Apache-2.0

//! Security regression tests: traversal, oversized input, framing and header
//! injection.

use std::net::{IpAddr, Ipv4Addr};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn start_with(config: RmockConfig) -> RmockServer {
    RmockServer::start_with(config).await.expect("server")
}

fn local_config() -> RmockConfig {
    RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config")
}

#[tokio::test]
async fn admin_files_reject_path_traversal() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("secret.txt"), b"TOP-SECRET").expect("secret");
    std::fs::create_dir_all(dir.path().join("__files")).expect("files dir");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(dir.path())
        .build()
        .expect("config");
    let server = start_with(config).await;
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    for path in [
        "/__admin/files/../secret.txt",
        "/__admin/files/%2e%2e/secret.txt",
        "/__admin/files/..%2fsecret.txt",
        "/__admin/files/%2e%2e%2fsecret.txt",
    ] {
        let response = client
            .get(format!("{url}{path}"))
            .send()
            .await
            .expect("request");
        assert!(
            !(200..300).contains(&response.status().as_u16()),
            "{path} unexpectedly succeeded"
        );
        let body = response.text().await.unwrap_or_default();
        assert!(!body.contains("TOP-SECRET"), "{path} leaked a secret");
    }
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn body_file_name_cannot_escape_files_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("secret.txt"), b"TOP-SECRET").expect("secret");
    std::fs::create_dir_all(dir.path().join("__files")).expect("files dir");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(dir.path())
        .build()
        .expect("config");
    let server = start_with(config).await;
    let client = server.client();

    client
        .create_stub(
            &serde_json::from_value(json!({
                "request": { "method": "GET", "urlPath": "/secret" },
                "response": { "status": 200, "bodyFileName": "../secret.txt" }
            }))
            .expect("mapping"),
        )
        .await
        .expect("create");

    let response = reqwest::get(format!("{}/secret", server.uri().expect("url")))
        .await
        .expect("request");
    let body = response.text().await.unwrap_or_default();
    assert!(!body.contains("TOP-SECRET"), "traversal leaked a file");
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn oversized_request_body_is_rejected() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .max_request_body_size(64)
        .build()
        .expect("config");
    let server = start_with(config).await;
    let url = server.uri().expect("url");

    let response = reqwest::Client::new()
        .post(format!("{url}/upload"))
        .body("x".repeat(4096))
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 413);
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn ambiguous_content_length_and_transfer_encoding_is_not_smuggled() {
    let server = start_with(local_config()).await;
    server
        .client()
        .create_stub(
            &serde_json::from_value(json!({
                "request": { "method": "GET", "urlPath": "/smuggled" },
                "response": { "status": 200, "body": "SMUGGLED" }
            }))
            .expect("mapping"),
        )
        .await
        .expect("create");

    let address = format!("127.0.0.1:{}", server.http_port().expect("HTTP listener"));
    let mut stream = TcpStream::connect(address).await.expect("connect");
    let payload = "GET /smuggled HTTP/1.1\r\nHost: localhost\r\n\r\n";
    let request = format!(
        "POST / HTTP/1.1\r\nHost: localhost\r\nContent-Length: 4\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{payload}\r\n0\r\n\r\n",
        payload.len()
    );
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = Vec::new();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stream.read_to_end(&mut response),
    )
    .await;
    if let Ok(Ok(_)) = read {
        let text = String::from_utf8_lossy(&response);
        assert!(
            !text.contains("SMUGGLED"),
            "chunked body was interpreted as a second request"
        );
        assert!(
            text.matches("HTTP/1.1 ").count() <= 1,
            "server produced more than one response"
        );
    }
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn oversized_headers_do_not_reach_the_application() {
    let server = start_with(local_config()).await;
    let address = format!("127.0.0.1:{}", server.http_port().expect("HTTP listener"));
    let mut stream = TcpStream::connect(address).await.expect("connect");
    let huge = "a".repeat(64 * 1024);
    let request = format!("GET / HTTP/1.1\r\nHost: localhost\r\nX-Huge: {huge}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.expect("write");
    let mut response = Vec::new();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        stream.read_to_end(&mut response),
    )
    .await;
    if let Ok(Ok(_)) = read
        && !response.is_empty()
    {
        let text = String::from_utf8_lossy(&response);
        let first = text.lines().next().unwrap_or_default();
        assert!(
            first.contains(" 431 ") || first.contains(" 400 ") || first.contains(" 413 "),
            "oversized header was accepted: {first}"
        );
    }
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn partial_headers_time_out() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .header_read_timeout_ms(100)
        .build()
        .expect("config");
    let server = start_with(config).await;
    let address = format!("127.0.0.1:{}", server.http_port().expect("HTTP listener"));
    let mut stream = TcpStream::connect(address).await.expect("connect");
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nX-Slow:")
        .await
        .expect("write partial header");
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let mut buffer = [0u8; 1024];
    let read =
        tokio::time::timeout(std::time::Duration::from_secs(2), stream.read(&mut buffer)).await;
    match read {
        Ok(Ok(0)) => {}
        Ok(Ok(count)) => {
            let text = String::from_utf8_lossy(&buffer[..count]);
            assert!(
                text.starts_with("HTTP/1.1 408") || text.starts_with("HTTP/1.1 400"),
                "unexpected response after header timeout: {}",
                text.lines().next().unwrap_or_default()
            );
        }
        Ok(Err(_)) => {
            // The server reset the connection; the slow header was dropped.
        }
        Err(_) => panic!("connection was not closed after the header timeout"),
    }
    server.stop().await.expect("stop");
}

#[tokio::test]
async fn response_header_values_cannot_inject_crlf() {
    let server = start_with(local_config()).await;
    let client = server.client();
    let created = client
        .create_stub(
            &serde_json::from_value(json!({
                "request": { "method": "GET", "urlPath": "/inject" },
                "response": {
                    "status": 200,
                    "headers": { "X-Test": "ok\r\nX-Injected: yes" },
                    "body": "ok"
                }
            }))
            .expect("mapping"),
        )
        .await;

    if created.is_ok() {
        let response = reqwest::get(format!("{}/inject", server.uri().expect("url"))).await;
        if let Ok(response) = response {
            assert!(
                !response.headers().contains_key("x-injected"),
                "CRLF injection produced an extra header"
            );
        }
    }
    server.stop().await.expect("stop");
}

#[test]
fn secrets_are_not_in_debug_output() {
    let config = RmockConfig::builder()
        .admin_token_auth("super-secret-token")
        .https_keystore_password("super-secret-password")
        .proxy_via("http://proxy-user:proxy-password@proxy.test:3128")
        .build()
        .expect("config");
    let debug = format!("{config:?}");
    assert!(!debug.contains("super-secret-token"));
    assert!(!debug.contains("super-secret-password"));
    assert!(!debug.contains("proxy-password"));
    assert!(debug.contains("proxy.test"));
}
