// SPDX-License-Identifier: Apache-2.0

//! Messaging service, message stub storage and action transformation.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, RwLock, Weak},
};

use async_trait::async_trait;
use rm_core::{Metadata, Request};
use rm_matching::{RequestPattern, StringValuePattern};
use rm_template::{TemplateEngine, TemplateModel};
use serde_json::Value;
use tokio::sync::watch;
use uuid::Uuid;

use crate::{
    action::{ChannelTarget, MessageAction, SendMessageAction},
    channel::{ChannelType, MessageChannel, MessageChannels},
    channel_provider::{
        ChannelProvider, ChannelProviderRegistry, FixedChannelDefinition, InboundMessageSink,
        MessageValidator,
    },
    error::MessagingError,
    journal::{LoggedMessageChannel, MessageJournal, MessageServeEvent},
    message::{Message, MessageBody, MessageDefinition, ResolvedBody},
    sse::SseMessageValidator,
    stub::{
        HttpStubTrigger, MessagePattern, MessageStubMapping, MessageStubMappingOrMappings,
        MessageTrigger,
    },
};

/// In-memory blob and object stores used to resolve message bodies.
#[derive(Default)]
pub struct MessageStores {
    blobs: RwLock<HashMap<String, HashMap<String, Vec<u8>>>>,
    objects: RwLock<HashMap<String, HashMap<String, serde_json::Value>>>,
}

impl MessageStores {
    /// Creates empty stores.
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores binary data in a named blob store.
    pub fn put_blob(&self, store: &str, key: &str, data: Vec<u8>) {
        self.blobs
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(store.to_owned())
            .or_default()
            .insert(key.to_owned(), data);
    }

    /// Stores a JSON object in a named object store.
    pub fn put_object(&self, store: &str, key: &str, value: serde_json::Value) {
        self.objects
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(store.to_owned())
            .or_default()
            .insert(key.to_owned(), value);
    }

    /// Returns binary data from a blob store.
    pub fn blob(&self, store: &str, key: &str) -> Option<Vec<u8>> {
        self.blobs
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(store)
            .and_then(|store| store.get(key))
            .cloned()
    }

    /// Returns a JSON object from an object store.
    pub fn object(&self, store: &str, key: &str) -> Option<serde_json::Value> {
        self.objects
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(store)
            .and_then(|store| store.get(key))
            .cloned()
    }
}

/// Options for the messaging service.
#[derive(Clone, Default)]
pub struct MessagingOptions {
    /// Directory containing message mapping JSON files.
    pub message_mappings_root: Option<PathBuf>,
    /// Directory containing files referenced by message bodies.
    pub files_root: Option<PathBuf>,
    /// Disable the message journal.
    pub journal_disabled: bool,
    /// Optional message journal entry limit.
    pub max_journal_entries: Option<usize>,
    /// Template engine used for message templating.
    pub template_engine: Option<Arc<TemplateEngine>>,
}

/// Context passed to message action transformers.
#[derive(Clone)]
pub struct MessageActionContext {
    /// The stub being executed.
    pub stub_mapping: MessageStubMapping,
    /// The channel that originated an incoming message.
    pub originating_channel: Option<Arc<dyn MessageChannel>>,
    /// The incoming message.
    pub incoming_message: Option<Message>,
    /// The HTTP request that triggered the actions.
    pub http_request: Option<Request>,
}

impl MessageActionContext {
    /// Creates a context for an incoming message.
    pub fn for_incoming(
        stub_mapping: MessageStubMapping,
        originating_channel: Arc<dyn MessageChannel>,
        incoming_message: Message,
    ) -> Self {
        Self {
            stub_mapping,
            originating_channel: Some(originating_channel),
            incoming_message: Some(incoming_message),
            http_request: None,
        }
    }

    /// Creates a context for an HTTP trigger.
    pub fn for_http(stub_mapping: MessageStubMapping, request: Request) -> Self {
        Self {
            stub_mapping,
            originating_channel: None,
            incoming_message: None,
            http_request: Some(request),
        }
    }

    fn template_request(&self) -> Option<&Request> {
        self.http_request.as_ref().or_else(|| {
            self.originating_channel
                .as_ref()
                .and_then(|channel| channel.initiating_request())
        })
    }
}

/// Transforms message actions before execution.
pub trait MessageActionTransformer: Send + Sync {
    /// Returns the transformer name.
    fn name(&self) -> &str;

