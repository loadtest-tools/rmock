// SPDX-License-Identifier: Apache-2.0

//! Message stub mappings, triggers and channel/message patterns.

use rm_core::Metadata;
use rm_matching::{RequestPattern, StringValuePattern};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{
    action::{MessageAction, SendMessageAction},
    channel::{ChannelType, MessageChannel},
    error::{MessagingError, required_pointer, required_string},
    message::Message,
};

/// Default message stub priority.
pub const DEFAULT_PRIORITY: i32 = 5;

/// A pattern matching channels.
#[derive(Clone, Debug)]
pub enum ChannelPattern {
    /// A request-initiated channel matched by its HTTP request.
    RequestInitiated {
        /// Channel type.
        channel_type: ChannelType,
        /// Optional initiating request pattern.
        initiating_request_pattern: Option<Box<RequestPattern>>,
    },
    /// A fixed channel matched by provider and optional channel name pattern.
    Fixed {
        /// Provider name.
        provider: String,
        /// Optional channel name pattern.
        channel_name: Option<StringValuePattern>,
    },
}

impl ChannelPattern {
    /// Parses a channel pattern from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value
            .as_object()
            .ok_or_else(|| MessagingError::validation("channel", "channel must be an object"))?;
        let type_name = object.get("type").and_then(Value::as_str);
        if type_name.is_some_and(|value| value.eq_ignore_ascii_case("fixed"))
            || object.contains_key("channelProvider")
        {
            let provider = required_string(object.get("channelProvider"), "channelProvider")?;
            let channel_name = object
                .get("channelName")
                .map(StringValuePattern::from_json)
                .transpose()
                .map_err(|error| MessagingError::validation("channelName", error.to_string()))?;
            return Ok(Self::Fixed {
                provider,
                channel_name,
            });
        }

        let channel_type =
            ChannelType::from_json(object.get("type")).unwrap_or(ChannelType::WebSocket);
        let initiating_request_pattern = object
            .get("initiatingRequestPattern")
            .filter(|value| !value.is_null())
            .map(RequestPattern::from_json)
            .transpose()
            .map_err(|error| {
                MessagingError::validation("initiatingRequestPattern", error.to_string())
            })?
            .map(Box::new);
        Ok(Self::RequestInitiated {
            channel_type,
            initiating_request_pattern,
        })
    }

    /// Serialises the channel pattern as JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::RequestInitiated {
                channel_type,
                initiating_request_pattern,
            } => {
                let mut object = Map::new();
                object.insert(
                    "type".to_owned(),
                    Value::String(channel_type.as_str().to_owned()),
                );
                if let Some(pattern) = initiating_request_pattern {
                    object.insert("initiatingRequestPattern".to_owned(), pattern.to_json());
                }
                Value::Object(object)
            }
            Self::Fixed {
                provider,
                channel_name,
            } => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::String("fixed".to_owned()));
                object.insert(
                    "channelProvider".to_owned(),
                    Value::String(provider.clone()),
                );
                if let Some(pattern) = channel_name {
                    object.insert("channelName".to_owned(), pattern.as_json());
                }
                Value::Object(object)
            }
        }
    }

    /// Returns true when the pattern matches a channel.
    pub fn matches(&self, channel: &dyn MessageChannel) -> bool {
        match self {
            Self::RequestInitiated {
                initiating_request_pattern,
                ..
            } => match initiating_request_pattern {
                Some(pattern) => {
                    channel.is_request_initiated() && channel.matches_request_pattern(pattern)
                }
                None => true,
            },
            Self::Fixed {
                provider,
                channel_name,
            } => {
                let Some((channel_provider, _)) = channel.fixed_coordinates() else {
                    return false;
                };
                if channel_provider != provider {
                    return false;
                }
                match channel_name {
                    Some(pattern) => channel.matches_channel_name(pattern),
                    None => true,
                }
            }
        }
    }
}

/// A pattern matching messages and their channels.
#[derive(Clone, Debug, Default)]
pub struct MessagePattern {
    /// Optional channel pattern.
    pub channel: Option<RequestPattern>,
    /// Optional body pattern.
    pub body: Option<StringValuePattern>,
}

impl MessagePattern {
    /// Returns an always-matching pattern.
    pub fn anything() -> Self {
        Self::default()
    }

