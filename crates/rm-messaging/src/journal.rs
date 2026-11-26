// SPDX-License-Identifier: Apache-2.0

//! Message journal, serve events and verification.

use std::{
    collections::VecDeque,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use rm_core::Request;
use rm_matching::StringValuePattern;
use serde_json::{Map, Value, json};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::{
    channel::{ChannelType, MessageChannel},
    message::Message,
    stub::{MessagePattern, MessageStubMapping},
};

/// Event direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageServeEventType {
    /// Inbound message.
    Received,
    /// Outbound message.
    Sent,
}

impl MessageServeEventType {
    /// Returns the wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Sent => "sent",
        }
    }
}

/// A logged channel snapshot.
#[derive(Clone, Debug)]
pub enum LoggedMessageChannel {
    /// Request-initiated channel.
    RequestInitiated {
        /// Channel identifier.
        id: Uuid,
        /// Channel type.
        channel_type: ChannelType,
        /// True when the channel was open at event time.
        open: bool,
        /// Initiating HTTP request.
        initiating_request: Option<Box<Request>>,
    },
    /// Fixed channel.
    Fixed {
        /// Channel identifier.
        id: Uuid,
        /// True when the channel was open at event time.
        open: bool,
        /// Provider name.
        provider_name: String,
        /// Channel name.
        channel_name: String,
    },
}

impl LoggedMessageChannel {
    /// Creates a snapshot from a live channel.
    pub fn from_channel(channel: &dyn MessageChannel) -> Self {
        if let Some((provider_name, channel_name)) = channel.fixed_coordinates() {
            return Self::Fixed {
                id: channel.id(),
                open: channel.is_open(),
                provider_name: provider_name.to_owned(),
                channel_name: channel_name.to_owned(),
            };
        }
        Self::RequestInitiated {
            id: channel.id(),
            channel_type: channel.channel_type(),
            open: channel.is_open(),
            initiating_request: channel.initiating_request().cloned().map(Box::new),
        }
    }

    /// Returns the channel identifier.
    pub fn id(&self) -> Uuid {
        match self {
            Self::RequestInitiated { id, .. } | Self::Fixed { id, .. } => *id,
        }
    }

    /// Returns the channel type.
    pub fn channel_type(&self) -> ChannelType {
        match self {
            Self::RequestInitiated { channel_type, .. } => *channel_type,
            Self::Fixed { .. } => ChannelType::Fixed,
        }
    }

    /// Returns true when the channel was open.
    pub fn is_open(&self) -> bool {
        match self {
            Self::RequestInitiated { open, .. } | Self::Fixed { open, .. } => *open,
        }
    }

    /// Returns the initiating request, when present.
    pub fn initiating_request(&self) -> Option<&Request> {
        match self {
            Self::RequestInitiated {
                initiating_request, ..
            } => initiating_request.as_deref(),
            Self::Fixed { .. } => None,
        }
    }

    /// Serialises the channel as JSON.
    pub fn as_json(&self) -> Value {
        match self {
            Self::RequestInitiated {
                id,
                channel_type,
                open,
                initiating_request,
            } => {
                let mut object = Map::new();
                object.insert(
                    "type".to_owned(),
                    Value::String(channel_type.as_str().to_owned()),
                );
                object.insert("id".to_owned(), Value::String(id.to_string()));
                object.insert("open".to_owned(), Value::Bool(*open));
                if let Some(request) = initiating_request.as_deref() {
                    object.insert("initiatingRequest".to_owned(), logged_request_json(request));
                }
                Value::Object(object)
            }
            Self::Fixed {
                id,
                open,
                provider_name,
                channel_name,
            } => json!({
                "type": "fixed",
                "id": id.to_string(),
                "open": open,
                "providerName": provider_name,
                "channelName": channel_name
            }),
        }
    }
}