    /// Returns true when the transformer applies to all actions.
    fn apply_globally(&self) -> bool {
        true
    }

    /// Transforms an action.
    fn transform(&self, action: MessageAction, context: &MessageActionContext) -> MessageAction;
}

/// A transformer that does nothing.
pub struct NoopMessageActionTransformer;

impl MessageActionTransformer for NoopMessageActionTransformer {
    fn name(&self) -> &str {
        "noop"
    }

    fn transform(&self, action: MessageAction, _: &MessageActionContext) -> MessageAction {
        action
    }
}

/// Renders message bodies and headers with the shared template engine.
pub struct TemplateMessageActionTransformer {
    engine: Arc<TemplateEngine>,
}

impl TemplateMessageActionTransformer {
    /// Transformer name.
    pub const NAME: &'static str = "message-template";

    /// Creates the transformer.
    pub fn new(engine: Arc<TemplateEngine>) -> Self {
        Self { engine }
    }
}

impl MessageActionTransformer for TemplateMessageActionTransformer {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn transform(&self, action: MessageAction, context: &MessageActionContext) -> MessageAction {
        let MessageAction::Send(send) = action;
        let mut model = context
            .template_request()
            .map(|request| TemplateModel::for_request(request, &Metadata::new()))
            .unwrap_or_default();
        if let Some(message) = &context.incoming_message {
            let body = message.body_as_string().unwrap_or_default();
            model.insert("message", serde_json::json!({ "body": body }));
        }
        if !send.transformer_parameters.is_empty() {
            model.insert("parameters", send.transformer_parameters.as_value());
        }

        let mut body = send.message.body.clone();
        if let MessageBody::Text { data, .. } = &body
            && !data.is_empty()
            && let Ok(rendered) = self.engine.render_uncached(data, &model)
        {
            body = MessageBody::Text {
                data: rendered,
                simple: false,
            };
        }
        let mut headers = send.message.headers.clone();
        for header in headers.all().to_vec() {
            let rendered: Vec<String> = header
                .values
                .iter()
                .map(|value| {
                    self.engine
                        .render_uncached(value, &model)
                        .unwrap_or_else(|_| value.clone())
                })
                .collect();
            headers.insert(header.name, rendered);
        }
        MessageAction::Send(SendMessageAction {
            message: MessageDefinition { body, headers },
            ..send
        })
    }
}

/// In-memory message stub storage with optional JSON file persistence.
pub struct MessageStubMappingService {
    file_root: Option<PathBuf>,
    persist: bool,
    state: RwLock<StubState>,
}

#[derive(Default)]
struct StubState {
    mappings: Vec<MessageStubMapping>,
    next_insertion_index: u64,
    origins: HashMap<Uuid, PathBuf>,
}

impl MessageStubMappingService {
    /// Creates an empty store.
    pub fn new() -> Self {
        Self::with_file_root(None)
    }

    /// Creates a store with an optional message-mappings root.
    pub fn with_file_root(root: Option<PathBuf>) -> Self {
        let persist = root.as_deref().is_some_and(Path::is_dir);
        Self {
            file_root: root,
            persist,
            state: RwLock::new(StubState::default()),
        }
    }

    /// Returns the configured file root.
    pub fn file_root(&self) -> Option<&Path> {
        self.file_root.as_deref()
    }

    /// Loads mappings from the file root, replacing the current contents.
    pub fn load_defaults(&self) -> Result<(), MessagingError> {
        let Some(root) = &self.file_root else {
            return Ok(());
        };
        let mut files = Vec::new();
        collect_mapping_files(root, &mut files);
        files.sort();

        let mut loaded = Vec::new();
        let mut seen = HashSet::new();
        for file in files {
            let content = match fs::read_to_string(&file) {
                Ok(content) => content,
                Err(error) => {
                    tracing::warn!(path = %file.display(), %error, "failed to read message mapping file");
                    continue;
                }
            };
            let value: Value = match serde_json::from_str(&content) {
                Ok(value) => value,
                Err(error) => {
                    tracing::warn!(path = %file.display(), %error, "invalid message mapping JSON");
                    continue;
                }
            };
            let mappings = match MessageStubMappingOrMappings::from_json(&value) {
                Ok(mappings) => mappings.into_mappings(),
                Err(error) => {
                    tracing::warn!(path = %file.display(), %error, "invalid message mapping file");
                    continue;
                }
            };
            for mapping in mappings {
                if seen.insert(mapping.id) {
                    loaded.push((mapping, file.clone()));
                }
            }
        }

        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.mappings.clear();
        state.origins.clear();
        state.next_insertion_index = 0;
        for (mut mapping, file) in loaded {
            mapping.insertion_index = state.next_insertion_index;
            state.next_insertion_index += 1;
            state.origins.insert(mapping.id, file);
            state.mappings.push(mapping);
        }
        Ok(())
    }