    /// Parses a message pattern from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value
            .as_object()
            .ok_or_else(|| MessagingError::validation("pattern", "pattern must be an object"))?;
        let channel = object
            .get("channel")
            .filter(|value| !value.is_null())
            .map(RequestPattern::from_json)
            .transpose()
            .map_err(|error| MessagingError::validation("channel", error.to_string()))?;
        let body = object
            .get("body")
            .filter(|value| !value.is_null())
            .map(StringValuePattern::from_json)
            .transpose()
            .map_err(|error| MessagingError::validation("body", error.to_string()))?;
        Ok(Self { channel, body })
    }

    /// Serialises the message pattern as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        if let Some(channel) = &self.channel {
            object.insert("channel".to_owned(), channel.to_json());
        }
        if let Some(body) = &self.body {
            object.insert("body".to_owned(), body.as_json());
        }
        Value::Object(object)
    }

    /// Returns true when the pattern matches a channel and message.
    pub fn matches(&self, channel: &dyn MessageChannel, message: &Message) -> bool {
        if let Some(pattern) = &self.channel
            && (!channel.is_request_initiated() || !channel.matches_request_pattern(pattern))
        {
            return false;
        }
        if let Some(pattern) = &self.body {
            return pattern
                .match_bytes(Some(&message.body_as_bytes()))
                .is_exact();
        }
        true
    }

    /// Returns true when the pattern matches an event's channel request and message.
    pub fn matches_request_message(
        &self,
        channel_request: Option<&rm_core::Request>,
        message: &Message,
    ) -> bool {
        if let Some(pattern) = &self.channel {
            match channel_request {
                Some(request) => {
                    if !pattern.matches(request) {
                        return false;
                    }
                }
                None => return false,
            }
        }
        if let Some(pattern) = &self.body {
            return pattern
                .match_bytes(Some(&message.body_as_bytes()))
                .is_exact();
        }
        true
    }
}

/// A trigger that starts a message stub.
#[derive(Clone, Debug)]
pub enum MessageTrigger {
    /// A message arriving on a channel.
    Incoming(Box<IncomingMessageTrigger>),
    /// An HTTP stub being served.
    HttpStub(HttpStubTrigger),
    /// An HTTP request being handled.
    HttpRequest(Box<HttpRequestTrigger>),
}

impl Default for MessageTrigger {
    fn default() -> Self {
        Self::Incoming(Box::default())
    }
}

impl MessageTrigger {
    /// Parses a trigger from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value
            .as_object()
            .ok_or_else(|| MessagingError::validation("trigger", "trigger must be an object"))?;
        let type_name = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("message");
        match type_name {
            "message" => Ok(Self::Incoming(Box::new(
                IncomingMessageTrigger::from_object(object)?,
            ))),
            "http-stub" => {
                let stub_id = required_string(object.get("stubId"), "stubId")?;
                let stub_id = Uuid::parse_str(&stub_id).map_err(|_| {
                    MessagingError::validation("stubId", "stubId is not a valid UUID")
                })?;
                Ok(Self::HttpStub(HttpStubTrigger { stub_id }))
            }
            "http-request" => {
                let pattern = object
                    .get("requestPattern")
                    .ok_or_else(|| required_pointer("requestPattern"))?;
                let request_pattern = RequestPattern::from_json(pattern).map_err(|error| {
                    MessagingError::validation("requestPattern", error.to_string())
                })?;
                Ok(Self::HttpRequest(Box::new(HttpRequestTrigger {
                    request_pattern,
                })))
            }
            other => Err(MessagingError::validation(
                "trigger",
                format!("Unsupported trigger type: {other}"),
            )),
        }
    }

    /// Serialises the trigger as JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::Incoming(trigger) => trigger.as_json(),
            Self::HttpStub(trigger) => json!({
                "type": "http-stub",
                "stubId": trigger.stub_id.to_string()
            }),
            Self::HttpRequest(trigger) => {
                let mut object = Map::new();
                object.insert("type".to_owned(), Value::String("http-request".to_owned()));
                object.insert(
                    "requestPattern".to_owned(),
                    trigger.request_pattern.to_json(),
                );
                Value::Object(object)
            }
        }
    }

    /// Returns the incoming trigger when present.
    pub fn incoming(&self) -> Option<&IncomingMessageTrigger> {
        match self {
            Self::Incoming(trigger) => Some(trigger.as_ref()),
            _ => None,
        }
    }
}

/// Trigger for a message arriving on a channel.
#[derive(Clone, Debug, Default)]
pub struct IncomingMessageTrigger {
    /// Optional channel pattern.
    pub channel: Option<ChannelPattern>,
    /// Optional message pattern.
    pub message: Option<MessagePattern>,
}

