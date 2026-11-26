// SPDX-License-Identifier: Apache-2.0

//! Template model construction.

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{Entity, Headers, Metadata, MultiValueMap, MultipartPart, Request};
use serde_json::{Map, Value, json};

use crate::error::TemplateError;

/// The root template model exposed to Handlebars.
#[derive(Clone, Debug, Default)]
pub struct TemplateModel {
    root: Map<String, Value>,
}

impl TemplateModel {
    /// Creates an empty model.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the model as JSON.
    pub fn as_value(&self) -> Value {
        Value::Object(self.root.clone())
    }

    /// Returns a reference to the root object.
    pub fn as_object(&self) -> &Map<String, Value> {
        &self.root
    }

    /// Inserts a top-level key.
    pub fn insert(&mut self, key: impl Into<String>, value: Value) -> Option<Value> {
        self.root.insert(key.into(), value)
    }

    /// Returns a top-level value.
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.root.get(key)
    }

    /// Merges additional model data, rejecting duplicate keys.
    pub fn merge(
        &mut self,
        additional: impl IntoIterator<Item = (String, Value)>,
    ) -> Result<(), TemplateError> {
        for (key, value) in additional {
            if self.root.contains_key(&key) {
                return Err(TemplateError::DuplicateModelKey(key));
            }
            self.root.insert(key, value);
        }
        Ok(())
    }

    /// Builds the request portion of the model.
    pub fn request(request: &Request) -> Value {
        request_model(request)
    }

    /// Builds a model for a normal response templating pass.
    pub fn for_request(request: &Request, parameters: &Metadata) -> Self {
        let mut root = Map::new();
        root.insert("request".to_owned(), request_model(request));
        root.insert("parameters".to_owned(), parameters.as_value());
        Self { root }
    }

    /// Builds a webhook-style model with both the current and original
    /// request.
    pub fn for_request_with_original(
        request: &Request,
        original_request: &Request,
        parameters: &Metadata,
    ) -> Self {
        let mut model = Self::for_request(request, parameters);
        model.root.insert(
            "originalRequest".to_owned(),
            request_model(original_request),
        );
        model
    }

    /// Adds an original request to an existing model.
    pub fn with_original_request(mut self, original_request: &Request) -> Self {
        self.root.insert(
            "originalRequest".to_owned(),
            request_model(original_request),
        );
        self
    }
}

fn request_model(request: &Request) -> Value {
    let query = multi_value_map_json(&request.query_params);
    let headers = headers_json(&request.headers);
    let cookies = cookies_json(request);
    let (body, body_as_base64, is_binary) = body_fields(&request.body);
    let is_multipart = !request.multiparts.is_empty()
        || request
            .headers
            .get_first("content-type")
            .is_some_and(|value| value.to_ascii_lowercase().contains("multipart/"));
    let parts = parts_json(request);
    let path_segments = path_segments(request);
    let path = request.path().as_str().to_owned();
    let scheme = request.scheme.as_str().to_owned();
    let host = request.host.normalised().to_owned();
    let port = request.port;
    let base_url = base_url(&scheme, &host, port);
    let url = request.path_and_query.as_str().to_owned();
    let absolute_url = request.absolute_url.as_ref().map_or_else(
        || format!("{base_url}{url}"),
        std::string::ToString::to_string,
    );
    let method = request.method.to_string();
    let client_ip = request
        .client_ip
        .map_or(Value::Null, |ip| Value::String(ip.to_string()));
    let protocol = request.protocol.as_str().to_owned();
    let path_params = multi_value_map_json(&request.path_params);
    let form_params = multi_value_map_json(&request.form_params);

    let mut object = Map::new();
    object.insert("id".to_owned(), Value::String(request.id.to_string()));
    object.insert("url".to_owned(), Value::String(url.clone()));
    object.insert("absoluteUrl".to_owned(), Value::String(absolute_url));
    object.insert("path".to_owned(), Value::String(path.clone()));
    object.insert("pathSegments".to_owned(), Value::Array(path_segments));
    object.insert("query".to_owned(), query);
    object.insert("method".to_owned(), Value::String(method));
    object.insert("scheme".to_owned(), Value::String(scheme));
    object.insert("host".to_owned(), Value::String(host));
    object.insert("port".to_owned(), Value::from(port));
    object.insert("baseUrl".to_owned(), Value::String(base_url.clone()));
    object.insert("headers".to_owned(), headers);
    object.insert("cookies".to_owned(), cookies);
    object.insert("body".to_owned(), Value::String(body));
    object.insert("bodyAsBase64".to_owned(), Value::String(body_as_base64));
    object.insert("isBinary".to_owned(), Value::Bool(is_binary));
    object.insert("isMultipart".to_owned(), Value::Bool(is_multipart));
    object.insert("parts".to_owned(), parts);
    object.insert("clientIp".to_owned(), client_ip);
    object.insert("protocol".to_owned(), Value::String(protocol));
    object.insert("pathParams".to_owned(), path_params);
    object.insert("formParams".to_owned(), form_params);

    // Java exposes `request.requestLine.*` as a deprecated accessor.
    object.insert(
        "requestLine".to_owned(),
        json!({
            "url": path_and_query_json(request),
            "path": path,
            "scheme": request.scheme.as_str(),
            "host": request.host.normalised(),
            "port": request.port,
            "baseUrl": base_url,
            "clientIp": request.client_ip.map(|ip| ip.to_string()),
        }),
    );

    Value::Object(object)
}