    /// Adds a mapping.
    pub fn add(
        &self,
        mut mapping: MessageStubMapping,
    ) -> Result<MessageStubMapping, MessagingError> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .mappings
            .iter()
            .any(|existing| existing.id == mapping.id)
        {
            return Err(MessagingError::validation(
                "id",
                format!("Duplicate message stub mapping ID: {}", mapping.id),
            ));
        }
        mapping.insertion_index = state.next_insertion_index;
        state.next_insertion_index += 1;
        state.mappings.push(mapping.clone());
        drop(state);
        self.save_mapping(&mapping)?;
        Ok(mapping)
    }

    /// Replaces an existing mapping, preserving its insertion index.
    pub fn replace(&self, mapping: MessageStubMapping) -> Option<MessageStubMapping> {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let index = state
            .mappings
            .iter()
            .position(|existing| existing.id == mapping.id)?;
        let mut updated = mapping;
        updated.insertion_index = state.mappings[index].insertion_index;
        state.mappings[index] = updated.clone();
        drop(state);
        if let Err(error) = self.save_mapping(&updated) {
            tracing::warn!(%error, "failed to persist message mapping");
        }
        Some(updated)
    }

    /// Removes a mapping by id.
    pub fn remove(&self, id: Uuid) -> bool {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(index) = state.mappings.iter().position(|mapping| mapping.id == id) else {
            return false;
        };
        state.mappings.remove(index);
        state.origins.remove(&id);
        drop(state);
        if self.persist
            && let Some(root) = &self.file_root
        {
            let _ = fs::remove_file(mapping_path(root, id));
        }
        true
    }

    /// Clears all mappings without touching files on disk.
    pub fn clear(&self) {
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.mappings.clear();
        state.origins.clear();
        state.next_insertion_index = 0;
    }

    /// Returns a mapping by id.
    pub fn get(&self, id: Uuid) -> Option<MessageStubMapping> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .iter()
            .find(|mapping| mapping.id == id)
            .cloned()
    }

    /// Returns mappings in insertion order.
    pub fn all(&self) -> Vec<MessageStubMapping> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .clone()
    }

    /// Returns mappings sorted by priority ascending, then newest first.
    pub fn all_sorted(&self) -> Vec<MessageStubMapping> {
        let mut mappings = self.all();
        mappings.sort_by(|left, right| {
            left.priority_value()
                .cmp(&right.priority_value())
                .then_with(|| right.insertion_index.cmp(&left.insertion_index))
        });
        mappings
    }

    /// Returns the number of mappings.
    pub fn len(&self) -> usize {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mappings
            .len()
    }

    /// Returns true when there are no mappings.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Finds the first matching stub for an incoming message.
    pub fn find_matching(
        &self,
        channel: &dyn MessageChannel,
        message: &Message,
    ) -> Option<MessageStubMapping> {
        self.all_sorted()
            .into_iter()
            .find(|mapping| mapping.matches(channel, message))
    }

    /// Finds stubs whose metadata matches a pattern.
    pub fn find_by_metadata(&self, pattern: &StringValuePattern) -> Vec<MessageStubMapping> {
        self.all()
            .into_iter()
            .filter(|mapping| {
                pattern
                    .match_value(Some(&mapping.metadata.as_value().to_string()))
                    .is_exact()
            })
            .collect()
    }

    /// Removes stubs whose metadata matches a pattern.
    pub fn remove_by_metadata(&self, pattern: &StringValuePattern) -> Vec<MessageStubMapping> {
        let removed = self.find_by_metadata(pattern);
        for mapping in &removed {
            self.remove(mapping.id);
        }
        removed
    }

    /// Finds the first HTTP-triggered stub for a served HTTP request.
    pub fn find_http_trigger(
        &self,
        matched_stub_id: Uuid,
        request: &Request,
    ) -> Option<MessageStubMapping> {
        self.all_sorted()
            .into_iter()
            .find(|mapping| match &mapping.trigger {
                MessageTrigger::HttpStub(HttpStubTrigger { stub_id }) => {
                    *stub_id == matched_stub_id
                }
                MessageTrigger::HttpRequest(trigger) => trigger.request_pattern.matches(request),
                MessageTrigger::Incoming(_) => false,
            })
    }

    fn save_mapping(&self, mapping: &MessageStubMapping) -> Result<(), MessagingError> {
        if !self.persist {
            return Ok(());
        }
        let Some(root) = &self.file_root else {
            return Ok(());
        };
        let path = mapping_path(root, mapping.id);
        let json = serde_json::to_string_pretty(&mapping.to_json()).map_err(|error| {
            MessagingError::Internal(format!("failed to serialise message mapping: {error}"))
        })?;
        fs::write(&path, json).map_err(|error| {
            MessagingError::Internal(format!(
                "failed to write message mapping {}: {error}",
                path.display()
            ))
        })
    }
}

