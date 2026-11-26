// SPDX-License-Identifier: Apache-2.0

use std::time::Duration;

use rm_client::{ClientError, Page, RecordSpec, dsl::*, exactly};
use rm_core::{AdminAuth, DelayDistribution, GlobalSettings};
use rm_test::{TestServer, block_on};
use serde_json::json;

#[tokio::test]
async fn client_crud_pagination_and_near_misses() {
    let server = TestServer::start().await.expect("server");
    let client = server.client();

    for index in 0..3 {
        let stub = get(url_path_equal_to(format!("/item/{index}")))
            .named(format!("item-{index}"))
            .will_return(ok_json(json!({ "index": index })));
        client
            .create_stub(&stub.to_mapping().expect("mapping"))
            .await
            .expect("create");
    }

    let first = client.list_stubs(Page::first(2)).await.expect("list");
    assert_eq!(first.total, 3);
    assert_eq!(first.mappings.len(), 2);
    assert!(first.has_more());

    let all = client.all_stubs().await.expect("all");
    assert_eq!(all.len(), 3);

    let id = all[0].id;
    let fetched = client.get_stub(id).await.expect("get");
    assert_eq!(fetched.id, id);

    let mut updated = fetched.clone();
    updated.name = Some("renamed".to_owned());
    let updated = client.update_stub(&updated).await.expect("update");
    assert_eq!(updated.name.as_deref(), Some("renamed"));

    client.remove_stub(id).await.expect("remove");
    assert_eq!(client.all_stubs().await.expect("all").len(), 2);
    client.clear_stubs().await.expect("clear");
    assert!(client.all_stubs().await.expect("all").is_empty());

    let missing = client.get_stub(id).await.expect_err("missing");
    assert_eq!(missing.status(), Some(404));
}

#[tokio::test]
async fn client_auth_modes_are_honoured() {
    for auth in [
        AdminAuth::basic("user", "pass"),
        AdminAuth::token("secret"),
        AdminAuth::header("X-Api-Key", "secret"),
    ] {
        let server = TestServer::builder()
            .admin_auth(auth)
            .start()
            .await
            .expect("server");
        server
            .client()
            .health()
            .await
            .expect("authenticated health");

        let unauthenticated = reqwest::get(format!("{}/__admin/health", server.uri()))
            .await
            .expect("request");
        assert_eq!(unauthenticated.status().as_u16(), 401);
    }
}

#[tokio::test]
async fn verification_reports_near_misses() {
    let server = TestServer::start().await.expect("server");
    let _guard = server
        .stub_for(get(url_path_equal_to("/expected")).will_return(ok()))
        .await
        .expect("stub");

    server.get("/actual").await.expect("unmatched request");

    let pattern = get(url_path_equal_to("/expected"))
        .to_request_pattern()
        .expect("pattern");
    let count = server
        .client()
        .count_requests(&pattern)
        .await
        .expect("count");
    assert_eq!(count.count, 0);

    let error = server
        .verify(exactly(1), &pattern)
        .await
        .expect_err("verification failure");
    assert_eq!(error.count, 0);
    assert!(!error.near_misses.is_empty());
    assert!(error.message().contains("near misses"));
}

#[tokio::test]
async fn scenarios_and_settings_flow() {
    let server = TestServer::start().await.expect("server");
    let client = server.client();

    client
        .create_stub(
            &get(url_path_equal_to("/state"))
                .scenario("flow", "Started", "Next")
                .will_return(ok_json(json!({ "state": "started" })))
                .to_mapping()
                .expect("mapping"),
        )
        .await
        .expect("create");
    client
        .create_stub(
            &get(url_path_equal_to("/state"))
                .scenario("flow", "Next", "Done")
                .will_return(ok_json(json!({ "state": "next" })))
                .to_mapping()
                .expect("mapping"),
        )
        .await
        .expect("create");

    let scenarios = client.get_scenarios().await.expect("scenarios");
    assert_eq!(scenarios.len(), 1);
    assert_eq!(scenarios[0].name, "flow");
    let _ = server.get("/state").await.expect("first");
    client
        .set_scenario_state("flow", "Next")
        .await
        .expect("set state");
    let scenarios = client.get_scenarios().await.expect("scenarios");
    assert_eq!(scenarios[0].state, "Next");

    let settings = GlobalSettings {
        fixed_delay: Some(5),
        delay_distribution: Some(DelayDistribution::Uniform { lower: 1, upper: 5 }),
        ..GlobalSettings::default()
    };
    client.update_settings(&settings).await.expect("settings");
    let fetched = client.get_settings().await.expect("settings");
    assert_eq!(fetched.fixed_delay, Some(5));
    client.reset().await.expect("reset");
}

