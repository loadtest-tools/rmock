// SPDX-License-Identifier: Apache-2.0

use std::{
    net::{IpAddr, Ipv4Addr},
    time::{Duration, Instant},
};

use rm_admin::{AdminRequestFilter, AdminRequestFilterAction};
use rm_core::{Request, Response, RmockConfig};
use rm_engine::{StubRequestFilter, StubRequestFilterAction};
use rm_server::{RmockServer, RmockServerBuilder};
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
    serde_json::from_str(&response.text().await.expect("body")).expect("json")
}

fn uuid_of(mapping: &Value) -> String {
    mapping["id"].as_str().expect("id").to_owned()
}

struct TagRequestFilter;

impl StubRequestFilter for TagRequestFilter {
    fn filter(&self, request: &Request) -> StubRequestFilterAction {
        if request.path().as_str() == "/blocked" {
            return StubRequestFilterAction::Stop(Response::new(451));
        }
        StubRequestFilterAction::Continue(request.clone().with_header("X-Filtered", "yes"))
    }
}

struct BlockMappingsFilter;

impl AdminRequestFilter for BlockMappingsFilter {
    fn filter(&self, request: &Request) -> AdminRequestFilterAction {
        if request.method.as_str() == "GET" && request.path().as_str() == "/__admin/mappings" {
            return AdminRequestFilterAction::Stop(Response::new(418));
        }
        AdminRequestFilterAction::Continue(request.clone())
    }
}