impl Default for MessageStubMappingService {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for MessageStubMappingService {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageStubMappingService")
            .field("mappings", &self.len())
            .finish()
    }
}

fn mapping_path(root: &Path, id: Uuid) -> PathBuf {
    root.join(format!("{id}.json"))
}

fn collect_mapping_files(directory: &Path, output: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_mapping_files(&path, output);
        } else if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            output.push(path);
        }
    }
}

/// The messaging service coordinating stubs, channels, providers and journal.
pub struct MessagingService {
    stubs: Arc<MessageStubMappingService>,
    channels: Arc<MessageChannels>,
    journal: Arc<MessageJournal>,
    providers: Arc<ChannelProviderRegistry>,
    transformers: Vec<Arc<dyn MessageActionTransformer>>,
    stores: Arc<MessageStores>,
    files_root: Option<PathBuf>,
    shutdown_tx: watch::Sender<bool>,
}

impl MessagingService {
    /// Creates a messaging service.
    pub fn new(options: MessagingOptions) -> Result<Arc<Self>, MessagingError> {
        Self::new_with_transformers(options, Vec::new())
    }

    /// Creates a messaging service with additional action transformers.
    pub fn new_with_transformers(
        options: MessagingOptions,
        extra_transformers: Vec<Arc<dyn MessageActionTransformer>>,
    ) -> Result<Arc<Self>, MessagingError> {
        let stubs = Arc::new(MessageStubMappingService::with_file_root(
            options.message_mappings_root,
        ));
        if let Err(error) = stubs.load_defaults() {
            tracing::warn!(%error, "failed to load default message mappings");
        }
        let journal = Arc::new(MessageJournal::in_memory(
            options.journal_disabled,
            options.max_journal_entries,
        ));
        let providers = Arc::new(ChannelProviderRegistry::new());
        let mut transformers: Vec<Arc<dyn MessageActionTransformer>> = Vec::new();
        if let Some(engine) = options.template_engine {
            transformers.push(Arc::new(TemplateMessageActionTransformer::new(engine)));
        }
        transformers.extend(extra_transformers);
        let (shutdown_tx, _) = watch::channel(false);
        Ok(Arc::new(Self {
            stubs,
            channels: Arc::new(MessageChannels::new()),
            journal,
            providers,
            transformers,
            stores: Arc::new(MessageStores::new()),
            files_root: options.files_root,
            shutdown_tx,
        }))
    }

    /// Creates a messaging service with default options.
    pub fn in_memory() -> Arc<Self> {
        Self::new(MessagingOptions::default()).expect("messaging service")
    }

    /// Returns the message stub store.
    pub fn stubs(&self) -> &Arc<MessageStubMappingService> {
        &self.stubs
    }

    /// Returns the channel registry.
    pub fn channels(&self) -> &Arc<MessageChannels> {
        &self.channels
    }

    /// Returns the message journal.
    pub fn journal(&self) -> &Arc<MessageJournal> {
        &self.journal
    }

    /// Returns the provider registry.
    pub fn providers(&self) -> &Arc<ChannelProviderRegistry> {
        &self.providers
    }

    /// Returns the in-memory blob and object stores.
    pub fn stores(&self) -> &Arc<MessageStores> {
        &self.stores
    }

    /// Resolves a message definition, including file and data-store bodies.
    pub fn resolve_definition(&self, definition: &MessageDefinition) -> Message {
        Message::new(
            self.resolve_body(&definition.body),
            definition.headers.clone(),
        )
    }

