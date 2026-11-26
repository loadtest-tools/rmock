// SPDX-License-Identifier: Apache-2.0

//! Channel providers, drivers and fixed channels.

use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
};

use async_trait::async_trait;
use rm_core::Metadata;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    channel::{ChannelType, MessageChannel},
    error::{MessagingError, required_string},
    message::{Message, MessageDefinition},
};

/// Validates messages before they are sent to a channel type.
pub trait MessageValidator: Send + Sync {
    /// Validates a message definition.
    fn validate(&self, message: &MessageDefinition) -> Result<(), MessagingError>;
}

/// A callback invoked when a message arrives on a fixed channel.
#[async_trait]
pub trait InboundMessageSink: Send + Sync {
    /// Receives an inbound message.
    async fn receive(&self, message: Message) -> Result<(), MessagingError>;
}

/// A channel provider definition.
#[derive(Clone, Debug, PartialEq)]
pub struct ChannelProvider {
    /// Provider name.
    pub name: String,
    /// Driver type.
    pub driver_type: String,
    /// Driver settings.
    pub settings: Metadata,
}

impl ChannelProvider {
    /// Parses a provider from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value.as_object().ok_or_else(|| {
            MessagingError::validation("channelProvider", "channel provider must be an object")
        })?;
        let name = required_string(object.get("name"), "name")?;
        let driver_type = required_string(object.get("driverType"), "driverType")?;
        let settings = object
            .get("settings")
            .filter(|value| !value.is_null())
            .map(|value| Metadata::from_value(value.clone()))
            .transpose()
            .map_err(|error| MessagingError::validation("settings", error.to_string()))?
            .unwrap_or_default();
        Ok(Self {
            name,
            driver_type,
            settings,
        })
    }

    /// Serialises the provider as JSON.
    pub fn as_json(&self) -> Value {
        json!({
            "name": self.name,
            "driverType": self.driver_type,
            "settings": self.settings.as_value()
        })
    }
}

/// A channel provider driver.
#[async_trait]
pub trait ChannelProviderDriver: Send + Sync {
    /// Returns the driver type name.
    fn driver_type(&self) -> &str;

    /// Creates a channel and registers its inbound sink.
    async fn create_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        sink: Arc<dyn InboundMessageSink>,
    ) -> Result<(), MessagingError>;

    /// Sends a message to a channel.
    async fn send(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError>;

    /// Deletes a channel.
    async fn delete_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
    ) -> Result<(), MessagingError>;

    /// Returns the message validator for this driver.
    fn message_validator(&self) -> Option<Arc<dyn MessageValidator>> {
        None
    }
}

/// In-memory provider driver that loops messages back into stub matching.
#[derive(Default)]
pub struct InMemoryChannelProviderDriver {
    sinks: RwLock<HashMap<String, Arc<dyn InboundMessageSink>>>,
}

impl InMemoryChannelProviderDriver {
    /// Driver type name.
    pub const TYPE: &'static str = "in-memory";

    /// Creates an in-memory driver.
    pub fn new() -> Self {
        Self::default()
    }

    fn key(provider_name: &str, channel_name: &str) -> String {
        format!("{provider_name}/{channel_name}")
    }

    /// Receives a message on a fixed channel.
    pub async fn receive(
        &self,
        provider_name: &str,
        channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError> {
        let sink = self
            .sinks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&Self::key(provider_name, channel_name))
            .cloned();
        let Some(sink) = sink else {
            return Err(MessagingError::Internal(format!(
                "No channel registered with name '{channel_name}' on provider '{provider_name}'"
            )));
        };
        sink.receive(message).await
    }
}

#[async_trait]
impl ChannelProviderDriver for InMemoryChannelProviderDriver {
    fn driver_type(&self) -> &str {
        Self::TYPE
    }

    async fn create_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        sink: Arc<dyn InboundMessageSink>,
    ) -> Result<(), MessagingError> {
        self.sinks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(Self::key(&provider.name, channel_name), sink);
        Ok(())
    }

    async fn send(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError> {
        self.receive(&provider.name, channel_name, message).await
    }

    async fn delete_channel(
        &self,
        provider: &ChannelProvider,
        channel_name: &str,
    ) -> Result<(), MessagingError> {
        self.sinks
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&Self::key(&provider.name, channel_name));
        Ok(())
    }
}