#[tokio::test]
async fn snapshot_and_recording_errors_are_typed() {
    let server = TestServer::start().await.expect("server");
    let snapshot = server
        .client()
        .snapshot(&RecordSpec::default())
        .await
        .expect("snapshot");
    assert!(snapshot.mappings.is_empty());

    let error = server
        .client()
        .stop_recording()
        .await
        .expect_err("not recording");
    assert_eq!(error.status(), Some(400));
    assert!(matches!(error, ClientError::Api { .. }));
}

#[tokio::test]
async fn fixtures_load_and_match_paths() {
    let server = TestServer::start().await.expect("server");
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(
        dir.path().join("one.json"),
        serde_json::to_string_pretty(&json!({
            "mappings": [{
                "request": { "method": "GET", "urlPath": "/fixture" },
                "response": { "status": 200, "body": "fixture" }
            }]
        }))
        .expect("json"),
    )
    .expect("write");

    let loaded = server.load_mappings(dir.path()).await.expect("load");
    assert_eq!(loaded.len(), 1);
    let response = server.get("/fixture").await.expect("request");
    let _ = response.assert_status(200).assert_body("fixture");
}

#[tokio::test]
async fn messaging_admin_helpers_respond() {
    let server = TestServer::start().await.expect("server");
    let client = server.client();
    client.channels().await.expect("channels");
    client.channel_providers().await.expect("providers");
    client.messages().await.expect("messages");
    client.message_mappings().await.expect("message mappings");
}

#[tokio::test]
async fn files_api_roundtrips() {
    let server = TestServer::start().await.expect("server");
    let client = server.client();
    client
        .put_file("nested/a.txt", b"hello")
        .await
        .expect("put");
    assert_eq!(
        client.get_file("nested/a.txt").await.expect("get"),
        b"hello"
    );
    assert!(
        client
            .list_files()
            .await
            .expect("list")
            .iter()
            .any(|name| name.contains("a.txt"))
    );
    client.delete_file("nested/a.txt").await.expect("delete");
    let error = client.get_file("nested/a.txt").await.expect_err("missing");
    assert_eq!(error.status(), Some(404));
}

#[tokio::test]
async fn multiple_servers_are_isolated() {
    let first = TestServer::start().await.expect("first");
    let second = TestServer::start().await.expect("second");
    assert_ne!(first.port(), second.port());

    first
        .stub_for(get(url_path_equal_to("/only-first")).will_return(ok()))
        .await
        .expect("stub");

    let hit = second.get("/only-first").await.expect("request");
    assert_eq!(hit.status, 404);
}

#[tokio::test]
async fn stub_guard_drop_removes_mapping() {
    let server = TestServer::start().await.expect("server");
    let guard = server
        .stub_for(get(url_path_equal_to("/drop")).will_return(ok()))
        .await
        .expect("stub");
    drop(guard);

    for _ in 0..100 {
        if server.client().all_stubs().await.expect("list").is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("stub guard did not remove the mapping");
}

#[tokio::test]
async fn tls_client_uses_explicit_danger_mode() {
    let server = TestServer::builder()
        .https_port(0)
        .configure(|config| {
            config.disable_http = true;
        })
        .start()
        .await
        .expect("tls server");
    let client = server
        .client_builder()
        .danger_accept_invalid_certs()
        .build()
        .expect("client");
    client.health().await.expect("health");
}

#[test]
fn sync_blocking_client_works() {
    let server = TestServer::start_blocking().expect("server");
    block_on(async {
        server
            .client()
            .create_stub(
                &post(url_path_equal_to("/echo"))
                    .will_return(created().body("created"))
                    .to_mapping()
                    .expect("mapping"),
            )
            .await
            .expect("create");
    });
    let response = block_on(server.request("POST", "/echo").send()).expect("request");
    let _ = response.assert_status(201).assert_body("created");
}

#[tokio::test]
async fn debug_does_not_expose_secrets() {
    let server = TestServer::builder()
        .admin_auth(AdminAuth::token("super-secret-token"))
        .start()
        .await
        .expect("server");
    let debug = format!("{:?}", server.client());
    assert!(!debug.contains("super-secret-token"));
}
