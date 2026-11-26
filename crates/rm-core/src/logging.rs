// SPDX-License-Identifier: Apache-2.0

//! JSON forms of logged requests and responses used by journals and
//! sub-events.

use std::{borrow::Cow, fmt::Write as _};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};

use crate::http::{Entity, Headers, Request, Response};

/// Headers whose values must never be written to logs or error output.
pub const SENSITIVE_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "api-key",
    "x-auth-token",
    "x-rmock-admin-token",
];

/// Returns true when a header value must be redacted in diagnostics.
pub fn is_sensitive_header(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    SENSITIVE_HEADERS.contains(&name.as_str())
}

/// Redacts a header value when the header is considered sensitive.
pub fn redact_header_value<'a>(name: &str, value: &'a str) -> Cow<'a, str> {
    if is_sensitive_header(name) {
        Cow::Borrowed("***")
    } else {
        Cow::Borrowed(value)
    }
}

/// Returns header pairs with sensitive values replaced by `***`.
pub fn redacted_header_pairs(headers: &Headers) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for header in headers.iter() {
        for value in header.values() {
            pairs.push((
                header.name().to_owned(),
                redact_header_value(header.name(), value).into_owned(),
            ));
        }
    }
    pairs
}

/// Serialises headers with sensitive values replaced by `***`.
pub fn redacted_headers_json(headers: &Headers) -> Value {
    let mut object = Map::new();
    for header in headers.iter() {
        let values = header
            .values()
            .iter()
            .map(|value| Value::String(redact_header_value(header.name(), value).into_owned()))
            .collect::<Vec<_>>();
        object.insert(header.name().to_owned(), Value::Array(values));
    }
    Value::Object(object)
}

/// Redacts URL userinfo (user and password) for diagnostics.
pub fn redact_url_credentials(value: &str) -> String {
    let Some(scheme_end) = value.find("://") else {
        return value.to_owned();
    };
    let authority_start = scheme_end + 3;
    let authority_end = value[authority_start..]
        .find(['/', '?', '#'])
        .map(|index| authority_start + index)
        .unwrap_or(value.len());
    let authority = &value[authority_start..authority_end];
    let Some(at) = authority.rfind('@') else {
        return value.to_owned();
    };
    format!(
        "{}***@{}",
        &value[..authority_start],
        &value[authority_start + at + 1..]
    )
}

/// Formats a bounded hex/ASCII dump of network traffic for diagnostics.
///
/// The dump intentionally includes only the first `limit` bytes; callers are
/// expected to warn that it can contain sensitive data.
pub fn format_traffic_dump(label: &str, bytes: &[u8], limit: usize) -> String {
    let shown = bytes.len().min(limit);
    let mut output = String::new();
    let _ = writeln!(
        output,
        "{label}: {shown} of {} bytes{}",
        bytes.len(),
        if bytes.len() > shown {
            " (truncated)"
        } else {
            ""
        }
    );
    for (row, chunk) in bytes[..shown].chunks(16).enumerate() {
        let _ = write!(output, "{:08x}  ", row * 16);
        for index in 0..16 {
            match chunk.get(index) {
                Some(byte) => {
                    let _ = write!(output, "{byte:02x} ");
                }
                None => output.push_str("   "),
            }
            if index == 7 {
                output.push(' ');
            }
        }
        output.push_str(" |");
        for byte in chunk {
            let character = if byte.is_ascii_graphic() || *byte == b' ' {
                *byte as char
            } else {
                '.'
            };
            output.push(character);
        }
        output.push_str("|\n");
    }
    output
}

