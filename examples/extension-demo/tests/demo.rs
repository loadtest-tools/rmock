// SPDX-License-Identifier: Apache-2.0

use std::net::{IpAddr, Ipv4Addr};

use extension_demo::DemoExtension;
use rm_core::RmockConfig;
use rm_server::RmockServerBuilder;
use serde_json::json;

#[tokio::test]
async fn demo_extension_transforms_and_listens() {
    let extension = DemoExtension::new();
    let server = RmockServerBuilder::new()
        .config(
            RmockConfig::builder()
                .port(0)
                .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
                .build()
                .expect("config"),
        )
        .extension(extension.clone())
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("url");
    let client = reqwest::Client::new();

    let created = client
        .post(format!("{url}/__admin/mappings"))
        .json(&json!({
            "request": { "urlPath": "/demo" },
            "response": {
                "status": 200,
                "body": "hello",
                "transformers": ["demo"]
            },
            "serveEventListeners": [{ "name": "demo" }]
        }))
        .send()
        .await
        .expect("create");
    assert_eq!(created.status(), 201);

    let response = client
        .get(format!("{url}/demo"))
        .send()
        .await
        .expect("request");
    assert_eq!(response.text().await.expect("body"), "HELLO");
    assert_eq!(extension.completed_requests(), 1);

    server.stop().await.expect("stop");
}