#[tokio::test]
async fn request_filter_hooks_can_continue_or_stop_requests() {
    let server = RmockServerBuilder::new()
        .config(base_config())
        .stub_request_filter(std::sync::Arc::new(TagRequestFilter))
        .admin_request_filter(std::sync::Arc::new(BlockMappingsFilter))
        .start()
        .await
        .expect("server");
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_mapping(
        &client,
        &url,
        json!({
            "request": {
                "method": "GET",
                "url": "/filtered",
                "headers": { "X-Filtered": { "equalTo": "yes" } }
            },
            "response": { "status": 200, "body": "filtered" }
        }),
    )
    .await;

    let filtered = client
        .get(format!("{url}/filtered"))
        .send()
        .await
        .expect("filtered");
    assert_eq!(filtered.status(), 200);
    assert_eq!(filtered.text().await.expect("body"), "filtered");

    let blocked = client
        .get(format!("{url}/blocked"))
        .send()
        .await
        .expect("blocked");
    assert_eq!(blocked.status(), 451);

    let admin_blocked = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("admin blocked");
    assert_eq!(admin_blocked.status(), 418);

    let health = client
        .get(format!("{url}/__admin/health"))
        .send()
        .await
        .expect("health");
    assert_eq!(health.status(), 200);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn settings_support_get_put_post_patch_and_global_delay() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let initial: Value = client
        .get(format!("{url}/__admin/settings"))
        .send()
        .await
        .expect("get settings")
        .json()
        .await
        .expect("json");
    assert_eq!(initial["settings"]["proxyPassThrough"], true);

    let put = client
        .put(format!("{url}/__admin/settings"))
        .json(&json!({ "fixedDelay": 25 }))
        .send()
        .await
        .expect("put settings");
    assert_eq!(put.status(), 200);
    assert!(put.text().await.expect("body").is_empty());

    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/slow" },
            "response": { "status": 200, "body": "slow" }
        }),
    )
    .await;

    let started = Instant::now();
    let response = client
        .get(format!("{url}/slow"))
        .send()
        .await
        .expect("slow request");
    assert_eq!(response.status(), 200);
    assert!(started.elapsed() >= Duration::from_millis(20));

    let wrapped = client
        .post(format!("{url}/__admin/settings"))
        .json(&json!({ "settings": { "fixedDelay": 0 } }))
        .send()
        .await
        .expect("post settings");
    assert_eq!(wrapped.status(), 200);

    let patched = client
        .patch(format!("{url}/__admin/settings/extended"))
        .json(&json!({ "extended": { "stage": 7 } }))
        .send()
        .await
        .expect("patch settings");
    assert_eq!(patched.status(), 200);
    assert_eq!(patched.json::<Value>().await.expect("json"), json!({}));

    let settings: Value = client
        .get(format!("{url}/__admin/settings"))
        .send()
        .await
        .expect("get settings")
        .json()
        .await
        .expect("json");
    assert_eq!(settings["settings"]["extended"]["stage"], 7);

    let invalid = client
        .put(format!("{url}/__admin/settings"))
        .json(&json!({
            "delayDistribution": { "type": "uniform", "lower": 100, "upper": 5 }
        }))
        .send()
        .await
        .expect("invalid settings");
    assert_eq!(invalid.status(), 422);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn files_api_reads_writes_lists_and_deletes() {
    let directory = tempfile::tempdir().expect("temp dir");
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .root_dir(directory.path())
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let put = client
        .put(format!("{url}/__admin/files/nested/body.txt"))
        .body("hello file")
        .send()
        .await
        .expect("put file");
    assert_eq!(put.status(), 200);
    let encoded = put.text().await.expect("body");
    assert!(encoded.starts_with('"'));
    assert!(encoded.len() > 2);

    let list: Value = client
        .get(format!("{url}/__admin/files"))
        .send()
        .await
        .expect("list files")
        .json()
        .await
        .expect("json");
    assert_eq!(list, json!(["nested/body.txt"]));

    let get = client
        .get(format!("{url}/__admin/files/nested/body.txt"))
        .send()
        .await
        .expect("get file");
    assert_eq!(get.status(), 200);
    assert_eq!(get.headers()["content-type"], "text/plain");
    assert_eq!(get.text().await.expect("body"), "hello file");

    let missing = client
        .get(format!("{url}/__admin/files/missing.txt"))
        .send()
        .await
        .expect("missing file");
    assert_eq!(missing.status(), 404);

    let traversal = client
        .put(format!("{url}/__admin/files/..%5Csecret.txt"))
        .body("escape")
        .send()
        .await
        .expect("traversal");
    assert_eq!(traversal.status(), 403);

    let delete = client
        .delete(format!("{url}/__admin/files/nested/body.txt"))
        .send()
        .await
        .expect("delete file");
    assert_eq!(delete.status(), 200);
    let list: Value = client
        .get(format!("{url}/__admin/files"))
        .send()
        .await
        .expect("list files")
        .json()
        .await
        .expect("json");
    assert_eq!(list, json!([]));

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn basic_auth_protects_admin_but_allows_cors_preflight() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .admin_basic_auth("admin", "secret")
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let denied = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("denied");
    assert_eq!(denied.status(), 401);
    assert!(denied.headers().contains_key("www-authenticate"));

    let wrong = client
        .get(format!("{url}/__admin/mappings"))
        .basic_auth("admin", Some("wrong"))
        .send()
        .await
        .expect("wrong");
    assert_eq!(wrong.status(), 401);

    let allowed = client
        .get(format!("{url}/__admin/mappings"))
        .basic_auth("admin", Some("secret"))
        .send()
        .await
        .expect("allowed");
    assert_eq!(allowed.status(), 200);

    let preflight = client
        .request(reqwest::Method::OPTIONS, format!("{url}/__admin/mappings"))
        .header("Origin", "http://example.test")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .expect("preflight");
    assert_eq!(preflight.status(), 200);
    assert_eq!(
        preflight.headers()["access-control-allow-origin"],
        "http://example.test"
    );

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn token_and_header_authentication_are_supported() {
    let token_config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .admin_token_auth("token-value")
        .build()
        .expect("config");
    let token_server = start(token_config).await;
    let token_url = token_server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    assert_eq!(
        client
            .get(format!("{token_url}/__admin/health"))
            .send()
            .await
            .expect("request")
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{token_url}/__admin/health"))
            .bearer_auth("token-value")
            .send()
            .await
            .expect("request")
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{token_url}/__admin/health"))
            .header("Authorization", "Token token-value")
            .send()
            .await
            .expect("request")
            .status(),
        200
    );
    token_server.stop().await.expect("stop");

    let header_config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .admin_header_auth("X-Api-Key", "header-value")
        .build()
        .expect("config");
    let header_server = start(header_config).await;
    let header_url = header_server.uri().expect("HTTP URL");

    assert_eq!(
        client
            .get(format!("{header_url}/__admin/health"))
            .send()
            .await
            .expect("request")
            .status(),
        401
    );
    assert_eq!(
        client
            .get(format!("{header_url}/__admin/health"))
            .header("X-Api-Key", "header-value")
            .send()
            .await
            .expect("request")
            .status(),
        200
    );
    header_server.stop().await.expect("stop");
}

#[tokio::test]
async fn admin_https_requirement_rejects_plain_http() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .admin_require_https(true)
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("HTTP URL");

    let response = reqwest::get(format!("{url}/__admin/health"))
        .await
        .expect("request");
    assert_eq!(response.status(), 403);
    let body: Value = response.json().await.expect("json");
    assert_eq!(body["errors"][0]["code"], 40);
    assert_eq!(
        body["errors"][0]["title"],
        "HTTPS is required for accessing the admin API"
    );

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn stub_cors_is_applied_to_responses_and_preflight() {
    let config = RmockConfig::builder()
        .port(0)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .enable_stub_cors(true)
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/cors" },
            "response": { "status": 200, "body": "ok" }
        }),
    )
    .await;

    let response = client
        .get(format!("{url}/cors"))
        .header("Origin", "http://app.test")
        .send()
        .await
        .expect("request");
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers()["access-control-allow-origin"],
        "http://app.test"
    );

    let preflight = client
        .request(reqwest::Method::OPTIONS, format!("{url}/cors"))
        .header("Origin", "http://app.test")
        .header("Access-Control-Request-Method", "GET")
        .header("Access-Control-Request-Headers", "x-token")
        .send()
        .await
        .expect("preflight");
    assert_eq!(preflight.status(), 200);
    assert_eq!(
        preflight.headers()["access-control-allow-origin"],
        "http://app.test"
    );
    assert_eq!(
        preflight.headers()["access-control-allow-headers"],
        "x-token"
    );

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn docs_and_openapi_describe_the_route_matrix() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let docs = client
        .get(format!("{url}/__admin/docs"))
        .send()
        .await
        .expect("docs");
    assert_eq!(docs.status(), 200);
    assert_eq!(docs.headers()["content-type"], "text/html");
    assert!(
        docs.text()
            .await
            .expect("body")
            .contains("OpenAPI 3.0 spec")
    );

    let spec: Value = client
        .get(format!("{url}/__admin/docs/swagger"))
        .send()
        .await
        .expect("swagger")
        .json()
        .await
        .expect("json");
    assert_eq!(spec["openapi"], "3.0.0");
    for path in [
        "/mappings",
        "/settings",
        "/files/{path}",
        "/messages/wait",
        "/recordings/start",
    ] {
        assert!(spec["paths"][path].is_object(), "missing path {path}");
    }
    assert!(spec["paths"]["/mappings"]["get"].is_object());
    assert!(spec["paths"]["/mappings"]["post"].is_object());

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn message_routes_are_implemented() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let events: Value = client
        .get(format!("{url}/__admin/messages"))
        .send()
        .await
        .expect("events")
        .json()
        .await
        .expect("json");
    assert_eq!(events["messageServeEvents"], json!([]));
    assert_eq!(events["messageJournalDisabled"], false);

    let found: Value = client
        .post(format!("{url}/__admin/messages/find"))
        .json(&json!({}))
        .send()
        .await
        .expect("find")
        .json()
        .await
        .expect("json");
    assert_eq!(found["messageServeEvents"], json!([]));

    let providers: Value = client
        .get(format!("{url}/__admin/channel-providers"))
        .send()
        .await
        .expect("providers")
        .json()
        .await
        .expect("json");
    assert_eq!(providers["channelProviders"], json!([]));
    assert_eq!(providers["meta"]["total"], 0);

    let channels: Value = client
        .get(format!("{url}/__admin/channels"))
        .send()
        .await
        .expect("channels")
        .json()
        .await
        .expect("json");
    assert_eq!(channels["channels"], json!([]));

    let started = client
        .post(format!("{url}/__admin/recordings/start"))
        .json(&json!({}))
        .send()
        .await
        .expect("start recording");
    assert_eq!(started.status(), 200);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn reset_clears_mappings_requests_scenarios_and_settings() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/reset-me" },
            "response": { "status": 200, "body": "ok" }
        }),
    )
    .await;
    assert_eq!(
        client
            .get(format!("{url}/reset-me"))
            .send()
            .await
            .expect("request")
            .status(),
        200
    );
    client
        .put(format!("{url}/__admin/settings"))
        .json(&json!({ "fixedDelay": 5 }))
        .send()
        .await
        .expect("settings");

    let reset = client
        .post(format!("{url}/__admin/reset"))
        .send()
        .await
        .expect("reset");
    assert_eq!(reset.status(), 200);

    let mappings: Value = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("mappings")
        .json()
        .await
        .expect("json");
    assert_eq!(mappings["meta"]["total"], 0);

    let requests: Value = client
        .get(format!("{url}/__admin/requests"))
        .send()
        .await
        .expect("requests")
        .json()
        .await
        .expect("json");
    assert_eq!(requests["meta"]["total"], 0);

    let settings: Value = client
        .get(format!("{url}/__admin/settings"))
        .send()
        .await
        .expect("settings")
        .json()
        .await
        .expect("json");
    assert!(settings["settings"].get("fixedDelay").is_none());

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn unmatched_mappings_are_reported_and_removable() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let used = create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/used" },
            "response": { "status": 200 }
        }),
    )
    .await;
    let unused = create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/unused" },
            "response": { "status": 200 }
        }),
    )
    .await;

    assert_eq!(
        client
            .get(format!("{url}/used"))
            .send()
            .await
            .expect("request")
            .status(),
        200
    );

    let unmatched: Value = client
        .get(format!("{url}/__admin/mappings/unmatched"))
        .send()
        .await
        .expect("unmatched")
        .json()
        .await
        .expect("json");
    assert_eq!(unmatched["meta"]["total"], 1);
    assert_eq!(unmatched["mappings"][0]["id"], uuid_of(&unused));

    let removed = client
        .delete(format!("{url}/__admin/mappings/unmatched"))
        .send()
        .await
        .expect("remove unmatched");
    assert_eq!(removed.status(), 200);

    let mappings: Value = client
        .get(format!("{url}/__admin/mappings"))
        .send()
        .await
        .expect("mappings")
        .json()
        .await
        .expect("json");
    assert_eq!(mappings["meta"]["total"], 1);
    assert_eq!(mappings["mappings"][0]["id"], uuid_of(&used));

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn request_pagination_uses_limit_and_since() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    create_mapping(
        &client,
        &url,
        json!({
            "request": { "method": "GET", "url": "/journal" },
            "response": { "status": 200 }
        }),
    )
    .await;

    for _ in 0..3 {
        client
            .get(format!("{url}/journal"))
            .send()
            .await
            .expect("request");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let limited: Value = client
        .get(format!("{url}/__admin/requests?limit=1"))
        .send()
        .await
        .expect("requests")
        .json()
        .await
        .expect("json");
    assert_eq!(limited["meta"]["total"], 3);
    assert_eq!(limited["requests"].as_array().expect("array").len(), 1);
    assert!(limited["requests"][0]["request"]["loggedDate"].is_i64());
    assert!(limited["requests"][0]["request"]["loggedDateString"].is_string());

    let all: Value = client
        .get(format!("{url}/__admin/requests"))
        .send()
        .await
        .expect("requests")
        .json()
        .await
        .expect("json");
    let oldest = all["requests"][2]["request"]["loggedDateString"]
        .as_str()
        .expect("oldest date");
    let since: Value = client
        .get(format!("{url}/__admin/requests?since={oldest}"))
        .send()
        .await
        .expect("requests")
        .json()
        .await
        .expect("json");
    assert_eq!(since["meta"]["total"], 3);
    assert_eq!(since["requests"].as_array().expect("array").len(), 2);

    let invalid = client
        .get(format!("{url}/__admin/requests?matchingStub=not-a-uuid"))
        .send()
        .await
        .expect("invalid");
    assert_eq!(invalid.status(), 400);
    let body: Value = invalid.json().await.expect("json");
    assert_eq!(body["errors"][0]["code"], 15);

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn invalid_parameters_and_json_use_the_rmock_error_model() {
    let server = start(base_config()).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let limit = client
        .get(format!("{url}/__admin/mappings?limit=-1"))
        .send()
        .await
        .expect("request");
    assert_eq!(limit.status(), 400);
    let body: Value = limit.json().await.expect("json");
    assert_eq!(body["errors"][0]["code"], 15);
    assert_eq!(body["errors"][0]["source"]["pointer"], "/limit");

    let malformed = client
        .post(format!("{url}/__admin/mappings"))
        .header("Content-Type", "application/json")
        .body("{")
        .send()
        .await
        .expect("request");
    assert_eq!(malformed.status(), 422);
    let body: Value = malformed.json().await.expect("json");
    assert_eq!(body["errors"][0]["code"], 10);
    assert!(body["errors"][0]["detail"].is_string());

    server.stop().await.expect("stop");
}

#[tokio::test]
async fn shutdown_endpoint_stops_the_listener() {
    let port = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .expect("reserve port")
        .local_addr()
        .expect("address")
        .port();
    let config = RmockConfig::builder()
        .port(port)
        .bind_address(IpAddr::V4(Ipv4Addr::LOCALHOST))
        .build()
        .expect("config");
    let server = start(config).await;
    let url = server.uri().expect("HTTP URL");
    let client = reqwest::Client::new();

    let response = client
        .post(format!("{url}/__admin/shutdown"))
        .send()
        .await
        .expect("shutdown");
    assert_eq!(response.status(), 200);

    let stopped = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let probe = reqwest::Client::builder()
                .pool_max_idle_per_host(0)
                .build()
                .expect("probe client");
            let probe_result = tokio::time::timeout(
                Duration::from_millis(200),
                probe.get(format!("{url}/__admin/health")).send(),
            )
            .await;
            if !matches!(probe_result, Ok(Ok(_))) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(stopped.is_ok(), "server did not stop accepting requests");

    server.stop().await.expect("stop");
}