impl IncomingMessageTrigger {
    fn from_object(object: &Map<String, Value>) -> Result<Self, MessagingError> {
        let channel = object
            .get("channel")
            .filter(|value| !value.is_null())
            .map(ChannelPattern::from_json)
            .transpose()?;
        let message = object
            .get("message")
            .filter(|value| !value.is_null())
            .map(MessagePattern::from_json)
            .transpose()?;
        Ok(Self { channel, message })
    }

    /// Serialises the trigger as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("type".to_owned(), Value::String("message".to_owned()));
        if let Some(channel) = &self.channel {
            object.insert("channel".to_owned(), channel.as_json());
        }
        if let Some(message) = &self.message {
            object.insert("message".to_owned(), message.as_json());
        }
        Value::Object(object)
    }

    /// Returns true when the trigger matches a channel and message.
    pub fn matches(&self, channel: &dyn MessageChannel, message: &Message) -> bool {
        if let Some(pattern) = &self.channel
            && !pattern.matches(channel)
        {
            return false;
        }
        if let Some(pattern) = &self.message {
            return pattern.matches(channel, message);
        }
        true
    }
}

/// Trigger started when the referenced HTTP stub is served.
#[derive(Clone, Debug, PartialEq)]
pub struct HttpStubTrigger {
    /// HTTP stub identifier.
    pub stub_id: Uuid,
}

/// Trigger started for an HTTP request matching a pattern.
#[derive(Clone, Debug)]
pub struct HttpRequestTrigger {
    /// Request pattern.
    pub request_pattern: RequestPattern,
}

/// A message stub mapping.
#[derive(Clone, Debug)]
pub struct MessageStubMapping {
    /// Stub identifier.
    pub id: Uuid,
    /// Optional name.
    pub name: Option<String>,
    /// Optional explicit priority.
    pub priority: Option<i32>,
    /// Trigger.
    pub trigger: MessageTrigger,
    /// Actions executed in order.
    pub actions: Vec<MessageAction>,
    /// Metadata.
    pub metadata: Metadata,
    /// Internal insertion index.
    pub insertion_index: u64,
}

impl MessageStubMapping {
    /// Creates a message stub mapping.
    pub fn new() -> Self {
        Self {
            id: Uuid::new_v4(),
            name: None,
            priority: None,
            trigger: MessageTrigger::default(),
            actions: Vec::new(),
            metadata: Metadata::new(),
            insertion_index: 0,
        }
    }

    /// Returns the effective priority.
    pub fn priority_value(&self) -> i32 {
        self.priority.unwrap_or(DEFAULT_PRIORITY)
    }

    /// Parses a message stub mapping from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value.as_object().ok_or_else(|| {
            MessagingError::validation("messageMapping", "message mapping must be an object")
        })?;
        let id = match object.get("id") {
            Some(Value::String(value)) => Uuid::parse_str(value).map_err(|_| {
                MessagingError::validation("id", format!("{value} is not a valid UUID"))
            })?,
            Some(Value::Null) | None => Uuid::new_v4(),
            Some(_) => {
                return Err(MessagingError::validation("id", "id must be a UUID string"));
            }
        };
        let name = object
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let priority = object
            .get("priority")
            .and_then(|value| value.as_i64().and_then(|value| i32::try_from(value).ok()));
        let trigger = object
            .get("trigger")
            .filter(|value| !value.is_null())
            .map(MessageTrigger::from_json)
            .transpose()?
            .unwrap_or_default();
        let actions = match object.get("actions") {
            Some(Value::Array(values)) => values
                .iter()
                .map(MessageAction::from_json)
                .collect::<Result<Vec<_>, _>>()?,
            Some(Value::Null) | None => Vec::new(),
            Some(_) => {
                return Err(MessagingError::validation(
                    "actions",
                    "actions must be an array",
                ));
            }
        };
        let metadata = object
            .get("metadata")
            .filter(|value| !value.is_null())
            .map(|value| Metadata::from_value(value.clone()))
            .transpose()
            .map_err(|error| MessagingError::validation("metadata", error.to_string()))?
            .unwrap_or_default();
        Ok(Self {
            id,
            name,
            priority,
            trigger,
            actions,
            metadata,
            insertion_index: 0,
        })
    }

    /// Serialises the mapping as JSON.
    pub fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.to_string()));
        if let Some(name) = &self.name {
            object.insert("name".to_owned(), Value::String(name.clone()));
        }
        if let Some(priority) = self.priority {
            object.insert("priority".to_owned(), Value::from(priority));
        }
        object.insert("trigger".to_owned(), self.trigger.as_json());
        if !self.actions.is_empty() {
            object.insert(
                "actions".to_owned(),
                Value::Array(self.actions.iter().map(MessageAction::as_json).collect()),
            );
        }
        if !self.metadata.is_empty() {
            object.insert("metadata".to_owned(), self.metadata.as_value());
        }
        Value::Object(object)
    }

    /// Returns true when the mapping matches an incoming message.
    pub fn matches(&self, channel: &dyn MessageChannel, message: &Message) -> bool {
        match &self.trigger {
            MessageTrigger::Incoming(trigger) => trigger.matches(channel, message),
            _ => false,
        }
    }

    /// Returns send actions.
    pub fn send_actions(&self) -> impl Iterator<Item = &SendMessageAction> {
        self.actions.iter().map(|action| match action {
            MessageAction::Send(action) => action,
        })
    }
}

