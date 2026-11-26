// SPDX-License-Identifier: Apache-2.0

//! Message, message body and message definition models.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Map, Value, json};

use crate::error::MessagingError;

/// One multi-valued message header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MessageHeader {
    /// Header name.
    pub name: String,
    /// Header values.
    pub values: Vec<String>,
}

impl MessageHeader {
    /// Creates a header.
    pub fn new(name: impl Into<String>, values: Vec<String>) -> Self {
        Self {
            name: name.into(),
            values,
        }
    }
}

/// Case-insensitive multi-value message headers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageHeaders {
    headers: Vec<MessageHeader>,
}

impl MessageHeaders {
    /// Creates empty headers.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns true when there are no headers.
    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    /// Returns all headers.
    pub fn all(&self) -> &[MessageHeader] {
        &self.headers
    }

    /// Returns the first value for a header, case-insensitively.
    pub fn get_first(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .and_then(|header| header.values.first())
            .map(String::as_str)
    }

    /// Returns all values for a header, case-insensitively.
    pub fn get_all(&self, name: &str) -> &[String] {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map_or(&[], |header| header.values.as_slice())
    }

    /// Adds a header, keeping existing values.
    pub fn append(&mut self, name: impl Into<String>, values: impl IntoIterator<Item = String>) {
        let values: Vec<String> = values.into_iter().collect();
        if values.is_empty() {
            return;
        }
        self.headers.push(MessageHeader::new(name, values));
    }

    /// Adds or replaces a header.
    pub fn insert(&mut self, name: impl Into<String>, values: impl IntoIterator<Item = String>) {
        let name = name.into();
        let values: Vec<String> = values.into_iter().collect();
        if let Some(existing) = self
            .headers
            .iter_mut()
            .find(|header| header.name.eq_ignore_ascii_case(&name))
        {
            existing.name = name;
            existing.values = values;
        } else {
            self.headers.push(MessageHeader::new(name, values));
        }
    }

