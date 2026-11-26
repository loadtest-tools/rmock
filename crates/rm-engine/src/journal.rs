// SPDX-License-Identifier: Apache-2.0

use std::{collections::VecDeque, net::IpAddr, sync::RwLock};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::{
    Cookies, Entity, Headers, HttpProtocol, Request, RequestMethod, Response, ResponseDefinition,
    Timing,
    logging::entity_bytes,
    url::{AbsoluteUrl, PathAndQuery},
};
use serde_json::{Map, Value, json};
use uuid::Uuid;

pub use rm_core::logging::{logged_request_json, logged_response_json};
use rm_store::StubMapping;

/// Journal retention options.
#[derive(Clone, Debug, Default)]
pub struct JournalOptions {
    /// Disable the request journal.
    pub disabled: bool,
    /// Maximum retained events.
    pub max_entries: Option<usize>,
    /// Maximum response body bytes retained in an event.
    pub response_body_size_limit: Option<usize>,
}

/// A sub-event attached to a serve event.
#[derive(Clone, Debug, PartialEq)]
pub struct SubEvent {
    /// Event type.
    pub kind: String,
    /// Optional time offset.
    pub time_offset_nanos: Option<u64>,
    /// Arbitrary event data.
    pub data: Value,
}

impl SubEvent {
    /// Creates a sub-event.
    pub fn new(kind: impl Into<String>, data: Value) -> Self {
        Self {
            kind: kind.into(),
            time_offset_nanos: None,
            data,
        }
    }

    /// Serialises the sub-event.
    pub fn to_json(&self) -> Value {
        json!({
            "type": self.kind,
            "timeOffsetNanos": self.time_offset_nanos,
            "data": self.data
        })
    }
}

/// A served request and its response.
#[derive(Clone, Debug)]
pub struct ServeEvent {
    /// Event ID.
    pub id: Uuid,
    /// Logged request.
    pub request: Request,
    /// Matched stub, when any.
    pub stub_mapping: Option<StubMapping>,
    /// Response definition, when any.
    pub response_definition: Option<ResponseDefinition>,
    /// Sent response, when available.
    pub response: Option<Response>,
    /// Whether the request matched a stub exactly.
    pub was_matched: bool,
    /// Timing data.
    pub timing: Timing,
    /// Sub-events.
    pub sub_events: Vec<SubEvent>,
}

impl ServeEvent {
    /// Creates a matched serve event.
    pub fn matched(
        request: Request,
        mapping: StubMapping,
        response_definition: ResponseDefinition,
        response: Response,
        timing: Timing,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            request,
            stub_mapping: Some(mapping),
            response_definition: Some(response_definition),
            response: Some(response),
            was_matched: true,
            timing,
            sub_events: Vec::new(),
        }
    }

    /// Creates an unmatched serve event.
    pub fn unmatched(request: Request, response: Response, timing: Timing) -> Self {
        Self {
            id: Uuid::new_v4(),
            request,
            stub_mapping: None,
            response_definition: None,
            response: Some(response),
            was_matched: false,
            timing,
            sub_events: vec![SubEvent::new(
                "REQUEST_NOT_MATCHED",
                json!({ "message": "Request was not matched" }),
            )],
        }
    }

    /// Creates an unmatched serve event with a response definition.
    pub fn unmatched_with_response_definition(
        request: Request,
        response_definition: ResponseDefinition,
        response: Response,
        timing: Timing,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            request,
            stub_mapping: None,
            response_definition: Some(response_definition),
            response: Some(response),
            was_matched: false,
            timing,
            sub_events: vec![SubEvent::new(
                "REQUEST_NOT_MATCHED",
                json!({ "message": "Request was not matched" }),
            )],
        }
    }

    /// Serialises the event.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.to_string()));
        object.insert("request".to_owned(), logged_request_json(&self.request));
        if let Some(mapping) = &self.stub_mapping {
            object.insert("mapping".to_owned(), mapping.to_json());
        }
        if let Some(definition) = &self.response_definition {
            object.insert("responseDefinition".to_owned(), definition.to_json());
        }
        if let Some(response) = &self.response {
            object.insert("response".to_owned(), logged_response_json(response));
        }
        object.insert("wasMatched".to_owned(), Value::Bool(self.was_matched));
        object.insert(
            "timing".to_owned(),
            serde_json::to_value(&self.timing).unwrap_or(Value::Null),
        );
        object.insert(
            "subEvents".to_owned(),
            Value::Array(self.sub_events.iter().map(SubEvent::to_json).collect()),
        );
        Value::Object(object)
    }
}