/// A message journal event.
#[derive(Clone, Debug)]
pub struct MessageServeEvent {
    /// Event identifier.
    pub id: Uuid,
    /// Event direction.
    pub event_type: MessageServeEventType,
    /// Channel snapshot.
    pub channel: LoggedMessageChannel,
    /// Message.
    pub message: Message,
    /// Matched stub mapping, when the event was matched.
    pub stub_mapping: Option<MessageStubMapping>,
    /// True when a stub matched.
    pub was_matched: bool,
    /// Event timestamp.
    pub timestamp: jiff::Timestamp,
    /// Optional sub-events.
    pub sub_events: Vec<Value>,
}

impl MessageServeEvent {
    /// Creates a received matched event.
    pub fn received_matched(
        channel: &dyn MessageChannel,
        message: Message,
        stub: MessageStubMapping,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            event_type: MessageServeEventType::Received,
            channel: LoggedMessageChannel::from_channel(channel),
            message,
            stub_mapping: Some(stub),
            was_matched: true,
            timestamp: jiff::Timestamp::now(),
            sub_events: Vec::new(),
        }
    }

    /// Creates a received unmatched event.
    pub fn received_unmatched(channel: &dyn MessageChannel, message: Message) -> Self {
        Self {
            id: Uuid::new_v4(),
            event_type: MessageServeEventType::Received,
            channel: LoggedMessageChannel::from_channel(channel),
            message,
            stub_mapping: None,
            was_matched: false,
            timestamp: jiff::Timestamp::now(),
            sub_events: Vec::new(),
        }
    }

    /// Creates a sent event.
    pub fn sent(channel: &dyn MessageChannel, message: Message) -> Self {
        Self {
            id: Uuid::new_v4(),
            event_type: MessageServeEventType::Sent,
            channel: LoggedMessageChannel::from_channel(channel),
            message,
            stub_mapping: None,
            was_matched: true,
            timestamp: jiff::Timestamp::now(),
            sub_events: Vec::new(),
        }
    }

    /// Returns true for received events.
    pub fn is_received(&self) -> bool {
        self.event_type == MessageServeEventType::Received
    }

    /// Returns true for sent events.
    pub fn is_sent(&self) -> bool {
        self.event_type == MessageServeEventType::Sent
    }

    /// Serialises the event as JSON.
    pub fn as_json(&self) -> Value {
        let mut object = Map::new();
        object.insert("id".to_owned(), Value::String(self.id.to_string()));
        object.insert(
            "eventType".to_owned(),
            Value::String(self.event_type.as_str().to_owned()),
        );
        object.insert("channel".to_owned(), self.channel.as_json());
        object.insert("message".to_owned(), self.message.as_json());
        if let Some(stub) = &self.stub_mapping {
            object.insert("stubMapping".to_owned(), stub.to_json());
        }
        object.insert("wasMatched".to_owned(), Value::Bool(self.was_matched));
        object.insert(
            "timestamp".to_owned(),
            Value::String(self.timestamp.to_string()),
        );
        if !self.sub_events.is_empty() {
            object.insert(
                "subEvents".to_owned(),
                Value::Array(self.sub_events.clone()),
            );
        }
        Value::Object(object)
    }

    /// Returns true when the event matches a message pattern.
    pub fn matches(&self, pattern: &MessagePattern) -> bool {
        pattern.matches_request_message(self.channel.initiating_request(), &self.message)
    }
}

/// Storage abstraction for the message journal.
pub trait MessageJournalStore: Send + Sync {
    /// Adds an event.
    fn add(&self, event: MessageServeEvent);
    /// Returns an event by id.
    fn get(&self, id: Uuid) -> Option<MessageServeEvent>;
    /// Returns all events, newest first.
    fn all(&self) -> Vec<MessageServeEvent>;
    /// Removes an event.
    fn remove(&self, id: Uuid);
    /// Clears the store.
    fn clear(&self);
}

/// In-memory message journal store.
#[derive(Default)]
pub struct InMemoryMessageJournalStore {
    events: RwLock<VecDeque<MessageServeEvent>>,
    max_entries: Option<usize>,
}

