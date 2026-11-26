// SPDX-License-Identifier: Apache-2.0

use std::path::Path;

use rm_messaging::MessageStubMapping;
use serde_json::{Value, json};

fn validator_for(definition: &str) -> jsonschema::Validator {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../schemas/rmock-message-stub-mapping-or-mappings.json");
    let schema: Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap_or_else(|error| {
            panic!("failed to read {}: {error}", path.display());
        }))
        .expect("schema json");
    let mut root = json!({
        "$schema": schema["$schema"],
        "definitions": schema["definitions"]
    });
    let definition_schema = schema["definitions"][definition]
        .as_object()
        .expect("definition object");
    for (key, value) in definition_schema {
        root[key] = value.clone();
    }
    jsonschema::validator_for(&root).expect("valid schema")
}

#[test]
fn serialised_message_mapping_validates_against_ported_schema() {
    let validator = validator_for("message-stub-mapping");
    let value = json!({
        "id": "d8e8fca2-dc0f-11db-8314-0800200c9a66",
        "name": "Schema test",
        "priority": 3,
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
            "message": { "body": { "data": "world" } },
            "channelTarget": { "type": "originating" }
        }],
        "metadata": { "group": "schema" }
    });
    let mapping = MessageStubMapping::from_json(&value).expect("mapping");
    let serialised = mapping.to_json();
    if let Err(error) = validator.validate(&serialised) {
        panic!("serialised mapping failed schema: {error}\n{serialised}");
    }
}

#[test]
fn serialised_multi_mapping_response_validates_against_ported_schema() {
    let validator = validator_for("message-stub-mappings");
    let mappings = json!({
        "messageMappings": [
            {
                "id": "11111111-1111-1111-1111-111111111111",
                "trigger": { "type": "message" },
                "actions": [{
                    "type": "send",
                    "message": { "body": "hello" },
                    "channelTarget": { "type": "originating" }
                }]
            }
        ],
        "meta": { "total": 1 }
    });
    if let Err(error) = validator.validate(&mappings) {
        panic!("response failed schema: {error}\n{mappings}");
    }
}

#[test]
fn schema_rejects_invalid_channel_types_and_targets() {
    let validator = validator_for("message-stub-mapping");
    let invalid_target = json!({
        "trigger": { "type": "message" },
        "actions": [{
            "type": "send",
            "message": { "body": "x" },
            "channelTarget": { "type": "nope" }
        }]
    });
    assert!(
        validator.validate(&invalid_target).is_err(),
        "invalid channel target passed schema"
    );

    let invalid_channel_type = json!({
        "trigger": { "type": "message" },
        "actions": [{
            "type": "send",
            "message": { "body": "x" },
            "channelTarget": {
                "type": "request-initiated",
                "channelType": "bogus",
                "requestPattern": {}
            }
        }]
    });
    assert!(
        validator.validate(&invalid_channel_type).is_err(),
        "invalid channel type passed schema"
    );

    let missing_fixed_provider = json!({
        "trigger": { "type": "message" },
        "actions": [{
            "type": "send",
            "message": { "body": "x" },
            "channelTarget": { "type": "fixed-channel", "channelName": "orders" }
        }]
    });
    assert!(
        validator.validate(&missing_fixed_provider).is_err(),
        "fixed-channel target without provider passed schema"
    );
}

#[test]
fn fixtures_match_the_schema_after_roundtrip() {
    let fixtures = [
        json!({
            "id": "12345678-1234-1234-1234-123456789012",
            "name": "Fixed target",
            "trigger": {
                "type": "message",
                "channel": {
                    "type": "fixed",
                    "channelProvider": "events",
                    "channelName": { "matches": "orders.*" }
                },
                "message": { "body": { "matches": "ping.*" } }
            },
            "actions": [{
                "type": "send",
                "message": { "body": { "data": "pong" } },
                "channelTarget": { "type": "fixed-channel",
                    "providerName": "events",
                    "channelName": "orders"
                }
            }]
        }),
        json!({
            "id": "12345678-1234-1234-1234-123456789013",
            "trigger": {
                "type": "http-request",
                "requestPattern": { "urlPath": "/trigger" }
            },
            "actions": [{
                "type": "send",
                "message": { "body": { "data": "sent" } },
                "channelTarget": {
                    "type": "request-initiated",
                    "channelType": "sse",
                    "requestPattern": { "urlPath": "/sse" }
                }
            }]
        }),
    ];
    let validator = validator_for("message-stub-mapping");
    for fixture in fixtures {
        let mapping = MessageStubMapping::from_json(&fixture)
            .unwrap_or_else(|error| panic!("fixture parse failed: {error}\n{fixture}"));
        let serialised = mapping.to_json();
        if let Err(error) = validator.validate(&serialised) {
            panic!("fixture failed schema: {error}\n{serialised}");
        }
    }
}