    fn resolve_body(&self, body: &MessageBody) -> ResolvedBody {
        match body {
            MessageBody::File { path, binary } => {
                let Some(root) = &self.files_root else {
                    return ResolvedBody::Empty;
                };
                let relative = Path::new(path);
                if relative.is_absolute()
                    || relative
                        .components()
                        .any(|component| matches!(component, Component::ParentDir))
                {
                    tracing::warn!(path, "refusing unsafe message body file path");
                    return ResolvedBody::Empty;
                }
                match fs::read(root.join(relative)) {
                    Ok(data) if *binary => ResolvedBody::Binary(data),
                    Ok(data) => match String::from_utf8(data) {
                        Ok(text) => ResolvedBody::Text(text),
                        Err(error) => ResolvedBody::Binary(error.into_bytes()),
                    },
                    Err(error) => {
                        tracing::warn!(path, %error, "failed to read message body file");
                        ResolvedBody::Empty
                    }
                }
            }
            MessageBody::DataRef { store, key, binary } => {
                if let Some(data) = self.stores.blob(store, key) {
                    if *binary {
                        return ResolvedBody::Binary(data);
                    }
                    return match String::from_utf8(data) {
                        Ok(text) => ResolvedBody::Text(text),
                        Err(error) => ResolvedBody::Binary(error.into_bytes()),
                    };
                }
                if let Some(value) = self.stores.object(store, key) {
                    return ResolvedBody::Json(value);
                }
                ResolvedBody::Empty
            }
            other => other.resolve(),
        }
    }

    /// Adds an action transformer.
    pub fn add_transformer(&mut self, transformer: Arc<dyn MessageActionTransformer>) {
        self.transformers.push(transformer);
    }

    /// Subscribes to messaging shutdown notifications.
    pub fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Registers a live channel.
    pub fn register_channel(&self, channel: Arc<dyn MessageChannel>) -> Result<(), MessagingError> {
        self.channels.add(channel)
    }

    /// Adds and validates a message stub mapping.
    pub fn add_message_stub(
        &self,
        mapping: MessageStubMapping,
    ) -> Result<MessageStubMapping, MessagingError> {
        self.validate_message_stub(&mapping)?;
        self.stubs.add(mapping)
    }

    /// Replaces and validates a message stub mapping.
    pub fn edit_message_stub(
        &self,
        mapping: MessageStubMapping,
    ) -> Result<Option<MessageStubMapping>, MessagingError> {
        self.validate_message_stub(&mapping)?;
        Ok(self.stubs.replace(mapping))
    }

