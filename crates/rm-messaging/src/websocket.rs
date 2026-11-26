// SPDX-License-Identifier: Apache-2.0

//! Request-initiated WebSocket channel.

use std::sync::Arc;

use async_trait::async_trait;
use rm_core::Request;
use uuid::Uuid;

use crate::{
    channel::{ChannelType, MessageChannel},
    error::MessagingError,
    message::Message,
};

/// Transport session capable of delivering WebSocket messages.
#[async_trait]
pub trait WebSocketSession: Send + Sync {
    /// Returns true while the session is open.
    fn is_open(&self) -> bool;

    /// Sends a message.
    async fn send_message(&self, message: Message) -> Result<(), MessagingError>;

    /// Closes the session.
    async fn close(&self);
}

/// A WebSocket channel initiated by an HTTP upgrade request.
pub struct WebSocketMessageChannel {
    id: Uuid,
    request: Request,
    session: Option<Arc<dyn WebSocketSession>>,
}

impl WebSocketMessageChannel {
    /// Creates a channel with a generated identifier.
    pub fn new(request: Request, session: Arc<dyn WebSocketSession>) -> Arc<Self> {
        Arc::new(Self {
            id: Uuid::new_v4(),
            request,
            session: Some(session),
        })
    }

    /// Creates a channel with an explicit identifier.
    pub fn with_id(id: Uuid, request: Request, session: Arc<dyn WebSocketSession>) -> Arc<Self> {
        Arc::new(Self {
            id,
            request,
            session: Some(session),
        })
    }

    /// Returns the session, when present.
    pub fn session(&self) -> Option<&Arc<dyn WebSocketSession>> {
        self.session.as_ref()
    }
}

#[async_trait]
impl MessageChannel for WebSocketMessageChannel {
    fn id(&self) -> Uuid {
        self.id
    }

    fn channel_type(&self) -> ChannelType {
        ChannelType::WebSocket
    }

    fn is_open(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.is_open())
    }

    async fn send_message(&self, message: Message) -> Result<(), MessagingError> {
        match &self.session {
            Some(session) if session.is_open() => session.send_message(message).await,
            _ => Ok(()),
        }
    }

    async fn close(&self) {
        if let Some(session) = &self.session {
            session.close().await;
        }
    }

    fn initiating_request(&self) -> Option<&Request> {
        Some(&self.request)
    }
}

impl std::fmt::Debug for WebSocketMessageChannel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WebSocketMessageChannel")
            .field("id", &self.id)
            .field("open", &self.is_open())
            .finish()
    }
}