    /// Parses headers from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value
            .as_object()
            .ok_or_else(|| MessagingError::validation("headers", "headers must be an object"))?;
        let mut headers = Self::new();
        for (name, value) in object {
            let values = match value {
                Value::String(value) => vec![value.clone()],
                Value::Array(values) => values
                    .iter()
                    .map(|value| {
                        value.as_str().map(ToOwned::to_owned).ok_or_else(|| {
                            MessagingError::validation(
                                format!("headers/{name}"),
                                "header values must be strings",
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                _ => {
                    return Err(MessagingError::validation(
                        format!("headers/{name}"),
                        "header values must be strings",
                    ));
                }
            };
            headers
                .headers
                .push(MessageHeader::new(name.clone(), values));
        }
        Ok(headers)
    }

    /// Serialises headers as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        for header in &self.headers {
            let value = if header.values.len() == 1 {
                Value::String(header.values[0].clone())
            } else {
                Value::Array(
                    header
                        .values
                        .iter()
                        .map(|value| Value::String(value.clone()))
                        .collect(),
                )
            };
            object.insert(header.name.clone(), value);
        }
        Value::Object(object)
    }
}

/// A message body in its definition form.
#[derive(Clone, Debug, PartialEq)]
pub enum MessageBody {
    /// No body.
    Empty,
    /// Inline text. `simple` preserves the plain-string JSON style.
    Text {
        /// Text content.
        data: String,
        /// True when the JSON input was a bare string.
        simple: bool,
    },
    /// Inline JSON value.
    Json {
        /// JSON content.
        data: Value,
    },
    /// Binary content.
    Binary {
        /// Raw bytes.
        data: Vec<u8>,
    },
    /// File reference.
    File {
        /// File path relative to `__files`.
        path: String,
        /// True when the file contains binary data.
        binary: bool,
    },
    /// Data store reference.
    DataRef {
        /// Store name.
        store: String,
        /// Key within the store.
        key: String,
        /// True when the stored value is binary.
        binary: bool,
    },
}

impl MessageBody {
    /// Creates an inline text body in object style.
    pub fn text(data: impl Into<String>) -> Self {
        Self::Text {
            data: data.into(),
            simple: false,
        }
    }

    /// Creates a binary body.
    pub fn binary(data: Vec<u8>) -> Self {
        Self::Binary { data }
    }

    /// Returns true when no data is present.
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    /// Returns true for binary content.
    pub fn is_binary(&self) -> bool {
        matches!(self, Self::Binary { .. })
    }

    /// Returns the plain inline string for text bodies.
    pub fn plain_text(&self) -> Option<&str> {
        match self {
            Self::Text { data, .. } => Some(data),
            _ => None,
        }
    }

    /// Parses a message body from JSON.
    pub fn from_json(value: Option<&Value>) -> Result<Self, MessagingError> {
        let Some(value) = value else {
            return Ok(Self::Empty);
        };
        match value {
            Value::Null => Ok(Self::Empty),
            Value::String(data) => Ok(Self::Text {
                data: data.clone(),
                simple: true,
            }),
            Value::Object(object) => Self::from_object(object),
            _ => Err(MessagingError::validation(
                "body",
                "message body must be a string or object",
            )),
        }
    }

    fn from_object(object: &Map<String, Value>) -> Result<Self, MessagingError> {
        let format = object
            .get("format")
            .or_else(|| object.get("encoding"))
            .and_then(Value::as_str);
        if let Some(data) = object.get("data") {
            match data {
                Value::String(text) => {
                    if format.is_some_and(|format| format.eq_ignore_ascii_case("binary")) {
                        return Ok(Self::Binary {
                            data: STANDARD.decode(text).map_err(|error| {
                                MessagingError::validation(
                                    "body/data",
                                    format!("invalid base64 body: {error}"),
                                )
                            })?,
                        });
                    }
                    return Ok(Self::Text {
                        data: text.clone(),
                        simple: false,
                    });
                }
                Value::Object(_) | Value::Array(_) => {
                    return Ok(Self::Json { data: data.clone() });
                }
                _ => {}
            }
        }
        if let Some(base64) = object.get("base64Data").and_then(Value::as_str) {
            let data = STANDARD.decode(base64).map_err(|error| {
                MessagingError::validation(
                    "body/base64Data",
                    format!("invalid base64 body: {error}"),
                )
            })?;
            return Ok(Self::Binary { data });
        }
        let binary = format.is_some_and(|format| format.eq_ignore_ascii_case("binary"));
        if let Some(path) = object.get("filePath").and_then(Value::as_str) {
            return Ok(Self::File {
                path: path.to_owned(),
                binary,
            });
        }
        if let (Some(store), Some(key)) = (
            object.get("dataStore").and_then(Value::as_str),
            object.get("dataRef").and_then(Value::as_str),
        ) {
            return Ok(Self::DataRef {
                store: store.to_owned(),
                key: key.to_owned(),
                binary,
            });
        }
        Ok(Self::Empty)
    }

    /// Serialises the body definition as JSON.
    pub fn as_json(&self) -> Option<Value> {
        match self {
            Self::Empty => None,
            Self::Text { data, simple } => {
                if *simple {
                    Some(Value::String(data.clone()))
                } else {
                    Some(json!({ "data": data }))
                }
            }
            Self::Json { data } => Some(json!({ "format": "json", "data": data })),
            Self::Binary { data } => Some(json!({ "base64Data": STANDARD.encode(data) })),
            Self::File { path, binary } => {
                if *binary {
                    Some(json!({ "format": "binary", "filePath": path }))
                } else {
                    Some(json!({ "filePath": path }))
                }
            }
            Self::DataRef { store, key, binary } => {
                if *binary {
                    Some(json!({
                        "format": "binary",
                        "dataStore": store,
                        "dataRef": key
                    }))
                } else {
                    Some(json!({ "dataStore": store, "dataRef": key }))
                }
            }
        }
    }
}

/// A resolved message body used for matching and delivery.
#[derive(Clone, Debug, PartialEq)]
pub enum ResolvedBody {
    /// No body.
    Empty,
    /// UTF-8 text.
    Text(String),
    /// Binary bytes.
    Binary(Vec<u8>),
    /// JSON value.
    Json(Value),
}

impl ResolvedBody {
    /// Returns the body as text where possible.
    pub fn as_text(&self) -> Option<String> {
        match self {
            Self::Empty => None,
            Self::Text(text) => Some(text.clone()),
            Self::Json(value) => Some(value.to_string()),
            Self::Binary(_) => None,
        }
    }

    /// Returns the raw body bytes.
    pub fn as_bytes(&self) -> Vec<u8> {
        match self {
            Self::Empty => Vec::new(),
            Self::Text(text) => text.as_bytes().to_vec(),
            Self::Json(value) => serde_json::to_vec(value).unwrap_or_default(),
            Self::Binary(data) => data.clone(),
        }
    }

    /// Returns true for binary bodies.
    pub fn is_binary(&self) -> bool {
        matches!(self, Self::Binary(_))
    }
}

impl MessageBody {
    /// Resolves the body into a message body. File and data-store references
    /// resolve to an empty body because stage 11 has no async store access.
    pub fn resolve(&self) -> ResolvedBody {
        match self {
            Self::Empty => ResolvedBody::Empty,
            Self::Text { data, .. } => ResolvedBody::Text(data.clone()),
            Self::Json { data } => ResolvedBody::Json(data.clone()),
            Self::Binary { data } => ResolvedBody::Binary(data.clone()),
            Self::File { .. } | Self::DataRef { .. } => ResolvedBody::Empty,
        }
    }
}

/// A resolved message delivered through a channel or recorded in the journal.
#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    /// Resolved body.
    pub body: ResolvedBody,
    /// Message headers.
    pub headers: MessageHeaders,
}

impl Message {
    /// Creates a message with a resolved body.
    pub fn new(body: ResolvedBody, headers: MessageHeaders) -> Self {
        Self { body, headers }
    }