    /// Validates message targets for a stub mapping.
    pub fn validate_message_stub(
        &self,
        mapping: &MessageStubMapping,
    ) -> Result<(), MessagingError> {
        for action in mapping.send_actions() {
            match &action.channel_target {
                ChannelTarget::RequestInitiated {
                    channel_type: Some(ChannelType::Sse),
                    ..
                } => SseMessageValidator.validate(&action.message)?,
                ChannelTarget::Fixed { provider_name, .. } => {
                    if let Some(validator) = self.providers.validator_for_provider(provider_name) {
                        validator.validate(&action.message)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Processes an inbound message on a channel.
    pub async fn process_incoming(
        self: &Arc<Self>,
        channel: Arc<dyn MessageChannel>,
        message: Message,
    ) -> Result<(), MessagingError> {
        let matching = self.stubs.find_matching(channel.as_ref(), &message);
        if let Some(stub) = matching {
            self.execute_actions(
                &stub,
                Some(Arc::clone(&channel)),
                Some(message.clone()),
                None,
            )
            .await?;
            self.journal.add(MessageServeEvent::received_matched(
                channel.as_ref(),
                message,
                stub,
            ));
            Ok(())
        } else {
            self.journal.add(MessageServeEvent::received_unmatched(
                channel.as_ref(),
                message,
            ));
            Ok(())
        }
    }

    /// Processes message stubs triggered by a served HTTP stub or request.
    pub async fn process_http_triggers(self: &Arc<Self>, request: &Request, matched_stub_id: Uuid) {
        let Some(stub) = self.stubs.find_http_trigger(matched_stub_id, request) else {
            return;
        };
        if let Err(error) = self
            .execute_actions(&stub, None, None, Some(request.clone()))
            .await
        {
            tracing::warn!(%error, "message action failed for HTTP trigger");
        }
    }

    async fn execute_actions(
        self: &Arc<Self>,
        stub: &MessageStubMapping,
        originating: Option<Arc<dyn MessageChannel>>,
        incoming: Option<Message>,
        http_request: Option<Request>,
    ) -> Result<(), MessagingError> {
        let context = MessageActionContext {
            stub_mapping: stub.clone(),
            originating_channel: originating.clone(),
            incoming_message: incoming,
            http_request,
        };
        for action in &stub.actions {
            let mut transformed = action.clone();
            for transformer in &self.transformers {
                if transformer.apply_globally()
                    || action_requests_transformer(action, transformer.name())
                {
                    transformed = transformer.transform(transformed, &context);
                }
            }
            let MessageAction::Send(send) = transformed;
            self.execute_send(&send, originating.as_ref()).await?;
        }
        Ok(())
    }

    async fn execute_send(
        self: &Arc<Self>,
        action: &SendMessageAction,
        originating: Option<&Arc<dyn MessageChannel>>,
    ) -> Result<(), MessagingError> {
        let message = self.resolve_definition(&action.message);
        match &action.channel_target {
            ChannelTarget::Originating => {
                if let Some(channel) = originating {
                    channel.send_message(message.clone()).await?;
                    self.journal
                        .add(MessageServeEvent::sent(channel.as_ref(), message));
                }
            }
            ChannelTarget::Fixed {
                provider_name,
                channel_name,
            } => {
                let channel = self.channels.require_fixed(provider_name, channel_name)?;
                channel.send_message(message.clone()).await?;
                self.journal
                    .add(MessageServeEvent::sent(channel.as_ref(), message));
            }
            ChannelTarget::RequestInitiated {
                channel_type,
                request_pattern,
            } => {
                let channels = match channel_type {
                    Some(channel_type) => self
                        .channels
                        .find_by_type_and_request_pattern(*channel_type, request_pattern),
                    None => self.channels.find_by_request_pattern(request_pattern),
                };
                for channel in channels {
                    channel.send_message(message.clone()).await?;
                    self.journal
                        .add(MessageServeEvent::sent(channel.as_ref(), message.clone()));
                }
            }
        }
        Ok(())
    }

    /// Creates a fixed channel and wires its inbound sink.
    pub async fn create_fixed_channel(
        self: &Arc<Self>,
        definition: &FixedChannelDefinition,
    ) -> Result<Arc<dyn MessageChannel>, MessagingError> {
        let sink = Arc::new(FixedChannelSink {
            messaging: Arc::downgrade(self),
            provider_name: definition.provider_name.clone(),
            channel_name: definition.channel_name.clone(),
        });
        let channel = self.providers.create_channel(definition, sink).await?;
        let channel: Arc<dyn MessageChannel> = channel;
        self.channels.add(Arc::clone(&channel))?;
        Ok(channel)
    }

    /// Sends a message to request-initiated channels of a type matching a pattern.
    pub async fn send_channel_message(
        &self,
        channel_type: ChannelType,
        request_pattern: &RequestPattern,
        message: Message,
    ) -> Vec<LoggedMessageChannel> {
        let channels = self
            .channels
            .find_by_type_and_request_pattern(channel_type, request_pattern);
        let mut logged = Vec::new();
        for channel in channels {
            if channel.send_message(message.clone()).await.is_ok() {
                self.journal
                    .add(MessageServeEvent::sent(channel.as_ref(), message.clone()));
                logged.push(LoggedMessageChannel::from_channel(channel.as_ref()));
            }
        }
        logged
    }

    /// Sends a message to a fixed channel via its driver.
    pub async fn send_fixed_message(
        &self,
        provider_name: &str,
        channel_name: &str,
        message: Message,
    ) -> Result<(), MessagingError> {
        let channel = self.channels.require_fixed(provider_name, channel_name)?;
        channel.send_message(message).await
    }

    /// Registers a channel provider.
    pub fn register_provider(&self, provider: ChannelProvider) -> Result<(), MessagingError> {
        self.providers.register(provider)
    }

    /// Updates/renames a channel provider.
    pub fn update_provider(
        &self,
        current_name: &str,
        update: ChannelProvider,
    ) -> Result<ChannelProvider, MessagingError> {
        self.providers.update(current_name, update)
    }

    /// Removes a channel provider.
    pub fn remove_provider(&self, name: &str) {
        self.providers.remove(name);
    }

    /// Lists channels.
    pub fn list_channels(&self) -> Vec<Arc<dyn MessageChannel>> {
        self.channels.all()
    }

    /// Returns a channel by id.
    pub fn get_channel(&self, id: Uuid) -> Option<Arc<dyn MessageChannel>> {
        self.channels.get(id)
    }

    /// Removes and closes a channel.
    pub async fn remove_channel(&self, id: Uuid) -> bool {
        self.channels.remove_and_close(id).await
    }

    /// Resets the message journal.
    pub fn reset_journal(&self) {
        self.journal.reset();
    }

    /// Resets message stubs to file defaults and clears the journal.
    pub fn reset_all(&self) {
        self.stubs.clear();
        if let Err(error) = self.stubs.load_defaults() {
            tracing::warn!(%error, "failed to reload message mappings after reset");
        }
        self.journal.reset();
    }

    /// Closes all channels and wakes journal waiters.
    pub async fn shutdown(&self) {
        self.journal.shutdown();
        self.channels.close_all().await;
        let _ = self.shutdown_tx.send(true);
    }

    /// Processes a message received by a fixed channel.
    async fn process_fixed_inbound(
        self: Arc<Self>,
        provider_name: String,
        channel_name: String,
        message: Message,
    ) -> Result<(), MessagingError> {
        let channel = self
            .channels
            .find_fixed(&provider_name, &channel_name)
            .ok_or_else(|| {
                MessagingError::not_found(format!(
                    "No fixed channel named '{channel_name}' exists on provider '{provider_name}'"
                ))
            })?;
        self.process_incoming(channel, message).await
    }
}

fn action_requests_transformer(action: &MessageAction, name: &str) -> bool {
    match action {
        MessageAction::Send(action) => action.transformers.iter().any(|value| value == name),
    }
}

struct FixedChannelSink {
    messaging: Weak<MessagingService>,
    provider_name: String,
    channel_name: String,
}

#[async_trait]
impl InboundMessageSink for FixedChannelSink {
    async fn receive(&self, message: Message) -> Result<(), MessagingError> {
        let Some(messaging) = self.messaging.upgrade() else {
            return Err(MessagingError::Internal(
                "messaging service has been shut down".to_owned(),
            ));
        };
        messaging
            .process_fixed_inbound(
                self.provider_name.clone(),
                self.channel_name.clone(),
                message,
            )
            .await
    }
}

/// Returns the message pattern used by verification.
pub fn message_pattern(value: &Value) -> Result<MessagePattern, MessagingError> {
    MessagePattern::from_json(value)
}

/// Returns the SSE message validator.
pub fn sse_message_validator() -> Arc<dyn MessageValidator> {
    Arc::new(SseMessageValidator)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{MessageStubMappingService, MessagingOptions, MessagingService};

    #[test]
    fn stubs_sort_by_priority_then_newest_first() {
        let service = MessageStubMappingService::new();
        let mut first = crate::stub::MessageStubMapping::new();
        first.priority = Some(5);
        let first = service.add(first).expect("first");
        let mut second = crate::stub::MessageStubMapping::new();
        second.priority = Some(1);
        let second = service.add(second).expect("second");
        let mut third = crate::stub::MessageStubMapping::new();
        third.priority = Some(5);
        let third = service.add(third).expect("third");

        let sorted = service.all_sorted();
        assert_eq!(sorted[0].id, second.id);
        assert_eq!(sorted[1].id, third.id);
        assert_eq!(sorted[2].id, first.id);
    }

    #[test]
    fn file_backed_store_loads_on_start() {
        let dir = tempfile::tempdir().expect("dir");
        let mapping = json!({
            "name": "file stub",
            "trigger": { "type": "message" },
            "actions": [{
                "type": "send",
                "message": { "body": "hello" },
                "channelTarget": { "type": "originating" }
            }]
        });
        std::fs::write(
            dir.path().join("stub.json"),
            serde_json::to_string(&mapping).expect("json"),
        )
        .expect("write");

        let service = MessageStubMappingService::with_file_root(Some(dir.path().to_path_buf()));
        service.load_defaults().expect("load");
        assert_eq!(service.len(), 1);
        assert_eq!(service.all()[0].name.as_deref(), Some("file stub"));
    }

    #[tokio::test]
    async fn service_creates_with_defaults() {
        let service = MessagingService::new(MessagingOptions::default()).expect("service");
        assert!(service.channels().is_empty());
        assert!(!service.journal().is_disabled());
    }
}