/// A persistent channel bound to a provider driver.
pub struct FixedChannel {
    id: Uuid,
    driver: Arc<dyn ChannelProviderDriver>,
    provider: ChannelProvider,
    channel_name: String,
}

impl FixedChannel {
    /// Creates a fixed channel.
    pub fn new(
        driver: Arc<dyn ChannelProviderDriver>,
        provider: ChannelProvider,
        channel_name: impl Into<String>,
    ) -> Arc<Self> {
        Arc::new(Self {
            id: Uuid::new_v4(),
            driver,
            provider,
            channel_name: channel_name.into(),
        })
    }

    /// Returns the provider name.
    pub fn provider_name(&self) -> &str {
        &self.provider.name
    }

    /// Returns the channel name.
    pub fn channel_name(&self) -> &str {
        &self.channel_name
    }
}

#[async_trait]
impl MessageChannel for FixedChannel {
    fn id(&self) -> Uuid {
        self.id
    }

    fn channel_type(&self) -> ChannelType {
        ChannelType::Fixed
    }

    fn is_open(&self) -> bool {
        true
    }

    async fn send_message(&self, message: Message) -> Result<(), MessagingError> {
        self.driver
            .send(&self.provider, &self.channel_name, message)
            .await
    }

    async fn close(&self) {
        let _ = self
            .driver
            .delete_channel(&self.provider, &self.channel_name)
            .await;
    }

    fn fixed_coordinates(&self) -> Option<(&str, &str)> {
        Some((&self.provider.name, &self.channel_name))
    }
}

impl std::fmt::Debug for FixedChannel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FixedChannel")
            .field("id", &self.id)
            .field("provider", &self.provider.name)
            .field("channel", &self.channel_name)
            .finish()
    }
}

/// A fixed channel creation request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FixedChannelDefinition {
    /// Provider name.
    pub provider_name: String,
    /// Channel name.
    pub channel_name: String,
}

impl FixedChannelDefinition {
    /// Parses the definition from JSON.
    pub fn from_json(value: &Value) -> Result<Self, MessagingError> {
        let object = value.as_object().ok_or_else(|| {
            MessagingError::validation("channel", "fixed channel must be an object")
        })?;
        Ok(Self {
            provider_name: required_string(object.get("providerName"), "providerName")?,
            channel_name: required_string(object.get("channelName"), "channelName")?,
        })
    }
}

/// Registry of providers and drivers.
pub struct ChannelProviderRegistry {
    drivers: RwLock<HashMap<String, Arc<dyn ChannelProviderDriver>>>,
    providers: RwLock<Vec<ChannelProvider>>,
}

impl Default for ChannelProviderRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelProviderRegistry {
    /// Creates a registry with the built-in in-memory driver.
    pub fn new() -> Self {
        let mut drivers: HashMap<String, Arc<dyn ChannelProviderDriver>> = HashMap::new();
        drivers.insert(
            InMemoryChannelProviderDriver::TYPE.to_owned(),
            Arc::new(InMemoryChannelProviderDriver::new()),
        );
        Self {
            drivers: RwLock::new(drivers),
            providers: RwLock::new(Vec::new()),
        }
    }

    /// Registers a driver.
    pub fn register_driver(&self, driver: Arc<dyn ChannelProviderDriver>) {
        self.drivers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(driver.driver_type().to_owned(), driver);
    }

    /// Lists providers in insertion order.
    pub fn list(&self) -> Vec<ChannelProvider> {
        self.providers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Returns a provider by name.
    pub fn get(&self, name: &str) -> Option<ChannelProvider> {
        self.providers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|provider| provider.name == name)
            .cloned()
    }