impl InMemoryMessageJournalStore {
    /// Creates a store with an optional entry limit.
    pub fn new(max_entries: Option<usize>) -> Self {
        Self {
            events: RwLock::new(VecDeque::new()),
            max_entries,
        }
    }
}

impl MessageJournalStore for InMemoryMessageJournalStore {
    fn add(&self, event: MessageServeEvent) {
        let mut events = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        events.push_front(event);
        if let Some(max_entries) = self.max_entries {
            while events.len() > max_entries {
                events.pop_back();
            }
        }
    }

    fn get(&self, id: Uuid) -> Option<MessageServeEvent> {
        self.events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .find(|event| event.id == id)
            .cloned()
    }

    fn all(&self) -> Vec<MessageServeEvent> {
        self.events
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    fn remove(&self, id: Uuid) {
        let mut events = self
            .events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        events.retain(|event| event.id != id);
    }

    fn clear(&self) {
        self.events
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }
}

/// The message journal with wait support.
pub struct MessageJournal {
    store: Arc<dyn MessageJournalStore>,
    notify: Notify,
    disabled: bool,
    shutdown: AtomicBool,
}

impl MessageJournal {
    /// Creates a journal.
    pub fn new(store: Arc<dyn MessageJournalStore>, disabled: bool) -> Self {
        Self {
            store,
            notify: Notify::new(),
            disabled,
            shutdown: AtomicBool::new(false),
        }
    }

    /// Creates an in-memory journal.
    pub fn in_memory(disabled: bool, max_entries: Option<usize>) -> Self {
        Self::new(
            Arc::new(InMemoryMessageJournalStore::new(max_entries)),
            disabled,
        )
    }

    /// Returns true when the journal is disabled.
    pub fn is_disabled(&self) -> bool {
        self.disabled
    }

    /// Records an event.
    pub fn add(&self, event: MessageServeEvent) {
        if self.disabled {
            return;
        }
        self.store.add(event);
        self.notify.notify_waiters();
    }

    /// Returns all events, newest first.
    pub fn all(&self) -> Vec<MessageServeEvent> {
        self.store.all()
    }

    /// Returns an event by id.
    pub fn get(&self, id: Uuid) -> Option<MessageServeEvent> {
        self.store.get(id)
    }

    /// Counts matching events.
    pub fn count(&self, pattern: &MessagePattern) -> usize {
        self.store
            .all()
            .iter()
            .filter(|event| event.matches(pattern))
            .count()
    }

    /// Returns matching events, oldest first.
    pub fn find(&self, pattern: &MessagePattern) -> Vec<MessageServeEvent> {
        let mut events: Vec<_> = self
            .store
            .all()
            .into_iter()
            .filter(|event| event.matches(pattern))
            .collect();
        events.reverse();
        events
    }

    /// Removes an event.
    pub fn remove(&self, id: Uuid) -> bool {
        if self.store.get(id).is_some() {
            self.store.remove(id);
            true
        } else {
            false
        }
    }

    /// Removes matching events and returns them, newest first.
    pub fn remove_matching(&self, pattern: &MessagePattern) -> Vec<MessageServeEvent> {
        let removed: Vec<_> = self
            .store
            .all()
            .into_iter()
            .filter(|event| event.matches(pattern))
            .collect();
        for event in &removed {
            self.store.remove(event.id);
        }
        removed
    }

    /// Removes events whose stub metadata matches a pattern.
    pub fn remove_for_stub_metadata(&self, pattern: &StringValuePattern) -> Vec<MessageServeEvent> {
        let removed: Vec<_> = self
            .store
            .all()
            .into_iter()
            .filter(|event| {
                event.stub_mapping.as_ref().is_some_and(|stub| {
                    let metadata = stub.metadata.as_value().to_string();
                    pattern.match_value(Some(&metadata)).is_exact()
                })
            })
            .collect();
        for event in &removed {
            self.store.remove(event.id);
        }
        removed
    }

    /// Clears all events.
    pub fn reset(&self) {
        self.store.clear();
    }