impl Default for MessageStubMapping {
    fn default() -> Self {
        Self::new()
    }
}

/// A single message stub mapping, an array, or a `messageMappings` wrapper.
#[derive(Clone, Debug)]
pub enum MessageStubMappingOrMappings {
    /// One mapping.
    Single(Box<MessageStubMapping>),
    /// A bare array of mappings.
    Multiple(Vec<MessageStubMapping>),
    /// A `messageMappings` wrapper.
    Wrapped(Vec<MessageStubMapping>),
}

impl MessageStubMappingOrMappings {
    /// Parses any accepted container form.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        match value {
            Value::Array(values) => Ok(Self::Multiple(
                values
                    .iter()
                    .map(MessageStubMapping::from_json)
                    .collect::<Result<Vec<_>, _>>()?,
            )),
            Value::Object(object) => {
                if let Some(values) = object.get("messageMappings") {
                    let values = values.as_array().ok_or_else(|| {
                        MessagingError::validation(
                            "messageMappings",
                            "messageMappings must be an array",
                        )
                    })?;
                    return Ok(Self::Wrapped(
                        values
                            .iter()
                            .map(MessageStubMapping::from_json)
                            .collect::<Result<Vec<_>, _>>()?,
                    ));
                }
                Ok(Self::Single(Box::new(MessageStubMapping::from_json(
                    value,
                )?)))
            }
            _ => Err(MessagingError::validation(
                "messageMapping",
                "message mapping must be an object or array",
            )),
        }
    }

    /// Consumes the container into a list.
    pub fn into_mappings(self) -> Vec<MessageStubMapping> {
        match self {
            Self::Single(mapping) => vec![*mapping],
            Self::Multiple(mappings) | Self::Wrapped(mappings) => mappings,
        }
    }
}

#[cfg(test)]
mod tests {
    use rm_core::Metadata;
    use serde_json::json;

    use super::{MessageStubMapping, MessageStubMappingOrMappings};

    #[test]
    fn message_stub_roundtrips() {
        let value = json!({
            "id": "d8e8fca2-dc0f-11db-8314-0800200c9a66",
            "name": "Test message stub",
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
                "message": { "body": "world" },
                "channelTarget": { "type": "originating" }
            }]
        });
        let mapping = MessageStubMapping::from_json(&value).expect("mapping");
        assert_eq!(mapping.priority_value(), 3);
        let roundtrip = mapping.to_json();
        assert_eq!(roundtrip["id"], value["id"]);
        assert_eq!(roundtrip["name"], value["name"]);
        assert_eq!(roundtrip["priority"], value["priority"]);
        assert_eq!(roundtrip["trigger"], value["trigger"]);
        assert_eq!(roundtrip["actions"], value["actions"]);
    }

    #[test]
    fn trigger_defaults_to_anything() {
        let mapping = MessageStubMapping::from_json(&json!({})).expect("mapping");
        assert_eq!(mapping.trigger.as_json(), json!({ "type": "message" }));
        assert!(mapping.actions.is_empty());
        assert_eq!(mapping.metadata, Metadata::new());
    }

    #[test]
    fn multi_container_forms_parse() {
        let single = json!({ "id": "11111111-1111-1111-1111-111111111111" });
        let wrapped = json!({ "messageMappings": [single.clone()] });
        let array = json!([single]);
        for value in [wrapped, array] {
            let mappings = MessageStubMappingOrMappings::from_json(&value)
                .expect("container")
                .into_mappings();
            assert_eq!(mappings.len(), 1);
        }
    }
}
