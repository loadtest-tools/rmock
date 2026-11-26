// SPDX-License-Identifier: Apache-2.0

//! WebSocket, SSE, fixed channels and message stub support for Rmock.
//!
//! The crate models Rmock's messaging subsystem: messages and message
//! definitions, message stub mappings with triggers/actions, request-initiated
//! WebSocket and SSE channels, provider-backed fixed channels and the message
//! journal used for verification.

pub mod action;
pub mod channel;
pub mod channel_provider;
pub mod error;
pub mod journal;
pub mod message;
pub mod service;
pub mod sse;
pub mod stub;
pub mod websocket;

pub use action::{ChannelTarget, MessageAction, SendMessageAction};
pub use channel::{ChannelType, MessageChannel, MessageChannels};
pub use channel_provider::{
    ChannelProvider, ChannelProviderDriver, ChannelProviderRegistry, FixedChannel,
    FixedChannelDefinition, InMemoryChannelProviderDriver, InboundMessageSink, MessageValidator,
};
pub use error::MessagingError;
pub use journal::{
    FindMessageServeEventsResult, GetMessageServeEventsResult, InMemoryMessageJournalStore,
    LoggedMessageChannel, MessageJournal, MessageJournalStore, MessageServeEvent,
    MessageServeEventType, MessageVerificationResult,
};
pub use message::{
    Message, MessageBody, MessageDefinition, MessageHeader, MessageHeaders, ResolvedBody,
};
pub use service::{
    MessageActionContext, MessageActionTransformer, MessageStores, MessageStubMappingService,
    MessagingOptions, MessagingService, NoopMessageActionTransformer,
    TemplateMessageActionTransformer,
};
pub use sse::{SseMessageChannel, SseMessageValidator, format_sse_event};
pub use stub::{
    ChannelPattern, DEFAULT_PRIORITY, HttpRequestTrigger, HttpStubTrigger, IncomingMessageTrigger,
    MessagePattern, MessageStubMapping, MessageStubMappingOrMappings, MessageTrigger,
};
pub use websocket::{WebSocketMessageChannel, WebSocketSession};

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-messaging";

/// Returns the human-readable crate name.
pub const fn crate_name() -> &'static str {
    CRATE_NAME
}
