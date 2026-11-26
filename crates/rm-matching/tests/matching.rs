// SPDX-License-Identifier: Apache-2.0

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{Cookies, Entity, FormParams, Request, RequestMethod, url::PathAndQuery};
use rm_matching::RequestPattern;
use serde_json::{Value, json};

fn request(method: RequestMethod, target: &str) -> Request {
    Request::new(method, PathAndQuery::parse(target).expect("valid target"))
}

fn pattern(value: Value) -> RequestPattern {
    RequestPattern::from_json(&value).expect("valid pattern")
}

#[test]
fn matches_url_method_and_query() {
    let pattern = pattern(json!({
        "method": "GET",
        "urlPath": "/orders",
        "queryParameters": {
            "state": { "equalTo": "open" },
            "tag": { "hasExactly": [{ "equalTo": "a" }, { "equalTo": "b" }] }
        }
    }));
    let request = request(RequestMethod::get(), "/orders?state=open&tag=b&tag=a");

    let outcome = pattern.match_request(&request);
    assert!(outcome.is_exact(), "{:?}", outcome.result);
}

#[test]
fn url_exact_includes_query_order() {
    let pattern = pattern(json!({ "url": "/orders?state=open" }));
    assert!(pattern.matches(&request(RequestMethod::get(), "/orders?state=open")));
    assert!(!pattern.matches(&request(RequestMethod::get(), "/orders?state=open&x=1")));
}

#[test]
fn regex_and_logical_patterns_work() {
    let pattern = pattern(json!({
        "urlPathPattern": "/items/\\d+",
        "headers": {
            "X-Env": {
                "and": [
                    { "matches": "prod|staging" },
                    { "not": { "equalTo": "dev" } }
                ]
            }
        }
    }));
    let request = request(RequestMethod::get(), "/items/42").with_header("X-Env", "prod");
    assert!(pattern.matches(&request));
}

#[test]
fn headers_are_case_insensitive_and_multi_value() {
    let pattern = pattern(json!({
        "headers": {
            "X-Test": { "hasExactly": [{ "equalTo": "one" }, { "equalTo": "two" }] }
        }
    }));
    let mut request = request(RequestMethod::get(), "/");
    request.headers.append("x-test", "one");
    request.headers.append("x-test", "two");
    assert!(pattern.matches(&request));
}

#[test]
fn absent_header_matches_only_when_missing() {
    let pattern = pattern(json!({
        "headers": { "X-Missing": { "absent": true } }
    }));
    assert!(pattern.matches(&request(RequestMethod::get(), "/")));
    assert!(
        !pattern.matches(&request(RequestMethod::get(), "/").with_header("X-Missing", "value"))
    );
}

#[test]
fn cookies_and_form_parameters_match() {
    let pattern = pattern(json!({
        "cookies": { "session": { "equalTo": "abc" } },
        "formParameters": { "name": { "equalTo": "Ada" } }
    }));
    let mut request = request(RequestMethod::post(), "/login");
    request.cookies = Cookies::from_header_values(["session=abc"]);
    request.form_params = FormParams::from_pairs([("name", "Ada")]);

    assert!(pattern.matches(&request));
}

#[test]
fn basic_auth_shorthand_matches() {
    let pattern = pattern(json!({
        "basicAuth": { "username": "user", "password": "pass" }
    }));
    let encoded = STANDARD.encode("user:pass");
    let request =
        request(RequestMethod::get(), "/").with_header("Authorization", format!("Basic {encoded}"));

    assert!(pattern.matches(&request));
}

#[test]
fn path_template_extracts_parameters() {
    let pattern = pattern(json!({
        "urlPathTemplate": "/users/{id}/orders/{orderId}",
        "pathParameters": {
            "id": { "equalTo": "42" },
            "orderId": { "matches": "[a-z]+" }
        }
    }));
    let request = request(RequestMethod::get(), "/users/42/orders/abc");
    let outcome = pattern.match_request(&request);

    assert!(outcome.is_exact(), "{:?}", outcome.result);
    assert_eq!(outcome.path_params.get_first("id"), Some("42"));
    assert_eq!(outcome.path_params.get_first("orderId"), Some("abc"));
}