/// Parses a logged request from JSON.
pub fn request_from_json(value: &Value) -> Result<Request, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "request must be a JSON object".to_owned())?;
    let target = object
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "request.url is required".to_owned())?;
    let method = object
        .get("method")
        .and_then(Value::as_str)
        .map(RequestMethod::parse)
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or_else(RequestMethod::get);
    let mut request = Request::new(
        method,
        PathAndQuery::parse(target).map_err(|error| error.to_string())?,
    );

    if let Some(absolute_url) = object.get("absoluteUrl").and_then(Value::as_str) {
        request.absolute_url = AbsoluteUrl::parse(absolute_url).ok();
    }
    if let Some(client_ip) = object.get("clientIp").and_then(Value::as_str)
        && let Ok(client_ip) = client_ip.parse::<IpAddr>()
    {
        request.client_ip = Some(client_ip);
    }
    if let Some(headers) = object.get("headers") {
        request.headers = serde_json::from_value::<Headers>(headers.clone())
            .map_err(|error| error.to_string())?;
        let cookie_headers = request.headers.get_all("cookie");
        request.cookies = Cookies::from_header_values(cookie_headers);
    }
    if let Some(cookies) = object.get("cookies") {
        request.cookies = serde_json::from_value::<Cookies>(cookies.clone())
            .map_err(|error| error.to_string())?;
    }
    if let Some(body) = object.get("bodyAsBase64").and_then(Value::as_str) {
        request.body = Entity::binary(
            STANDARD
                .decode(body)
                .map_err(|error| format!("invalid bodyAsBase64: {error}"))?,
        );
    } else if let Some(body) = object.get("body").and_then(Value::as_str) {
        request.body = Entity::text(body);
    }
    if let Some(protocol) = object.get("protocol").and_then(Value::as_str) {
        request.protocol = protocol.parse().unwrap_or(HttpProtocol::Http11);
    }
    match object.get("loggedDate") {
        Some(Value::Number(value)) => {
            if let Some(millis) = value.as_i64()
                && let Ok(logged_date) = jiff::Timestamp::from_millisecond(millis)
            {
                request.logged_date = logged_date;
            }
        }
        Some(Value::String(value)) => {
            if let Ok(logged_date) = value.parse() {
                request.logged_date = logged_date;
            }
        }
        Some(_) => {}
        None => {
            if let Some(logged_date) = object.get("loggedDateString").and_then(Value::as_str)
                && let Ok(logged_date) = logged_date.parse()
            {
                request.logged_date = logged_date;
            }
        }
    }
    request.browser_proxy_request = object
        .get("browserProxyRequest")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(request)
}

/// In-memory request journal.
#[derive(Debug)]
pub struct Journal {
    options: JournalOptions,
    events: RwLock<VecDeque<ServeEvent>>,
}

impl Journal {
    /// Creates a journal.
    pub fn new(options: JournalOptions) -> Self {
        Self {
            options,
            events: RwLock::new(VecDeque::new()),
        }
    }

    /// Returns journal options.
    pub fn options(&self) -> &JournalOptions {
        &self.options
    }

    /// Returns true when the journal is disabled.
    pub fn is_disabled(&self) -> bool {
        self.options.disabled
    }

    /// Adds an event.
    pub fn add(&self, mut event: ServeEvent) {
        if self.options.disabled {
            return;
        }
        if let (Some(limit), Some(response)) =
            (self.options.response_body_size_limit, &mut event.response)
        {
            truncate_response_body(response, limit);
        }

        let mut events = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        events.push_back(event);
        if let Some(max_entries) = self.options.max_entries {
            while events.len() > max_entries {
                events.pop_front();
            }
        }
    }

    /// Replaces an event by ID.
    pub fn update(&self, event: ServeEvent) {
        if self.options.disabled {
            return;
        }
        let mut events = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = events.iter_mut().find(|existing| existing.id == event.id) {
            *existing = event;
        }
    }

    /// Gets an event by ID.
    pub fn get(&self, id: Uuid) -> Option<ServeEvent> {
        self.events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|event| event.id == id)
            .cloned()
    }

    /// Returns events newest first.
    pub fn all(&self) -> Vec<ServeEvent> {
        self.events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .rev()
            .cloned()
            .collect()
    }

    /// Removes an event by ID.
    pub fn remove(&self, id: Uuid) -> Option<ServeEvent> {
        let mut events = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = events.iter().position(|event| event.id == id)?;
        events.remove(index)
    }

    /// Removes all events.
    pub fn clear(&self) {
        self.events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    /// Returns the number of retained events.
    pub fn len(&self) -> usize {
        self.events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns true when no events are retained.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn truncate_response_body(response: &mut Response, limit: usize) {
    let Some(bytes) = entity_bytes(&response.body) else {
        return;
    };
    if bytes.len() > limit {
        response.body = Entity::binary(bytes[..limit].to_vec());
    }
}

#[cfg(test)]
mod tests {
    use rm_core::{Entity, Request, RequestMethod, Response, Timing, url::PathAndQuery};
    use serde_json::json;

    use super::{Journal, JournalOptions, ServeEvent, request_from_json};

    fn event(path: &str) -> ServeEvent {
        ServeEvent::unmatched(
            Request::new(
                RequestMethod::get(),
                PathAndQuery::parse(path).expect("path"),
            ),
            Response::ok().with_body(Entity::text("hello")),
            Timing::default(),
        )
    }

    #[test]
    fn max_entries_keeps_newest_events() {
        let journal = Journal::new(JournalOptions {
            max_entries: Some(2),
            ..JournalOptions::default()
        });
        journal.add(event("/a"));
        journal.add(event("/b"));
        journal.add(event("/c"));

        let events = journal.all();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].request.path().as_str(), "/c");
        assert_eq!(events[1].request.path().as_str(), "/b");
    }

    #[test]
    fn response_body_is_truncated() {
        let journal = Journal::new(JournalOptions {
            response_body_size_limit: Some(2),
            ..JournalOptions::default()
        });
        journal.add(event("/a"));
        let response = journal.all()[0].response.clone().expect("response");
        assert_eq!(response.body.as_bytes(), Some(b"he".as_slice()));
    }

    #[test]
    fn disabled_journal_retains_nothing() {
        let journal = Journal::new(JournalOptions {
            disabled: true,
            ..JournalOptions::default()
        });
        journal.add(event("/a"));
        assert!(journal.is_empty());
        assert!(journal.is_disabled());
    }

    #[test]
    fn parses_logged_request_json() {
        let request = request_from_json(&json!({
            "url": "/hello?a=1",
            "method": "POST",
            "headers": { "X-Test": "one" },
            "body": "hello"
        }))
        .expect("request");

        assert_eq!(request.path().as_str(), "/hello");
        assert_eq!(request.header("X-Test"), Some("one"));
        assert_eq!(request.body.as_text(), Some("hello"));
    }
}
