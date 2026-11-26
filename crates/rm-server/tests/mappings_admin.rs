// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    path::Path,
};

use rm_core::RmockConfig;
use rm_server::RmockServer;
use serde_json::{Value, json};

async fn start_server(root: &Path) -> RmockServer {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(root)
        .build()
        .expect("config");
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

async fn body_json(response: reqwest::Response) -> Value {
    serde_json::from_str(&response.text().await.expect("body")).expect("json")
}

#[tokio::test]
async fn mapping_crud_flow() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let create = post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "name": "hello",
            "priority": 1,
            "request": { "method": "GET", "urlPath": "/hello" },
            "response": {
                "status": 201,
                "jsonBody": { "ok": true },
                "headers": { "X-Test": "one" }
            }
        }),
    )
    .await;
    assert_eq!(create.status(), 201);
    let created = body_json(create).await;
    let id = created["id"].as_str().expect("id").to_owned();
    assert_eq!(created["name"], "hello");

    let listed = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("request");
    let listed = body_json(listed).await;
    assert_eq!(listed["mappings"].as_array().expect("mappings").len(), 1);
    assert_eq!(listed["meta"]["total"], 1);

    let fetched = client
        .get(format!("{url}/__admin/mappings/{id}"))
        .send()
        .await
        .expect("request");
    assert_eq!(fetched.status(), 200);
    assert_eq!(body_json(fetched).await["name"], "hello");

    let updated = client
        .put(format!("{url}/__admin/mappings/{id}"))
        .header("Content-Type", "application/json")
        .body(
            serde_json::to_string(&json!({
                "name": "updated",
                "request": { "method": "GET", "urlPath": "/hello" },
                "response": { "status": 200, "body": "updated" }
            }))
            .expect("json"),
        )
        .send()
        .await
        .expect("request");
    assert_eq!(updated.status(), 200);
    assert_eq!(body_json(updated).await["name"], "updated");

    let stub = client
        .get(format!("{url}/hello"))
        .send()
        .await
        .expect("request");
    assert_eq!(stub.status(), 200);
    assert_eq!(stub.text().await.expect("body"), "updated");

    let deleted = client
        .delete(format!("{url}/__admin/mappings/{id}"))
        .send()
        .await
        .expect("request");
    assert_eq!(deleted.status(), 200);

    let missing = client
        .get(format!("{url}/__admin/mappings/{id}"))
        .send()
        .await
        .expect("request");
    assert_eq!(missing.status(), 404);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn stub_serves_json_response() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let response = post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "method": "GET", "urlPath": "/json" },
            "response": { "status": 200, "jsonBody": { "hello": "world" } }
        }),
    )
    .await;
    assert_eq!(response.status(), 201);

    let stub = client
        .get(format!("{url}/json"))
        .send()
        .await
        .expect("request");
    assert_eq!(stub.status(), 200);
    assert_eq!(stub.headers()["content-type"], "application/json");
    assert_eq!(body_json(stub).await, json!({ "hello": "world" }));

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn duplicate_mapping_id_is_rejected() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();
    let id = "11111111-1111-4111-8111-111111111111";
    let mapping = json!({
        "id": id,
        "request": { "urlPath": "/a" },
        "response": { "status": 200 }
    });

    assert_eq!(
        post_json(&client, format!("{url}/__admin/mappings"), &mapping)
            .await
            .status(),
        201
    );
    let duplicate = post_json(&client, format!("{url}/__admin/mappings"), &mapping).await;
    assert_eq!(duplicate.status(), 400);
    let body = body_json(duplicate).await;
    assert_eq!(body["errors"][0]["code"], 109);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn metadata_find_and_remove() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/a" },
            "response": { "status": 200 },
            "metadata": { "team": "payments" }
        }),
    )
    .await;

    let found = post_json(
        &client,
        format!("{url}/__admin/mappings/find-by-metadata"),
        &json!({
            "matchesJsonPath": {
                "expression": "$.team",
                "equalTo": "payments"
            }
        }),
    )
    .await;
    assert_eq!(found.status(), 200);
    assert_eq!(body_json(found).await["meta"]["total"], 1);

    let removed = post_json(
        &client,
        format!("{url}/__admin/mappings/remove-by-metadata"),
        &json!({
            "matchesJsonPath": {
                "expression": "$.team",
                "equalTo": "payments"
            }
        }),
    )
    .await;
    assert_eq!(removed.status(), 200);
    assert_eq!(
        body_json(
            client
                .get(format!("{url}/__admin/mappings"))
                .send()
                .await
                .expect("request")
        )
        .await["meta"]["total"],
        0
    );

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn import_and_pagination() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let imported = post_json(
        &client,
        format!("{url}/__admin/mappings/import"),
        &json!({
            "mappings": [
                { "request": { "urlPath": "/a" }, "response": { "status": 200 } },
                { "request": { "urlPath": "/b" }, "response": { "status": 200 } }
            ],
            "importOptions": { "duplicatePolicy": "OVERWRITE" }
        }),
    )
    .await;
    assert_eq!(imported.status(), 200);

    let page = client
        .get(format!("{url}/__admin/mappings?limit=1&offset=0"))
        .send()
        .await
        .expect("request");
    let page = body_json(page).await;
    assert_eq!(page["mappings"].as_array().expect("mappings").len(), 1);
    assert_eq!(page["meta"]["total"], 2);

    let second = client
        .get(format!("{url}/__admin/mappings?limit=1&offset=1"))
        .send()
        .await
        .expect("request");
    let second = body_json(second).await;
    assert_ne!(page["mappings"][0]["id"], second["mappings"][0]["id"]);

    let invalid = client
        .get(format!("{url}/__admin/mappings?limit=nope"))
        .send()
        .await
        .expect("request");
    assert_eq!(invalid.status(), 400);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn persistent_mappings_survive_restart() {
    let dir = tempfile::tempdir().expect("temp dir");
    let mapping_file = {
        let server = start_server(dir.path()).await;
        let url = server.uri().expect("HTTP URL");
        let client = reqwest::Client::new();

        let created = post_json(
            &client,
            format!("{url}/__admin/mappings"),
            &json!({
                "persistent": true,
                "request": { "method": "GET", "urlPath": "/persisted" },
                "response": { "status": 200, "body": "persisted" }
            }),
        )
        .await;
        assert_eq!(created.status(), 201);
        let id = body_json(created).await["id"]
            .as_str()
            .expect("id")
            .to_owned();
        let path = dir.path().join("mappings").join(format!("{id}.json"));
        assert!(path.exists(), "persistent mapping should be saved");
        server.stop().await.expect("stop");
        path
    };

    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let listed = reqwest::get(format!("{url}/__admin/mappings"))
        .await
        .expect("request");
    let listed = body_json(listed).await;
    assert_eq!(listed["meta"]["total"], 1);
    assert!(mapping_file.exists());

    let stub = reqwest::get(format!("{url}/persisted"))
        .await
        .expect("request");
    assert_eq!(stub.status(), 200);
    assert_eq!(stub.text().await.expect("body"), "persisted");

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn save_endpoint_persists_all_mappings() {
    let dir = tempfile::tempdir().expect("temp dir");
    let server = start_server(dir.path()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let created = post_json(
        &client,
        format!("{url}/__admin/mappings"),
        &json!({
            "request": { "urlPath": "/a" },
            "response": { "status": 200 }
        }),
    )
    .await;
    assert_eq!(created.status(), 201);
    let id = body_json(created).await["id"]
        .as_str()
        .expect("id")
        .to_owned();
    assert!(
        !dir.path()
            .join("mappings")
            .join(format!("{id}.json"))
            .exists()
    );

    let saved = client
        .post(format!("{url}/__admin/mappings/save"))
        .send()
        .await
        .expect("request");
    assert_eq!(saved.status(), 200);
    assert!(
        dir.path()
            .join("mappings")
            .join(format!("{id}.json"))
            .exists()
    );

    server.stop().await.expect("stop");
}