    /// Wakes waiters and stops future waits.
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    /// Waits for one matching event. Returns the newest matching event.
    pub async fn wait_for_event(
        &self,
        pattern: &MessagePattern,
        max_wait: Duration,
    ) -> Option<MessageServeEvent> {
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            let notified = self.notify.notified();
            if let Some(event) = self
                .store
                .all()
                .into_iter()
                .find(|event| event.matches(pattern))
            {
                return Some(event);
            }
            if self.shutdown.load(Ordering::SeqCst) {
                return None;
            }
            if tokio::time::Instant::now() >= deadline {
                return self
                    .store
                    .all()
                    .into_iter()
                    .find(|event| event.matches(pattern));
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep_until(deadline) => {}
            }
        }
    }

    /// Waits until `count` matching events exist, returning up to `count`
    /// newest matching events or the partial result on timeout.
    pub async fn wait_for_events(
        &self,
        pattern: &MessagePattern,
        count: usize,
        max_wait: Duration,
    ) -> Vec<MessageServeEvent> {
        let count = count.max(1);
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            let notified = self.notify.notified();
            let matching: Vec<_> = self
                .store
                .all()
                .into_iter()
                .filter(|event| event.matches(pattern))
                .collect();
            if matching.len() >= count || self.shutdown.load(Ordering::SeqCst) {
                return matching.into_iter().take(count).collect();
            }
            if tokio::time::Instant::now() >= deadline {
                return self
                    .store
                    .all()
                    .into_iter()
                    .filter(|event| event.matches(pattern))
                    .take(count)
                    .collect();
            }
            tokio::select! {
                _ = notified => {}
                _ = tokio::time::sleep_until(deadline) => {}
            }
        }
    }
}

impl std::fmt::Debug for MessageJournal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MessageJournal")
            .field("disabled", &self.disabled)
            .field("events", &self.store.all().len())
            .finish()
    }
}

/// JSON shape for `GET /__admin/messages`.
#[derive(Clone, Debug)]
pub struct GetMessageServeEventsResult {
    /// Events.
    pub events: Vec<MessageServeEvent>,
    /// True when the journal is disabled.
    pub message_journal_disabled: bool,
}

impl GetMessageServeEventsResult {
    /// Serialises the result.
    pub fn as_json(&self) -> Value {
        json!({
            "messageServeEvents": self.events.iter().map(MessageServeEvent::as_json).collect::<Vec<_>>(),
            "messageJournalDisabled": self.message_journal_disabled
        })
    }
}

/// JSON shape for find/remove message event operations.
#[derive(Clone, Debug)]
pub struct FindMessageServeEventsResult {
    /// Events.
    pub events: Vec<MessageServeEvent>,
}

impl FindMessageServeEventsResult {
    /// Serialises the result.
    pub fn as_json(&self) -> Value {
        json!({
            "messageServeEvents": self.events.iter().map(MessageServeEvent::as_json).collect::<Vec<_>>()
        })
    }
}

/// JSON shape for message verification counts.
#[derive(Clone, Debug)]
pub struct MessageVerificationResult {
    /// Matching event count.
    pub count: usize,
    /// True when the journal is disabled.
    pub message_journal_disabled: bool,
}

impl MessageVerificationResult {
    /// Serialises the result.
    pub fn as_json(&self) -> Value {
        json!({
            "count": self.count,
            "messageJournalDisabled": self.message_journal_disabled
        })
    }
}

/// Builds the Rmock JSON representation of a logged request.
pub fn logged_request_json(request: &Request) -> Value {
    let body = request_entity_bytes(request);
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
            .map_or(Value::Null, |ip| Value::String(ip.to_string())),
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
    Value::Object(object)
}

