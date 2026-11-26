// SPDX-License-Identifier: Apache-2.0

use std::collections::BTreeMap;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{
    Entity, PathParams, Request, RequestMethod,
    url::{PathTemplate, Scheme},
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::{
    match_result::{DiffDescription, MatchResult, WeightedMatchResult, aggregate_weighted},
    pattern::{
        BasicCredentials, CustomMatcherDefinition, MultiValuePattern, MultipartPattern,
        PatternError, StringValuePattern, multipart_parts,
    },
    regex::RegexSource,
};

/// A URL pattern variant.
#[derive(Clone, Debug)]
pub enum UrlPattern {
    /// Exact match on path and query.
    Exact(String),
    /// Regex match on path and query.
    Regex(RegexSource),
    /// Exact match on path.
    PathExact(String),
    /// Regex match on path.
    PathRegex(RegexSource),
    /// Path template.
    PathTemplate(PathTemplate),
}

/// A request pattern.
#[derive(Clone, Debug, Default)]
pub struct RequestPattern {
    /// Expected scheme.
    pub scheme: Option<Scheme>,
    /// Expected host.
    pub host: Option<StringValuePattern>,
    /// Expected port.
    pub port: Option<u16>,
    /// Expected client IP.
    pub client_ip: Option<StringValuePattern>,
    /// URL pattern.
    pub url: Option<UrlPattern>,
    /// Expected method. `None` and `ANY` both match any method.
    pub method: Option<RequestMethod>,
    /// Header patterns.
    pub headers: BTreeMap<String, MultiValuePattern>,
    /// Path parameter patterns.
    pub path_parameters: BTreeMap<String, StringValuePattern>,
    /// Query parameter patterns.
    pub query_parameters: BTreeMap<String, MultiValuePattern>,
    /// Form parameter patterns.
    pub form_parameters: BTreeMap<String, MultiValuePattern>,
    /// Cookie patterns.
    pub cookies: BTreeMap<String, StringValuePattern>,
    /// Basic auth shorthand.
    pub basic_auth: Option<BasicCredentials>,
    /// Body patterns.
    pub body_patterns: Vec<StringValuePattern>,
    /// Multipart patterns.
    pub multipart_patterns: Vec<MultipartPattern>,
    /// Custom matcher reference.
    pub custom_matcher: Option<CustomMatcherDefinition>,
}

/// The result of matching a request, including extracted path parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct RequestMatch {
    /// Match result.
    pub result: MatchResult,
    /// Path parameters extracted by a URL template.
    pub path_params: PathParams,
}

impl RequestMatch {
    /// Returns true when the request matched exactly.
    pub fn is_exact(&self) -> bool {
        self.result.is_exact()
    }
}