/// Serialises a logged request using the admin API shape.
pub fn logged_request_json(request: &Request) -> Value {
    let body = entity_bytes(&request.body).unwrap_or_default();
    let mut object = Map::new();
    object.insert(
        "url".to_owned(),
        Value::String(request.path_and_query.as_str().to_owned()),
    );
    if let Some(absolute_url) = &request.absolute_url {
        object.insert(
            "absoluteUrl".to_owned(),
            Value::String(absolute_url.to_string()),
        );
    }
    object.insert(
        "method".to_owned(),
        Value::String(request.method.to_string()),
    );
    object.insert(
        "scheme".to_owned(),
        Value::String(request.scheme.as_str().to_owned()),
    );
    object.insert(
        "host".to_owned(),
        Value::String(request.host.normalised().to_owned()),
    );
    object.insert("port".to_owned(), Value::from(request.port));
    object.insert(
        "clientIp".to_owned(),
        request
            .client_ip
            .map(|ip| Value::String(ip.to_string()))
            .unwrap_or(Value::Null),
    );
    object.insert(
        "headers".to_owned(),
        serde_json::to_value(&request.headers).unwrap_or(Value::Object(Map::new())),
    );
    object.insert(
        "cookies".to_owned(),
        serde_json::to_value(&request.cookies).unwrap_or(Value::Object(Map::new())),
    );
    object.insert(
        "browserProxyRequest".to_owned(),
        Value::Bool(request.browser_proxy_request),
    );
    object.insert(
        "loggedDate".to_owned(),
        Value::from(request.logged_date.as_millisecond()),
    );
    object.insert(
        "loggedDateString".to_owned(),
        Value::String(request.logged_date.to_string()),
    );
    object.insert(
        "bodyAsBase64".to_owned(),
        Value::String(STANDARD.encode(&body)),
    );
    object.insert(
        "body".to_owned(),
        Value::String(String::from_utf8_lossy(&body).into_owned()),
    );
    object.insert(
        "multiparts".to_owned(),
        Value::Array(
            request
                .multiparts
                .iter()
                .map(|part| {
                    json!({
                        "name": part.name,
                        "fileName": part.file_name,
                        "headers": serde_json::to_value(&part.headers).unwrap_or(Value::Null),
                        "bodyAsBase64": STANDARD.encode(
                            entity_bytes(&part.body).unwrap_or_default()
                        )
                    })
                })
                .collect(),
        ),
    );
    object.insert(
        "protocol".to_owned(),
        Value::String(request.protocol.as_str().to_owned()),
    );
    object.insert(
        "queryParams".to_owned(),
        serde_json::to_value(&request.query_params).unwrap_or(Value::Object(Map::new())),
    );
    object.insert(
        "formParams".to_owned(),
        serde_json::to_value(&request.form_params).unwrap_or(Value::Object(Map::new())),
    );
    Value::Object(object)
}

/// Serialises a logged response using the admin API shape.
pub fn logged_response_json(response: &Response) -> Value {
    let body = entity_bytes(&response.body).unwrap_or_default();
    let mut object = Map::new();
    object.insert("status".to_owned(), Value::from(response.status));
    object.insert(
        "headers".to_owned(),
        serde_json::to_value(&response.headers).unwrap_or(Value::Object(Map::new())),
    );
    object.insert(
        "bodyAsBase64".to_owned(),
        Value::String(STANDARD.encode(&body)),
    );
    object.insert(
        "body".to_owned(),
        Value::String(String::from_utf8_lossy(&body).into_owned()),
    );
    object.insert(
        "fault".to_owned(),
        response
            .fault
            .and_then(|fault| serde_json::to_value(fault).ok())
            .unwrap_or(Value::Null),
    );
    object.insert("fromProxy".to_owned(), Value::Bool(response.from_proxy));
    Value::Object(object)
}

/// Serialises a logged response with a truncated body.
pub fn logged_response_json_truncated(response: &Response, limit: usize) -> Value {
    let mut value = logged_response_json(response);
    let Some(object) = value.as_object_mut() else {
        return value;
    };
    for key in ["body", "bodyAsBase64"] {
        let Some(text) = object.get(key).and_then(Value::as_str) else {
            continue;
        };
        if text.len() > limit {
            let truncated = text.chars().take(limit).collect::<String>();
            object.insert(key.to_owned(), Value::String(truncated));
        }
    }
    value
}

/// Returns the inline bytes of an entity, when available.
pub fn entity_bytes(entity: &Entity) -> Option<Vec<u8>> {
    match entity {
        Entity::Empty => Some(Vec::new()),
        Entity::Text { data, .. } => Some(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value).ok(),
        Entity::Binary(bytes) => Some(bytes.clone()),
        Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_traffic_dump, is_sensitive_header, redact_url_credentials, redacted_headers_json,
    };
    use crate::http::Headers;

    #[test]
    fn sensitive_headers_are_redacted() {
        assert!(is_sensitive_header("Authorization"));
        assert!(is_sensitive_header("COOKIE"));
        assert!(!is_sensitive_header("Content-Type"));

        let headers = Headers::from_pairs([
            ("Authorization", "Bearer secret"),
            ("Content-Type", "application/json"),
        ]);
        let json = redacted_headers_json(&headers);
        assert_eq!(json["Authorization"][0], "***");
        assert_eq!(json["Content-Type"][0], "application/json");
    }

    #[test]
    fn url_credentials_are_redacted() {
        assert_eq!(
            redact_url_credentials("http://user:pass@example.test/path?x=1"),
            "http://***@example.test/path?x=1"
        );
        assert_eq!(
            redact_url_credentials("https://example.test/path"),
            "https://example.test/path"
        );
    }

    #[test]
    fn traffic_dump_is_bounded_and_readable() {
        let dump = format_traffic_dump("request", b"GET / HTTP/1.1\r\n", 8);
        assert!(dump.contains("8 of 16 bytes"));
        assert!(dump.contains("(truncated)"));
        assert!(dump.contains("47 45 54"));
        assert!(dump.contains("|GET / HT|"));
    }
}