    /// Registers (or replaces) a provider.
    pub fn register(&self, provider: ChannelProvider) -> Result<(), MessagingError> {
        if !self
            .drivers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&provider.driver_type)
        {
            return Err(MessagingError::invalid(format!(
                "No driver registered for type: {}",
                provider.driver_type
            )));
        }
        let mut providers = self
            .providers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = providers
            .iter_mut()
            .find(|existing| existing.name == provider.name)
        {
            *existing = provider;
        } else {
            providers.push(provider);
        }
        Ok(())
    }

    /// Renames/updates a provider. Driver type and settings are immutable.
    pub fn update(
        &self,
        current_name: &str,
        update: ChannelProvider,
    ) -> Result<ChannelProvider, MessagingError> {
        let mut providers = self
            .providers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = providers
            .iter()
            .position(|provider| provider.name == current_name)
        else {
            return Err(MessagingError::not_found(format!(
                "No channel provider found with name: {current_name}"
            )));
        };
        let existing = &providers[index];
        if existing.driver_type != update.driver_type {
            return Err(MessagingError::validation(
                "driverType",
                "driverType cannot be changed; use delete and re-register",
            ));
        }
        if existing.settings != update.settings {
            return Err(MessagingError::validation(
                "settings",
                "settings cannot be changed; use delete and re-register",
            ));
        }
        let renamed = ChannelProvider {
            name: update.name,
            driver_type: existing.driver_type.clone(),
            settings: existing.settings.clone(),
        };
        providers[index] = renamed.clone();
        Ok(renamed)
    }

    /// Removes a provider.
    pub fn remove(&self, name: &str) {
        self.providers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|provider| provider.name != name);
    }

    /// Creates a fixed channel and registers its sink with the driver.
    pub async fn create_channel(
        &self,
        definition: &FixedChannelDefinition,
        sink: Arc<dyn InboundMessageSink>,
    ) -> Result<Arc<FixedChannel>, MessagingError> {
        let provider = self.get(&definition.provider_name).ok_or_else(|| {
            MessagingError::invalid(format!(
                "No channel provider registered with name: {}",
                definition.provider_name
            ))
        })?;
        let driver = self.driver(&provider.driver_type).ok_or_else(|| {
            MessagingError::invalid(format!(
                "No driver registered for type: {}",
                provider.driver_type
            ))
        })?;
        driver
            .create_channel(&provider, &definition.channel_name, sink)
            .await?;
        Ok(FixedChannel::new(
            driver,
            provider,
            &definition.channel_name,
        ))
    }

    /// Returns a driver by type.
    pub fn driver(&self, driver_type: &str) -> Option<Arc<dyn ChannelProviderDriver>> {
        self.drivers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(driver_type)
            .cloned()
    }

    /// Returns the validator for a provider's driver.
    pub fn validator_for_provider(&self, provider_name: &str) -> Option<Arc<dyn MessageValidator>> {
        let provider = self.get(provider_name)?;
        self.driver(&provider.driver_type)
            .and_then(|driver| driver.message_validator())
    }
}

impl std::fmt::Debug for ChannelProviderRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ChannelProviderRegistry")
            .field("providers", &self.list())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{ChannelProvider, FixedChannelDefinition};

    #[test]
    fn provider_parses_and_serialises() {
        let value = json!({
            "name": "events",
            "driverType": "in-memory",
            "settings": { "timeout": 5000 }
        });
        let provider = ChannelProvider::from_json(&value).expect("provider");
        assert_eq!(provider.as_json(), value);
    }

    #[test]
    fn missing_provider_name_is_rejected_with_pointer() {
        let error = ChannelProvider::from_json(&json!({ "driverType": "in-memory" }))
            .expect_err("missing name");
        let body = serde_json::to_value(error.into_admin_error().errors().cloned().unwrap())
            .expect("json");
        assert_eq!(body["errors"][0]["source"]["pointer"], "name");
        assert_eq!(body["errors"][0]["title"], "name is required");
    }

    #[test]
    fn fixed_channel_definition_requires_both_fields() {
        assert!(FixedChannelDefinition::from_json(&json!({ "channelName": "orders" })).is_err());
        assert!(FixedChannelDefinition::from_json(&json!({ "providerName": "events" })).is_err());
        assert!(
            FixedChannelDefinition::from_json(
                &json!({ "providerName": "events", "channelName": "orders" })
            )
            .is_ok()
        );
    }
}