fn path_and_query_json(request: &Request) -> String {
    request.path_and_query.as_str().to_owned()
}

fn base_url(scheme: &str, host: &str, port: u16) -> String {
    let standard = (scheme.eq_ignore_ascii_case("http") && port == 80)
        || (scheme.eq_ignore_ascii_case("https") && port == 443);
    if standard {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    }
}

fn path_segments(request: &Request) -> Vec<Value> {
    request
        .path()
        .segments()
        .filter(|segment| !segment.is_empty())
        .map(|segment| Value::String(segment.to_owned()))
        .collect()
}

fn multi_value_map_json(map: &MultiValueMap) -> Value {
    let mut object = Map::new();
    for (key, values) in map.iter() {
        object.insert(key.to_owned(), list_or_single(values));
    }
    Value::Object(object)
}

fn list_or_single(values: &[String]) -> Value {
    if values.len() == 1 {
        Value::String(values[0].clone())
    } else {
        Value::Array(values.iter().cloned().map(Value::String).collect())
    }
}

fn headers_json(headers: &Headers) -> Value {
    let mut object = Map::new();
    for header in headers.iter() {
        let value = list_or_single(
            &header
                .values()
                .iter()
                .map(std::string::ToString::to_string)
                .collect::<Vec<_>>(),
        );
        object.insert(header.name().to_owned(), value.clone());
        let lower = header.name().to_ascii_lowercase();
        if lower != header.name() {
            object.entry(lower).or_insert(value);
        }
    }
    Value::Object(object)
}

fn cookies_json(request: &Request) -> Value {
    let mut object = Map::new();
    for (name, values) in request.cookies.iter() {
        object.insert(name.to_owned(), list_or_single(values));
    }
    Value::Object(object)
}

fn body_fields(entity: &Entity) -> (String, String, bool) {
    match entity {
        Entity::Empty => (String::new(), String::new(), false),
        Entity::Text { data, .. } => (data.clone(), STANDARD.encode(data.as_bytes()), false),
        Entity::Json(value) => {
            let serialized = serde_json::to_string(value).unwrap_or_default();
            (
                serialized.clone(),
                STANDARD.encode(serialized.as_bytes()),
                false,
            )
        }
        Entity::Binary(bytes) => (
            String::from_utf8_lossy(bytes).into_owned(),
            STANDARD.encode(bytes),
            true,
        ),
        Entity::File(_) | Entity::BlobRef(_) => (String::new(), String::new(), false),
    }
}

