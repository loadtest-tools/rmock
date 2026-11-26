// SPDX-License-Identifier: Apache-2.0

//! Message channel types and the channel registry.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use rm_core::Request;
use rm_matching::{RequestPattern, StringValuePattern};
use uuid::Uuid;

use crate::{error::MessagingError, message::Message};

/// The kind of messaging channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChannelType {
    /// Request-initiated WebSocket channel.
    WebSocket,
    /// Request-initiated server-sent events channel.
    Sse,
    /// Persistent fixed channel backed by a provider.
    Fixed,
}

impl ChannelType {
    /// Returns the Rmock wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WebSocket => "websocket",
            Self::Sse => "sse",
            Self::Fixed => "fixed",
        }
    }

    /// Parses a channel type case-insensitively, defaulting to WebSocket for
    /// unknown values exactly like the Java implementation.
    pub fn parse(value: &str) -> Self {
        if value.eq_ignore_ascii_case("fixed") {
            Self::Fixed
        } else if value.eq_ignore_ascii_case("sse") || value.eq_ignore_ascii_case("event-stream") {
            Self::Sse
        } else {
            Self::WebSocket
        }
    }

    /// Parses a channel type from JSON.
    pub fn from_json(value: Option<&serde_json::Value>) -> Option<Self> {
        value.and_then(serde_json::Value::as_str).map(Self::parse)
    }

    /// Returns true for request-initiated channel types.
    pub fn is_request_initiated(self) -> bool {
        matches!(self, Self::WebSocket | Self::Sse)
    }
}

impl serde::Serialize for ChannelType {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ChannelType {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Ok(Self::parse(&value))
    }
}

/// A live message channel.
#[async_trait]
pub trait MessageChannel: Send + Sync {
    /// Returns the channel identifier.
    fn id(&self) -> Uuid;

    /// Returns the channel type.
    fn channel_type(&self) -> ChannelType;

    /// Returns true while the channel can accept messages.
    fn is_open(&self) -> bool;

    /// Sends a message to the channel.
    async fn send_message(&self, message: Message) -> Result<(), MessagingError>;

    /// Closes the channel. Must be idempotent.
    async fn close(&self);

    /// Returns the initiating HTTP request for request-initiated channels.
    fn initiating_request(&self) -> Option<&Request> {
        None
    }

    /// Returns provider and channel name for fixed channels.
    fn fixed_coordinates(&self) -> Option<(&str, &str)> {
        None
    }

    /// Returns true when this is a request-initiated channel.
    fn is_request_initiated(&self) -> bool {
        self.initiating_request().is_some()
    }

    /// Matches the initiating request against a request pattern.
    fn matches_request_pattern(&self, pattern: &RequestPattern) -> bool {
        self.initiating_request()
            .is_some_and(|request| pattern.matches(request))
    }

    /// Matches a fixed channel name pattern.
    fn matches_channel_name(&self, pattern: &StringValuePattern) -> bool {
        self.fixed_coordinates()
            .is_some_and(|(_, name)| pattern.match_value(Some(name)).is_exact())
    }
}

/// Registry of live channels.
#[derive(Default)]
pub struct MessageChannels {
    channels: RwLock<Vec<Arc<dyn MessageChannel>>>,
}

impl MessageChannels {
    /// Creates an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a channel, rejecting duplicate fixed channels.
    pub fn add(&self, channel: Arc<dyn MessageChannel>) -> Result<(), MessagingError> {
        let mut channels = self
            .channels
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((provider, name)) = channel.fixed_coordinates()
            && channels.iter().any(|existing| {
                existing
                    .fixed_coordinates()
                    .is_some_and(|(p, n)| p == provider && n == name)
            })
        {
            return Err(MessagingError::conflict(format!(
                "Channel {name} already exists via provider {provider}"
            )));
        }
        if channels
            .iter()
            .any(|existing| existing.id() == channel.id())
        {
            return Ok(());
        }
        channels.push(channel);
        Ok(())
    }

    /// Removes a channel without closing it.
    pub fn remove(&self, id: Uuid) -> Option<Arc<dyn MessageChannel>> {
        let mut channels = self
            .channels
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = channels.iter().position(|channel| channel.id() == id)?;
        Some(channels.remove(index))
    }

    /// Removes and closes a channel.
    pub async fn remove_and_close(&self, id: Uuid) -> bool {
        if let Some(channel) = self.remove(id) {
            channel.close().await;
            true
        } else {
            false
        }
    }

    /// Returns a channel by identifier.
    pub fn get(&self, id: Uuid) -> Option<Arc<dyn MessageChannel>> {
        self.channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|channel| channel.id() == id)
            .cloned()
    }

    /// Returns all channels in insertion order.
    pub fn all(&self) -> Vec<Arc<dyn MessageChannel>> {
        self.channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns a fixed channel by provider and channel name.
    pub fn find_fixed(&self, provider: &str, name: &str) -> Option<Arc<dyn MessageChannel>> {
        self.channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|channel| {
                channel
                    .fixed_coordinates()
                    .is_some_and(|(p, n)| p == provider && n == name)
            })
            .cloned()
    }

    /// Requires a fixed channel.
    pub fn require_fixed(
        &self,
        provider: &str,
        name: &str,
    ) -> Result<Arc<dyn MessageChannel>, MessagingError> {
        self.find_fixed(provider, name).ok_or_else(|| {
            MessagingError::not_found(format!(
                "No fixed channel named '{name}' exists on provider '{provider}'"
            ))
        })
    }

    /// Returns open request-initiated channels whose initiating request matches.
    pub fn find_by_request_pattern(
        &self,
        pattern: &RequestPattern,
    ) -> Vec<Arc<dyn MessageChannel>> {
        self.all()
            .into_iter()
            .filter(|channel| channel.is_open() && channel.is_request_initiated())
            .filter(|channel| channel.matches_request_pattern(pattern))
            .collect()
    }

    /// Returns open request-initiated channels of a type matching the pattern.
    pub fn find_by_type_and_request_pattern(
        &self,
        channel_type: ChannelType,
        pattern: &RequestPattern,
    ) -> Vec<Arc<dyn MessageChannel>> {
        self.all()
            .into_iter()
            .filter(|channel| {
                channel.is_open()
                    && channel.is_request_initiated()
                    && channel.channel_type() == channel_type
                    && channel.matches_request_pattern(pattern)
            })
            .collect()
    }

    /// Returns the number of registered channels.
    pub fn len(&self) -> usize {
        self.channels
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns true when no channels are registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Closes and removes all channels.
    pub async fn close_all(&self) {
        let channels = {
            let mut channels = self
                .channels
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *channels)
        };
        for channel in channels {
            channel.close().await;
        }
    }
}

impl std::fmt::Debug for MessageChannels {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageChannels")
            .field("channels", &self.len())
            .finish()
    }
}