    /// Creates a text message.
    pub fn text(text: impl Into<String>) -> Self {
        Self::new(ResolvedBody::Text(text.into()), MessageHeaders::new())
    }

    /// Creates a binary message.
    pub fn binary(data: Vec<u8>) -> Self {
        Self::new(ResolvedBody::Binary(data), MessageHeaders::new())
    }

    /// Creates an empty message.
    pub fn empty() -> Self {
        Self::new(ResolvedBody::Empty, MessageHeaders::new())
    }

    /// Returns the body as text where possible.
    pub fn body_as_string(&self) -> Option<String> {
        self.body.as_text()
    }

    /// Returns the raw body bytes.
    pub fn body_as_bytes(&self) -> Vec<u8> {
        self.body.as_bytes()
    }

    /// Returns true for binary bodies.
    pub fn is_binary(&self) -> bool {
        self.body.is_binary()
    }

    /// Parses a message from JSON, accepting the legacy bare-string form.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        match value {
            Value::String(text) => Ok(Self::text(text.clone())),
            Value::Object(object) => {
                let headers = object
                    .get("headers")
                    .map(MessageHeaders::from_json)
                    .transpose()?
                    .unwrap_or_default();
                let has_body = object.get("body").is_some_and(|value| !value.is_null());
                let has_base64 = object
                    .get("base64Body")
                    .is_some_and(|value| !value.is_null());
                if has_body && has_base64 {
                    return Err(MessagingError::validation(
                        "message",
                        "message cannot contain both body and base64Body",
                    ));
                }
                if let Some(body) = object.get("body").and_then(Value::as_str) {
                    return Ok(Self::new(ResolvedBody::Text(body.to_owned()), headers));
                }
                if let Some(body) = object.get("base64Body").and_then(Value::as_str) {
                    let data = STANDARD.decode(body).map_err(|error| {
                        MessagingError::validation(
                            "base64Body",
                            format!("invalid base64 body: {error}"),
                        )
                    })?;
                    return Ok(Self::new(ResolvedBody::Binary(data), headers));
                }
                Ok(Self::new(ResolvedBody::Empty, headers))
            }
            _ => Err(MessagingError::validation(
                "message",
                "message must be an object or string",
            )),
        }
    }

    /// Serialises the message as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        match &self.body {
            ResolvedBody::Empty => {}
            ResolvedBody::Text(text) => {
                object.insert("body".to_owned(), Value::String(text.clone()));
            }
            ResolvedBody::Json(value) => {
                object.insert("body".to_owned(), Value::String(value.to_string()));
            }
            ResolvedBody::Binary(data) => {
                object.insert(
                    "base64Body".to_owned(),
                    Value::String(STANDARD.encode(data)),
                );
            }
        }
        if !self.headers.is_empty() {
            object.insert("headers".to_owned(), self.headers.as_json());
        }
        Value::Object(object)
    }
}