fn parts_json(request: &Request) -> Value {
    if request.multiparts.is_empty() {
        return Value::Object(Map::new());
    }
    let content_type = request
        .headers
        .get_first("content-type")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let related = content_type.contains("multipart/related");
    let mut object = Map::new();
    for (index, part) in request.multiparts.iter().enumerate() {
        let key = if related {
            part.name.clone().unwrap_or_else(|| format!("part-{index}"))
        } else {
            part.name.clone().unwrap_or_default()
        };
        object.entry(key).or_insert_with(|| part_json(part));
    }
    Value::Object(object)
}

fn part_json(part: &MultipartPart) -> Value {
    let (body, body_as_base64, is_binary) = body_fields(&part.body);
    let mut object = Map::new();
    object.insert(
        "name".to_owned(),
        part.name.clone().map_or(Value::Null, Value::String),
    );
    object.insert("headers".to_owned(), headers_json(&part.headers));
    object.insert("body".to_owned(), Value::String(body));
    object.insert("bodyAsBase64".to_owned(), Value::String(body_as_base64));
    object.insert("isBinary".to_owned(), Value::Bool(is_binary));
    object.insert(
        "fileName".to_owned(),
        part.file_name.clone().map_or(Value::Null, Value::String),
    );
    Value::Object(object)
}

/// Collects case-insensitive header values from a map for direct lookups.
pub fn lowercase_header_map(headers: &Headers) -> BTreeMap<String, Value> {
    headers
        .iter()
        .map(|header| {
            (
                header.name().to_ascii_lowercase(),
                list_or_single(
                    &header
                        .values()
                        .iter()
                        .map(std::string::ToString::to_string)
                        .collect::<Vec<_>>(),
                ),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use rm_core::{Entity, Headers, MultipartPart, Request, RequestMethod, url::PathAndQuery};
    use serde_json::json;

    use super::TemplateModel;

    fn request(path: &str) -> Request {
        Request::new(
            RequestMethod::get(),
            PathAndQuery::parse(path).expect("path"),
        )
    }

    #[test]
    fn exposes_request_fields_and_list_or_single() {
        let mut request = request("/the/entire/path?multi=one&multi=two&single=1234");
        request.headers.append("Case-KEY-123", "foundit");
        request.headers.append("X-Many", "a");
        request.headers.append("X-Many", "b");
        request.cookies.append("session", "session-1234");
        request.body = Entity::text("body");
        request.client_ip = Some(IpAddr::V4(Ipv4Addr::LOCALHOST));

        let value = TemplateModel::request(&request);
        assert_eq!(value["path"], "/the/entire/path");
        assert_eq!(value["pathSegments"], json!(["the", "entire", "path"]));
        assert_eq!(value["query"]["single"], "1234");
        assert_eq!(value["query"]["multi"], json!(["one", "two"]));
        assert_eq!(value["headers"]["Case-KEY-123"], "foundit");
        assert_eq!(value["headers"]["case-key-123"], "foundit");
        assert_eq!(value["headers"]["X-Many"], json!(["a", "b"]));
        assert_eq!(value["cookies"]["session"], "session-1234");
        assert_eq!(value["body"], "body");
        assert_eq!(value["clientIp"], "127.0.0.1");
        assert_eq!(value["baseUrl"], "http://localhost");
    }

    #[test]
    fn exposes_multipart_parts() {
        let mut request = request("/upload");
        request
            .headers
            .insert("Content-Type", "multipart/form-data; boundary=x");
        request.multiparts = vec![
            MultipartPart::new(
                Some("field".to_owned()),
                None,
                Headers::from_pairs([("X-Part", "one")]),
                Entity::text("value"),
            ),
            MultipartPart::new(
                Some("field".to_owned()),
                None,
                Headers::new(),
                Entity::text("ignored"),
            ),
        ];
        let value = TemplateModel::request(&request);
        assert_eq!(value["isMultipart"], true);
        assert_eq!(value["parts"]["field"]["body"], "value");
        assert_eq!(value["parts"]["field"]["headers"]["x-part"], "one");
    }
}
