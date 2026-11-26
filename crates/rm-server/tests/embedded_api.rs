// SPDX-License-Identifier: Apache-2.0

use std::{
    net::TcpListener,
    time::{Duration, Instant},
};

use rm_client::dsl::*;
use rm_core::{AdminAuth, RmockConfig};
use rm_server::RmockServer;
use serde_json::json;

#[tokio::test]
async fn dynamic_port_is_available_immediately() {
    let server = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("server");
    let port = server.http_port().expect("http port");
    assert_ne!(port, 0);
    assert_eq!(server.port(), Some(port));
    assert_eq!(server.uri(), Some(format!("http://127.0.0.1:{port}")));
    assert!(server.https_uri().is_none());
}

#[tokio::test]
async fn multiple_servers_share_one_process() {
    let first = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("first");
    let second = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("second");
    assert_ne!(first.http_port(), second.http_port());
}

#[tokio::test]
async fn port_conflicts_return_typed_errors() {
    let first = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("first");
    let port = first.http_port().expect("port");
    let error = RmockServer::builder()
        .bind_localhost()
        .port(port)
        .start()
        .await
        .expect_err("port conflict");
    assert!(error.is_address_in_use(), "unexpected error: {error}");
}

#[tokio::test]
async fn stop_releases_the_listener() {
    let server = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("server");
    let port = server.http_port().expect("port");
    server.stop().await.expect("stop");

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                drop(listener);
                break;
            }
            Err(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("port {port} was not released: {error}"),
        }
    }
}

#[tokio::test]
async fn drop_releases_the_listener() {
    let server = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("server");
    let port = server.http_port().expect("port");
    drop(server);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match TcpListener::bind(("127.0.0.1", port)) {
            Ok(listener) => {
                drop(listener);
                break;
            }
            Err(_) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            Err(error) => panic!("port {port} was not released: {error}"),
        }
    }
}

#[tokio::test]
async fn stub_guard_and_client_helpers_work() {
    let server = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .start()
        .await
        .expect("server");
    let guard = server
        .stub_for(get(url_path_equal_to("/embedded")).will_return(ok_json(json!({ "ok": true }))))
        .await
        .expect("stub");
    let id = guard.id().expect("id");
    assert!(server.client().get_stub(id).await.is_ok());

    let pattern = get(url_path_equal_to("/embedded"))
        .to_request_pattern()
        .expect("pattern");
    let http = reqwest::get(format!("{}/embedded", server.uri().expect("uri")))
        .await
        .expect("request");
    assert_eq!(http.status().as_u16(), 200);
    server
        .client()
        .verify(exactly(1), &pattern)
        .await
        .expect("verify");
    server
        .verify(exactly(1), &pattern)
        .await
        .expect("server verify");

    guard.remove().await.expect("remove");
    assert!(server.client().all_stubs().await.expect("list").is_empty());
}

#[tokio::test]
async fn debug_output_redacts_secrets() {
    let server = RmockServer::builder()
        .bind_localhost()
        .port(0)
        .admin_auth(AdminAuth::basic("user", "super-secret"))
        .start()
        .await
        .expect("server");
    let debug = format!("{server:?}");
    assert!(debug.contains("*****") || debug.contains("SecretString(***)"));
    assert!(!debug.contains("super-secret"));

    let builder = RmockServer::builder().admin_auth(AdminAuth::token("another-secret"));
    let debug = format!("{builder:?}");
    assert!(!debug.contains("another-secret"));
}

#[tokio::test]
async fn builder_exposes_cli_settings() {
    let config = RmockConfig::default();
    let _builder = RmockServer::builder()
        .config(config)
        .port(0)
        .bind_localhost()
        .global_response_templating(true)
        .enable_stub_cors(true)
        .request_journal_enabled(false)
        .configure(|config| {
            config.max_request_body_size = 1024;
        });
}