/// A message definition used by actions and admin send requests.
#[derive(Clone, Debug, PartialEq)]
pub struct MessageDefinition {
    /// Body definition.
    pub body: MessageBody,
    /// Message headers.
    pub headers: MessageHeaders,
}

impl MessageDefinition {
    /// Creates a definition.
    pub fn new(body: MessageBody, headers: MessageHeaders) -> Self {
        Self { body, headers }
    }

    /// Creates a text definition.
    pub fn text(text: impl Into<String>) -> Self {
        Self::new(MessageBody::text(text), MessageHeaders::new())
    }

    /// Parses a message definition from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        match value {
            Value::String(text) => Ok(Self::new(
                MessageBody::Text {
                    data: text.clone(),
                    simple: true,
                },
                MessageHeaders::new(),
            )),
            Value::Object(object) => {
                let body = MessageBody::from_json(object.get("body"))?;
                let headers = object
                    .get("headers")
                    .map(MessageHeaders::from_json)
                    .transpose()?
                    .unwrap_or_default();
                Ok(Self { body, headers })
            }
            _ => Err(MessagingError::validation(
                "message",
                "message must be an object or string",
            )),
        }
    }

    /// Serialises the definition as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(body) = self.body.as_json() {
            object.insert("body".to_owned(), body);
        }
        if !self.headers.is_empty() {
            object.insert("headers".to_owned(), self.headers.as_json());
        }
        Value::Object(object)
    }

    /// Resolves the definition into a message, preserving headers.
    pub fn resolve(&self) -> Message {
        Message::new(self.body.resolve(), self.headers.clone())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Message, MessageDefinition, MessageHeaders};

    #[test]
    fn message_roundtrips_text_and_headers() {
        let value = json!({
            "body": "payload",
            "headers": { "event": "login", "ids": ["a", "b"] }
        });
        let message = Message::from_json(&value).expect("message");
        assert_eq!(message.body_as_string().as_deref(), Some("payload"));
        assert_eq!(message.headers.get_first("EVENT"), Some("login"));
        assert_eq!(message.as_json(), value);
    }

    #[test]
    fn message_accepts_legacy_string() {
        let message = Message::from_json(&json!("legacy")).expect("message");
        assert_eq!(message.body_as_string().as_deref(), Some("legacy"));
        assert!(message.headers.is_empty());
    }

    #[test]
    fn definition_preserves_simple_string_style() {
        let definition = MessageDefinition::from_json(&json!({ "body": "hello" })).expect("def");
        assert_eq!(definition.as_json(), json!({ "body": "hello" }));
    }

    #[test]
    fn definition_parses_object_data_and_binary() {
        let definition = MessageDefinition::from_json(&json!({
            "body": { "data": "hello" }
        }))
        .expect("def");
        assert_eq!(definition.as_json(), json!({ "body": { "data": "hello" } }));

        let binary = MessageDefinition::from_json(&json!({
            "body": { "base64Data": "AQID" }
        }))
        .expect("binary");
        assert_eq!(
            binary.as_json(),
            json!({ "body": { "base64Data": "AQID" } })
        );
        assert!(binary.body.is_binary());
    }

    #[test]
    fn message_rejects_body_and_base64_body_together() {
        let error = Message::from_json(&json!({
            "body": "text",
            "base64Body": "AQID"
        }))
        .expect_err("ambiguous body");
        let body = serde_json::to_value(error.into_admin_error().errors().cloned().unwrap())
            .expect("json");
        assert_eq!(body["errors"][0]["source"]["pointer"], "message");
        assert_eq!(
            body["errors"][0]["title"],
            "message cannot contain both body and base64Body"
        );
    }

    #[test]
    fn headers_are_case_insensitive() {
        let mut headers = MessageHeaders::new();
        headers.insert("Event", vec!["one".to_owned()]);
        headers.insert("event", vec!["two".to_owned()]);
        assert_eq!(headers.get_first("EVENT"), Some("two"));
        assert_eq!(headers.all().len(), 1);
    }
}
