// SPDX-License-Identifier: Apache-2.0

//! Message actions and channel targets.

use rm_core::Metadata;
use rm_matching::RequestPattern;
use serde_json::{Map, Value, json};

use crate::{
    channel::ChannelType,
    error::{MessagingError, required_pointer, required_string},
    message::MessageDefinition,
};

/// A channel target for a send action.
#[derive(Clone, Debug, Default)]
pub enum ChannelTarget {
    /// The channel that originated the incoming message.
    #[default]
    Originating,
    /// A fixed channel.
    Fixed {
        /// Provider name.
        provider_name: String,
        /// Channel name.
        channel_name: String,
    },
    /// Request-initiated channels selected by request pattern and type.
    RequestInitiated {
        /// Optional channel type filter.
        channel_type: Option<ChannelType>,
        /// Request pattern.
        request_pattern: Box<RequestPattern>,
    },
}

impl ChannelTarget {
    /// Parses a channel target from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value.as_object().ok_or_else(|| {
            MessagingError::validation("channelTarget", "channelTarget must be an object")
        })?;
        let type_name = object
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("originating");
        match type_name {
            "originating" => Ok(Self::Originating),
            "fixed" | "fixed-channel" => Ok(Self::Fixed {
                provider_name: required_string(object.get("providerName"), "providerName")?,
                channel_name: required_string(object.get("channelName"), "channelName")?,
            }),
            "request-initiated" => {
                let request_pattern = object
                    .get("requestPattern")
                    .ok_or_else(|| required_pointer("requestPattern"))?;
                let request_pattern =
                    RequestPattern::from_json(request_pattern).map_err(|error| {
                        MessagingError::validation("requestPattern", error.to_string())
                    })?;
                Ok(Self::RequestInitiated {
                    channel_type: ChannelType::from_json(object.get("channelType")),
                    request_pattern: Box::new(request_pattern),
                })
            }
            other => Err(MessagingError::validation(
                "channelTarget",
                format!("Unsupported channel target type: {other}"),
            )),
        }
    }

    /// Serialises the channel target as JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::Originating => json!({ "type": "originating" }),
            Self::Fixed {
                provider_name,
                channel_name,
            } => json!({
                "type": "fixed-channel",
                "providerName": provider_name,
                "channelName": channel_name
            }),
            Self::RequestInitiated {
                channel_type,
                request_pattern,
            } => {
                let mut object = Map::new();
                object.insert(
                    "type".to_owned(),
                    Value::String("request-initiated".to_owned()),
                );
                if let Some(channel_type) = channel_type {
                    object.insert(
                        "channelType".to_owned(),
                        Value::String(channel_type.as_str().to_owned()),
                    );
                }
                object.insert("requestPattern".to_owned(), request_pattern.to_json());
                Value::Object(object)
            }
        }
    }
}

/// A send-message action.
#[derive(Clone, Debug)]
pub struct SendMessageAction {
    /// Message definition.
    pub message: MessageDefinition,
    /// Target channel.
    pub channel_target: ChannelTarget,
    /// Requested action transformers.
    pub transformers: Vec<String>,
    /// Transformer parameters.
    pub transformer_parameters: Metadata,
}

impl SendMessageAction {
    /// Creates an action.
    pub fn new(message: MessageDefinition, channel_target: ChannelTarget) -> Self {
        Self {
            message,
            channel_target,
            transformers: Vec::new(),
            transformer_parameters: Metadata::new(),
        }
    }

    /// Parses a send action from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value
            .as_object()
            .ok_or_else(|| MessagingError::validation("actions", "action must be an object"))?;
        let type_name = object.get("type").and_then(Value::as_str).unwrap_or("send");
        if type_name != "send" {
            return Err(MessagingError::validation(
                "actions",
                format!("Unsupported action type: {type_name}"),
            ));
        }
        let message_value = object
            .get("message")
            .ok_or_else(|| required_pointer("message"))?;
        let message = MessageDefinition::from_json(message_value)?;
        let channel_target = object
            .get("channelTarget")
            .filter(|value| !value.is_null())
            .map(ChannelTarget::from_json)
            .transpose()?
            .unwrap_or_default();
        let transformers = match object.get("transformers") {
            Some(Value::Array(values)) => values
                .iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect(),
            Some(Value::Null) | None => Vec::new(),
            Some(_) => {
                return Err(MessagingError::validation(
                    "transformers",
                    "transformers must be an array",
                ));
            }
        };
        let transformer_parameters = object
            .get("transformerParameters")
            .filter(|value| !value.is_null())
            .map(|value| Metadata::from_value(value.clone()))
            .transpose()
            .map_err(|error| {
                MessagingError::validation("transformerParameters", error.to_string())
            })?
            .unwrap_or_default();
        Ok(Self {
            message,
            channel_target,
            transformers,
            transformer_parameters,
        })
    }

    /// Serialises the action as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("type".to_owned(), Value::String("send".to_owned()));
        object.insert("message".to_owned(), self.message.as_json());
        object.insert("channelTarget".to_owned(), self.channel_target.as_json());
        if !self.transformers.is_empty() {
            object.insert(
                "transformers".to_owned(),
                Value::Array(
                    self.transformers
                        .iter()
                        .map(|name| Value::String(name.clone()))
                        .collect(),
                ),
            );
        }
        if !self.transformer_parameters.is_empty() {
            object.insert(
                "transformerParameters".to_owned(),
                self.transformer_parameters.as_value(),
            );
        }
        Value::Object(object)
    }
}

/// A message action. Stage 11 supports `send`.
#[derive(Clone, Debug)]
pub enum MessageAction {
    /// Send a message to a channel target.
    Send(SendMessageAction),
}

impl MessageAction {
    /// Parses an action from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        Ok(Self::Send(SendMessageAction::from_json(value)?))
    }

    /// Serialises the action as JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::Send(action) => action.as_json(),
        }
    }

    /// Returns the send action when present.
    pub fn as_send(&self) -> Option<&SendMessageAction> {
        match self {
            Self::Send(action) => Some(action),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MessageAction, SendMessageAction};

    #[test]
    fn send_action_roundtrips_originating() {
        let value = json!({
            "type": "send",
            "message": { "body": { "data": "response" } },
            "channelTarget": { "type": "originating" }
        });
        let action = MessageAction::from_json(&value).expect("action");
        assert_eq!(action.as_json(), value);
    }

    #[test]
    fn send_action_defaults_to_originating_target() {
        let action = SendMessageAction::from_json(&json!({
            "type": "send",
            "message": { "body": "hello" }
        }))
        .expect("action");
        assert_eq!(
            action.channel_target.as_json(),
            json!({ "type": "originating" })
        );
    }

    #[test]
    fn missing_message_is_rejected() {
        let error = SendMessageAction::from_json(&json!({
            "type": "send",
            "channelTarget": { "type": "originating" }
        }))
        .expect_err("missing message");
        let body = serde_json::to_value(error.into_admin_error().errors().cloned().unwrap())
            .expect("json");
        assert_eq!(body["errors"][0]["source"]["pointer"], "message");
        assert_eq!(body["errors"][0]["title"], "message is required");
    }
}