impl RequestPattern {
    /// Parses a request pattern from JSON.
    pub fn from_json(value: &Value) -> Result<Self, PatternError> {
        let object = value
            .as_object()
            .ok_or_else(|| PatternError::new("request pattern must be an object"))?;

        let scheme = object
            .get("scheme")
            .and_then(Value::as_str)
            .map(Scheme::parse)
            .transpose()
            .map_err(|error| PatternError::new(error.to_string()))?;
        let host = object
            .get("host")
            .map(StringValuePattern::from_json)
            .transpose()?;
        let port = object
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|port| u16::try_from(port).ok());
        let client_ip = object
            .get("clientIp")
            .map(StringValuePattern::from_json)
            .transpose()?;
        let url = parse_url(object)?;
        let method = object
            .get("method")
            .and_then(Value::as_str)
            .map(RequestMethod::parse)
            .transpose()
            .map_err(|error| PatternError::new(error.to_string()))?;
        let headers = parse_multi_map(object.get("headers"))?;
        let path_parameters = parse_pattern_map(object.get("pathParameters"))?;
        let query_parameters = parse_multi_map(object.get("queryParameters"))?;
        let form_parameters = parse_multi_map(object.get("formParameters"))?;
        let cookies = parse_pattern_map(object.get("cookies"))?;
        let basic_auth = object.get("basicAuth").map(parse_basic_auth).transpose()?;
        let body_patterns = object
            .get("bodyPatterns")
            .and_then(Value::as_array)
            .map(|patterns| {
                patterns
                    .iter()
                    .map(StringValuePattern::from_json)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let multipart_patterns = object
            .get("multipartPatterns")
            .and_then(Value::as_array)
            .map(|patterns| {
                patterns
                    .iter()
                    .map(MultipartPattern::from_json)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        let custom_matcher = object
            .get("customMatcher")
            .map(parse_custom_matcher)
            .transpose()?;

        Ok(Self {
            scheme,
            host,
            port,
            client_ip,
            url,
            method,
            headers,
            path_parameters,
            query_parameters,
            form_parameters,
            cookies,
            basic_auth,
            body_patterns,
            multipart_patterns,
            custom_matcher,
        })
    }

    /// Serialises the request pattern to JSON.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(scheme) = &self.scheme {
            object.insert("scheme".to_owned(), json!(scheme.as_str()));
        }
        if let Some(host) = &self.host {
            object.insert("host".to_owned(), host.as_json());
        }
        if let Some(port) = self.port {
            object.insert("port".to_owned(), json!(port));
        }
        if let Some(client_ip) = &self.client_ip {
            object.insert("clientIp".to_owned(), client_ip.as_json());
        }
        if let Some(url) = &self.url {
            match url {
                UrlPattern::Exact(value) => {
                    object.insert("url".to_owned(), Value::String(value.clone()));
                }
                UrlPattern::Regex(regex) => {
                    object.insert("urlPattern".to_owned(), json!(regex.as_str()));
                }
                UrlPattern::PathExact(value) => {
                    object.insert("urlPath".to_owned(), Value::String(value.clone()));
                }
                UrlPattern::PathRegex(regex) => {
                    object.insert("urlPathPattern".to_owned(), json!(regex.as_str()));
                }
                UrlPattern::PathTemplate(template) => {
                    object.insert("urlPathTemplate".to_owned(), json!(template.as_str()));
                }
            }
        }
        if let Some(method) = &self.method {
            object.insert("method".to_owned(), json!(method.as_str()));
        }
        insert_multi_map(&mut object, "headers", &self.headers);
        insert_pattern_map(&mut object, "pathParameters", &self.path_parameters);
        insert_multi_map(&mut object, "queryParameters", &self.query_parameters);
        insert_multi_map(&mut object, "formParameters", &self.form_parameters);
        insert_pattern_map(&mut object, "cookies", &self.cookies);
        if let Some(credentials) = &self.basic_auth {
            object.insert(
                "basicAuth".to_owned(),
                json!({
                    "username": credentials.username,
                    "password": credentials.password
                }),
            );
        }
        if !self.body_patterns.is_empty() {
            object.insert(
                "bodyPatterns".to_owned(),
                Value::Array(
                    self.body_patterns
                        .iter()
                        .map(StringValuePattern::as_json)
                        .collect(),
                ),
            );
        }
        if !self.multipart_patterns.is_empty() {
            object.insert(
                "multipartPatterns".to_owned(),
                Value::Array(
                    self.multipart_patterns
                        .iter()
                        .map(MultipartPattern::as_json)
                        .collect(),
                ),
            );
        }
        if let Some(custom_matcher) = &self.custom_matcher {
            object.insert(
                "customMatcher".to_owned(),
                json!({
                    "name": custom_matcher.name,
                    "parameters": custom_matcher.parameters
                }),
            );
        }
        Value::Object(object)
    }

    /// Matches the request and returns extracted path parameters.
    pub fn match_request(&self, request: &Request) -> RequestMatch {
        self.match_request_with(request, None)
    }

    /// Matches the request, resolving custom matchers through the supplied
    /// registry.
    pub fn match_request_with(
        &self,
        request: &Request,
        custom_matchers: Option<&dyn crate::custom::CustomMatcherRegistry>,
    ) -> RequestMatch {
        let mut weighted = Vec::new();
        let mut path_params = PathParams::new();

        if let Some(scheme) = &self.scheme {
            push(
                &mut weighted,
                3,
                MatchResult::of(request.scheme.as_str() == scheme.as_str()).with_diff(
                    DiffDescription::new("scheme").values(scheme.as_str(), request.scheme.as_str()),
                ),
            );
        }

        if let Some(host) = &self.host {
            push(
                &mut weighted,
                10,
                host.match_value(Some(request.host.as_str())),
            );
        }

        if let Some(port) = self.port {
            push(
                &mut weighted,
                10,
                MatchResult::of(request.port == port).with_diff(
                    DiffDescription::new("port").values(port.to_string(), request.port.to_string()),
                ),
            );
        }

        if let Some(client_ip) = &self.client_ip {
            let actual = request.client_ip.map(|ip| ip.to_string());
            push(&mut weighted, 3, client_ip.match_value(actual.as_deref()));
        }

        if let Some(url) = &self.url {
            let target = request.path_and_query.as_str();
            let path = request.path().as_str();
            let result = match url {
                UrlPattern::Exact(expected) => MatchResult::of(target == expected).with_diff(
                    DiffDescription::new("url").values(expected.clone(), target.to_owned()),
                ),
                UrlPattern::Regex(regex) => MatchResult::of(regex.is_match(target))
                    .with_diff(DiffDescription::new("urlPattern")),
                UrlPattern::PathExact(expected) => MatchResult::of(path == expected).with_diff(
                    DiffDescription::new("urlPath").values(expected.clone(), path.to_owned()),
                ),
                UrlPattern::PathRegex(regex) => MatchResult::of(regex.is_match(path))
                    .with_diff(DiffDescription::new("urlPathPattern")),
                UrlPattern::PathTemplate(template) => {
                    let captures = template.captures(request.path()).map(|captures| {
                        let mut params = PathParams::new();
                        for (name, value) in captures {
                            params.append(name, value);
                        }
                        params
                    });
                    if let Some(params) = captures {
                        path_params = params;
                        MatchResult::exact()
                    } else {
                        MatchResult::no_match().with_diff(
                            DiffDescription::new("urlPathTemplate")
                                .values(template.as_str().to_owned(), path.to_owned()),
                        )
                    }
                }
            };
            push(&mut weighted, 10, result);
        }

        if let Some(method) = &self.method {
            let matches = method.is_any() || request.method == *method;
            push(
                &mut weighted,
                3,
                MatchResult::of(matches).with_diff(DiffDescription::new("method").values(
                    method.as_str().to_owned(),
                    request.method.as_str().to_owned(),
                )),
            );
        }

        for (name, pattern) in &self.headers {
            let values = request.headers.get_all(name);
            push(&mut weighted, 1, pattern.match_values(&values));
        }

        for (name, pattern) in &self.path_parameters {
            let value = path_params
                .get_first(name)
                .or_else(|| request.path_params.get_first(name));
            push(&mut weighted, 1, pattern.match_value(value));
        }

        for (name, pattern) in &self.query_parameters {
            let values = request.query_params.get_all(name);
            push(&mut weighted, 1, pattern.match_values(&values));
        }

        for (name, pattern) in &self.form_parameters {
            let values = request.form_params.get_all(name);
            push(&mut weighted, 1, pattern.match_values(&values));
        }

        for (name, pattern) in &self.cookies {
            let values = request.cookies.get_all(name);
            let result = if values.is_empty() {
                pattern.match_value(None)
            } else {
                values
                    .iter()
                    .map(|value| pattern.match_value(Some(value)))
                    .min_by(|left, right| left.distance.total_cmp(&right.distance))
                    .unwrap_or_else(MatchResult::no_match)
            };
            push(&mut weighted, 1, result);
        }

        if let Some(credentials) = &self.basic_auth {
            push(&mut weighted, 1, match_basic_auth(request, credentials));
        }

        if !self.body_patterns.is_empty() {
            let body = body_bytes(&request.body);
            for pattern in &self.body_patterns {
                push(&mut weighted, 1, pattern.match_bytes(body.as_deref()));
            }
        }

        if !self.multipart_patterns.is_empty() {
            let parts = if request.multiparts.is_empty() {
                request
                    .headers
                    .get_first("content-type")
                    .map(|content_type| multipart_parts(content_type, &request.body))
                    .unwrap_or_default()
            } else {
                request.multiparts.clone()
            };
            for pattern in &self.multipart_patterns {
                push(&mut weighted, 1, pattern.match_parts(&parts));
            }
        }

        if let Some(custom) = &self.custom_matcher {
            let result = custom_matchers
                .and_then(|registry| registry.get(&custom.name))
                .map(|matcher| matcher.matches(request, &custom.parameters))
                .unwrap_or_else(|| {
                    MatchResult::no_match().with_diff(DiffDescription::new("customMatcher").detail(
                        format!("custom matcher '{}' is not registered", custom.name),
                    ))
                });
            push(&mut weighted, 1, result);
        }

        let result = if weighted.is_empty() {
            MatchResult::exact()
        } else {
            aggregate_weighted(&weighted)
        };

        RequestMatch {
            result,
            path_params,
        }
    }

    /// Returns true when the request matches exactly.
    pub fn matches(&self, request: &Request) -> bool {
        self.match_request(request).is_exact()
    }
}

fn parse_url(object: &Map<String, Value>) -> Result<Option<UrlPattern>, PatternError> {
    if let Some(value) = object.get("url") {
        return Ok(Some(UrlPattern::Exact(
            value
                .as_str()
                .ok_or_else(|| PatternError::new("url must be a string"))?
                .to_owned(),
        )));
    }
    if let Some(value) = object.get("urlPattern") {
        return Ok(Some(UrlPattern::Regex(RegexSource::new(
            value
                .as_str()
                .ok_or_else(|| PatternError::new("urlPattern must be a string"))?,
        )?)));
    }
    if let Some(value) = object.get("urlPath") {
        return Ok(Some(UrlPattern::PathExact(
            value
                .as_str()
                .ok_or_else(|| PatternError::new("urlPath must be a string"))?
                .to_owned(),
        )));
    }
    if let Some(value) = object.get("urlPathPattern") {
        return Ok(Some(UrlPattern::PathRegex(RegexSource::new(
            value
                .as_str()
                .ok_or_else(|| PatternError::new("urlPathPattern must be a string"))?,
        )?)));
    }
    if let Some(value) = object.get("urlPathTemplate") {
        return Ok(Some(UrlPattern::PathTemplate(
            PathTemplate::parse(
                value
                    .as_str()
                    .ok_or_else(|| PatternError::new("urlPathTemplate must be a string"))?,
            )
            .map_err(|error| PatternError::new(error.to_string()))?,
        )));
    }
    Ok(None)
}

fn parse_multi_map(
    value: Option<&Value>,
) -> Result<BTreeMap<String, MultiValuePattern>, PatternError> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .map(|(name, value)| Ok((name.clone(), MultiValuePattern::from_json(value)?)))
                .collect::<Result<BTreeMap<_, _>, PatternError>>()
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

fn parse_pattern_map(
    value: Option<&Value>,
) -> Result<BTreeMap<String, StringValuePattern>, PatternError> {
    value
        .and_then(Value::as_object)
        .map(|object| {
            object
                .iter()
                .map(|(name, value)| Ok((name.clone(), StringValuePattern::from_json(value)?)))
                .collect::<Result<BTreeMap<_, _>, PatternError>>()
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

fn parse_basic_auth(value: &Value) -> Result<BasicCredentials, PatternError> {
    let object = value
        .as_object()
        .ok_or_else(|| PatternError::new("basicAuth must be an object"))?;
    Ok(BasicCredentials {
        username: object
            .get("username")
            .and_then(Value::as_str)
            .ok_or_else(|| PatternError::new("basicAuth.username is required"))?
            .to_owned(),
        password: object
            .get("password")
            .and_then(Value::as_str)
            .ok_or_else(|| PatternError::new("basicAuth.password is required"))?
            .to_owned(),
    })
}

fn parse_custom_matcher(value: &Value) -> Result<CustomMatcherDefinition, PatternError> {
    let object = value
        .as_object()
        .ok_or_else(|| PatternError::new("customMatcher must be an object"))?;
    Ok(CustomMatcherDefinition {
        name: object
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| PatternError::new("customMatcher.name is required"))?
            .to_owned(),
        parameters: object
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| Value::Object(Map::new())),
    })
}

fn push(results: &mut Vec<WeightedMatchResult>, weight: u32, result: MatchResult) {
    results.push(WeightedMatchResult::new(weight, result));
}

fn body_bytes(entity: &Entity) -> Option<Vec<u8>> {
    match entity {
        Entity::Empty => None,
        Entity::Text { data, .. } => Some(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value).ok(),
        Entity::Binary(bytes) => Some(bytes.clone()),
        Entity::File(_) | Entity::BlobRef(_) => None,
    }
}

fn match_basic_auth(request: &Request, credentials: &BasicCredentials) -> MatchResult {
    let Some(header) = request.header("authorization") else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("basicAuth").detail("Authorization header is missing"),
        );
    };
    let Some(encoded) = header
        .strip_prefix("Basic ")
        .or_else(|| header.strip_prefix("basic "))
    else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("basicAuth").detail("Authorization scheme is not Basic"),
        );
    };
    let Ok(decoded) = STANDARD.decode(encoded.trim()) else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("basicAuth").detail("Authorization header is not valid base64"),
        );
    };
    let Ok(decoded) = String::from_utf8(decoded) else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("basicAuth").detail("Authorization header is not UTF-8"),
        );
    };
    let Some((username, password)) = decoded.split_once(':') else {
        return MatchResult::no_match().with_diff(
            DiffDescription::new("basicAuth").detail("Authorization header has no password"),
        );
    };

    MatchResult::of(username == credentials.username && password == credentials.password)
        .with_diff(DiffDescription::new("basicAuth"))
}

fn insert_multi_map(
    object: &mut Map<String, Value>,
    key: &str,
    values: &BTreeMap<String, MultiValuePattern>,
) {
    if !values.is_empty() {
        object.insert(
            key.to_owned(),
            Value::Object(
                values
                    .iter()
                    .map(|(name, pattern)| (name.clone(), pattern.as_json()))
                    .collect(),
            ),
        );
    }
}

fn insert_pattern_map(
    object: &mut Map<String, Value>,
    key: &str,
    values: &BTreeMap<String, StringValuePattern>,
) {
    if !values.is_empty() {
        object.insert(
            key.to_owned(),
            Value::Object(
                values
                    .iter()
                    .map(|(name, pattern)| (name.clone(), pattern.as_json()))
                    .collect(),
            ),
        );
    }
}

impl Serialize for RequestPattern {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        self.to_json().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RequestPattern {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = Value::deserialize(deserializer)?;
        Self::from_json(&value).map_err(serde::de::Error::custom)
    }
}