fn request_entity_bytes(request: &Request) -> Vec<u8> {
    match &request.body {
        rm_core::Entity::Empty => Vec::new(),
        rm_core::Entity::Text { data, .. } => data.as_bytes().to_vec(),
        rm_core::Entity::Json(value) => serde_json::to_vec(value).unwrap_or_default(),
        rm_core::Entity::Binary(data) => data.clone(),
        rm_core::Entity::File(_) | rm_core::Entity::BlobRef(_) => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{MessageJournal, MessageServeEvent, MessageServeEventType};
    use crate::{
        channel::{ChannelType, MessageChannel},
        message::Message,
        stub::MessageStubMapping,
    };
    use async_trait::async_trait;
    use rm_core::Request;
    use uuid::Uuid;

    struct TestChannel {
        id: Uuid,
        request: Request,
    }

    #[async_trait]
    impl MessageChannel for TestChannel {
        fn id(&self) -> Uuid {
            self.id
        }

        fn channel_type(&self) -> ChannelType {
            ChannelType::WebSocket
        }

        fn is_open(&self) -> bool {
            true
        }

        async fn send_message(&self, _: Message) -> Result<(), crate::error::MessagingError> {
            Ok(())
        }

        async fn close(&self) {}

        fn initiating_request(&self) -> Option<&Request> {
            Some(&self.request)
        }
    }

    fn channel() -> TestChannel {
        TestChannel {
            id: Uuid::new_v4(),
            request: Request::new(
                rm_core::RequestMethod::get(),
                rm_core::url::PathAndQuery::parse("/ws").expect("path"),
            ),
        }
    }

    #[test]
    fn events_serialise_with_channel_and_message() {
        let channel = channel();
        let event = MessageServeEvent::received_unmatched(&channel, Message::text("hello"));
        let json = event.as_json();
        assert_eq!(json["eventType"], "received");
        assert_eq!(json["channel"]["type"], "websocket");
        assert_eq!(json["message"]["body"], "hello");
        assert_eq!(json["wasMatched"], false);
    }

    #[test]
    fn sent_event_marks_matched() {
        let channel = channel();
        let event = MessageServeEvent::sent(&channel, Message::text("hello"));
        assert_eq!(event.event_type, MessageServeEventType::Sent);
        assert!(event.was_matched);
    }

    #[test]
    fn journal_all_is_newest_first_and_find_is_oldest_first() {
        let journal = MessageJournal::in_memory(false, None);
        let channel = channel();
        journal.add(MessageServeEvent::received_unmatched(
            &channel,
            Message::text("one"),
        ));
        journal.add(MessageServeEvent::received_unmatched(
            &channel,
            Message::text("two"),
        ));
        assert_eq!(
            journal.all()[0].message.body_as_string().as_deref(),
            Some("two")
        );
        let pattern = crate::stub::MessagePattern::anything();
        assert_eq!(
            journal.find(&pattern)[0]
                .message
                .body_as_string()
                .as_deref(),
            Some("one")
        );
    }

    #[tokio::test]
    async fn wait_for_event_returns_matching_event_or_times_out() {
        let journal = std::sync::Arc::new(MessageJournal::in_memory(false, None));
        let channel = channel();
        let pattern = crate::stub::MessagePattern {
            channel: None,
            body: Some(
                rm_matching::StringValuePattern::from_json(&serde_json::json!({
                    "equalTo": "wanted"
                }))
                .expect("pattern"),
            ),
        };
        let waiter_journal = journal.clone();
        let waiter = tokio::spawn(async move {
            waiter_journal
                .wait_for_event(&pattern, Duration::from_secs(2))
                .await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        journal.add(MessageServeEvent::received_matched(
            &channel,
            Message::text("wanted"),
            MessageStubMapping::new(),
        ));
        let event = waiter.await.expect("join").expect("event");
        assert_eq!(event.message.body_as_string().as_deref(), Some("wanted"));
    }

    #[tokio::test]
    async fn wait_for_event_times_out_empty() {
        let journal = MessageJournal::in_memory(false, None);
        let event = journal
            .wait_for_event(
                &crate::stub::MessagePattern::anything(),
                Duration::from_millis(30),
            )
            .await;
        assert!(event.is_none());
    }
}