#[test]
fn json_body_patterns_match() {
    let pattern = pattern(json!({
        "bodyPatterns": [{
            "equalToJson": { "name": "Ada", "roles": ["admin", "user"] },
            "ignoreArrayOrder": true,
            "ignoreExtraElements": true
        }]
    }));
    let request = request(RequestMethod::post(), "/users").with_body(Entity::text(
        r#"{"name":"Ada","roles":["user","admin"],"extra":true}"#,
    ));

    assert!(pattern.matches(&request));
}

#[test]
fn json_path_and_schema_match() {
    let json_path = pattern(json!({
        "bodyPatterns": [{
            "matchesJsonPath": {
                "expression": "$.users[?(@.active == true)].name",
                "equalTo": "Ada"
            }
        }]
    }));
    let schema = pattern(json!({
        "bodyPatterns": [{
            "matchesJsonSchema": {
                "type": "object",
                "required": ["users"],
                "properties": { "users": { "type": "array" } }
            }
        }]
    }));
    let request = request(RequestMethod::post(), "/users")
        .with_body(Entity::text(r#"{"users":[{"name":"Ada","active":true}]}"#));

    assert!(json_path.matches(&request));
    assert!(schema.matches(&request));
}

#[test]
fn xml_and_xpath_match() {
    let xml = pattern(json!({
        "bodyPatterns": [{
            "equalToXml": "<root><id>42</id></root>"
        }]
    }));
    let xpath = pattern(json!({
        "bodyPatterns": [{
            "matchesXPath": {
                "expression": "//id/text()",
                "equalTo": "42"
            }
        }]
    }));
    let request =
        request(RequestMethod::post(), "/xml").with_body(Entity::text("<root><id>42</id></root>"));

    assert!(xml.matches(&request));
    assert!(xpath.matches(&request));
}

#[test]
fn date_time_patterns_match() {
    let equal = pattern(json!({
        "bodyPatterns": [{ "equalToDateTime": "2024-01-01T00:00:00Z" }]
    }));
    let after = pattern(json!({
        "bodyPatterns": [{ "after": "2024-01-01T00:00:00Z" }]
    }));
    let request =
        request(RequestMethod::post(), "/date").with_body(Entity::text("2024-01-02T00:00:00Z"));

    assert!(!equal.matches(&request));
    assert!(after.matches(&request));
}

#[test]
fn multipart_pattern_matches_parsed_body() {
    let pattern = pattern(json!({
        "multipartPatterns": [{
            "matchingType": "ANY",
            "name": "field",
            "bodyPatterns": [{ "equalTo": "value" }]
        }]
    }));
    let body = concat!(
        "--boundary\r\n",
        "Content-Disposition: form-data; name=\"field\"\r\n",
        "\r\n",
        "value\r\n",
        "--boundary--\r\n"
    );
    let request = request(RequestMethod::post(), "/upload")
        .with_header("Content-Type", "multipart/form-data; boundary=boundary")
        .with_body(Entity::binary(body.as_bytes().to_vec()));

    assert!(pattern.matches(&request));
}

#[test]
fn absent_body_matches_empty_entity() {
    let pattern = pattern(json!({
        "bodyPatterns": [{ "absent": true }]
    }));
    assert!(pattern.matches(&request(RequestMethod::post(), "/")));
    assert!(!pattern.matches(&request(RequestMethod::post(), "/").with_body(Entity::text("x"))));
}

#[test]
fn pattern_json_roundtrips() {
    let value = json!({
        "method": "GET",
        "urlPath": "/orders",
        "headers": { "X-Test": { "equalTo": "one" } },
        "bodyPatterns": [{ "equalToJson": { "a": 1 }, "ignoreArrayOrder": true }]
    });
    let parsed = pattern(value.clone());
    let serialised = parsed.to_json();
    let reparsed = RequestPattern::from_json(&serialised).expect("roundtrip");
    assert_eq!(reparsed.to_json(), serialised);
    assert_eq!(value["urlPath"], "/orders");
}
