// SPDX-License-Identifier: Apache-2.0

//! Server-sent events channel and wire formatting.

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use bytes::Bytes;
use rm_core::Request;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::{
    channel::{ChannelType, MessageChannel},
    channel_provider::MessageValidator,
    error::MessagingError,
    message::{Message, MessageDefinition},
};

/// SSE `event` header name.
pub const EVENT_HEADER: &str = "event";
/// SSE `id` header name.
pub const ID_HEADER: &str = "id";
/// SSE `retry` header name.
pub const RETRY_HEADER: &str = "retry";
/// SSE `comment` header name.
pub const COMMENT_HEADER: &str = "comment";

const QUEUE_CAPACITY: usize = 128;
const SEND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Formats one SSE frame.
pub fn format_sse_event(
    event_name: Option<&str>,
    data: Option<&str>,
    id: Option<&str>,
    retry: Option<&str>,
    comment: Option<&str>,
) -> String {
    let mut frame = String::new();
    if let Some(comment) = comment.filter(|value| wire_safe(value)) {
        push_line(&mut frame, &format!(": {comment}"));
    }
    if let Some(id) = id.filter(|value| wire_safe(value)) {
        push_line(&mut frame, &format!("id: {id}"));
    }
    if let Some(event_name) = event_name.filter(|value| wire_safe(value)) {
        push_line(&mut frame, &format!("event: {event_name}"));
    }
    if let Some(retry) = retry.filter(|value| wire_safe(value)) {
        push_line(&mut frame, &format!("retry: {retry}"));
    }
    let normalised = data.unwrap_or("").replace("\r\n", "\n").replace('\r', "\n");
    for line in normalised.split('\n') {
        if line.is_empty() {
            push_line(&mut frame, "data:");
        } else {
            push_line(&mut frame, &format!("data: {line}"));
        }
    }
    frame.push_str("\r\n");
    frame
}

fn push_line(frame: &mut String, line: &str) {
    frame.push_str(line);
    frame.push_str("\r\n");
}

fn wire_safe(value: &str) -> bool {
    !value.contains(['\r', '\n'])
}

/// Validates SSE service headers and plain inline bodies.
pub struct SseMessageValidator;

impl MessageValidator for SseMessageValidator {
    fn validate(&self, message: &MessageDefinition) -> Result<(), MessagingError> {
        for key in [EVENT_HEADER, ID_HEADER, RETRY_HEADER, COMMENT_HEADER] {
            for value in message.headers.get_all(key) {
                reject_line_breaks(
                    &format!("headers/{key}"),
                    &format!("SSE header '{key}'"),
                    value,
                )?;
            }
        }
        if let Some(text) = message.body.plain_text() {
            reject_line_breaks("body", "SSE message body", text)?;
        }
        Ok(())
    }
}

fn reject_line_breaks(pointer: &str, description: &str, value: &str) -> Result<(), MessagingError> {
    if !wire_safe(value) {
        return Err(MessagingError::InvalidInput(rm_core::Errors::new(vec![
            rm_core::ErrorDetail::new(10, "Invalid SSE message")
                .with_source(pointer)
                .with_detail(format!("{description} must not contain line breaks")),
        ])));
    }
    Ok(())
}

/// A server-sent-events channel.
pub struct SseMessageChannel {
    id: Uuid,
    request: Request,
    sender: Mutex<Option<mpsc::Sender<Bytes>>>,
    open: AtomicBool,
}

impl SseMessageChannel {
    /// Creates a channel and its event stream receiver.
    pub fn new(request: Request) -> (Arc<Self>, mpsc::Receiver<Bytes>) {
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let _ = sender.try_send(Bytes::from_static(b": ok\r\n\r\n"));
        let channel = Arc::new(Self {
            id: Uuid::new_v4(),
            request,
            sender: Mutex::new(Some(sender)),
            open: AtomicBool::new(true),
        });
        (channel, receiver)
    }

    /// Creates a channel with an explicit id and stream receiver.
    pub fn with_id(request: Request, id: Uuid) -> (Arc<Self>, mpsc::Receiver<Bytes>) {
        let (sender, receiver) = mpsc::channel(QUEUE_CAPACITY);
        let _ = sender.try_send(Bytes::from_static(b": ok\r\n\r\n"));
        let channel = Arc::new(Self {
            id,
            request,
            sender: Mutex::new(Some(sender)),
            open: AtomicBool::new(true),
        });
        (channel, receiver)
    }

    /// Marks the channel closed without awaiting.
    pub fn mark_closed(&self) {
        self.open.store(false, Ordering::SeqCst);
        if let Some(sender) = self
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            drop(sender);
        }
    }

    /// Queues an SSE frame. Missing fields are omitted, unsafe service fields
    /// containing CR or LF are dropped to prevent frame injection.
    pub async fn send_event(
        &self,
        event_name: Option<&str>,
        data: Option<&str>,
        id: Option<&str>,
        retry: Option<&str>,
        comment: Option<&str>,
    ) -> Result<(), MessagingError> {
        if !self.open.load(Ordering::SeqCst) {
            return Ok(());
        }
        let frame = format_sse_event(event_name, data, id, retry, comment);
        let sender = self
            .sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let Some(sender) = sender else {
            return Ok(());
        };
        match tokio::time::timeout(SEND_TIMEOUT, sender.send(Bytes::from(frame))).await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => {
                self.mark_closed();
                Ok(())
            }
            Err(_) => {
                tracing::warn!("dropping slow SSE consumer");
                self.mark_closed();
                Err(MessagingError::Internal(
                    "timed out sending SSE event".to_owned(),
                ))
            }
        }
    }
}

#[async_trait]
impl MessageChannel for SseMessageChannel {
    fn id(&self) -> Uuid {
        self.id
    }

    fn channel_type(&self) -> ChannelType {
        ChannelType::Sse
    }

    fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    async fn send_message(&self, message: Message) -> Result<(), MessagingError> {
        if !self.is_open() {
            return Ok(());
        }
        let data = if message.is_binary() {
            STANDARD.encode(message.body_as_bytes())
        } else {
            message.body_as_string().unwrap_or_default()
        };
        let event_name = message.headers.get_first(EVENT_HEADER);
        let id = message.headers.get_first(ID_HEADER);
        let retry = message.headers.get_first(RETRY_HEADER);
        let comment = message.headers.get_first(COMMENT_HEADER);
        self.send_event(event_name, Some(&data), id, retry, comment)
            .await
    }

    async fn close(&self) {
        self.mark_closed();
    }

    fn initiating_request(&self) -> Option<&Request> {
        Some(&self.request)
    }
}

impl std::fmt::Debug for SseMessageChannel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SseMessageChannel")
            .field("id", &self.id)
            .field("open", &self.is_open())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::format_sse_event;

    #[test]
    fn frame_orders_fields_and_terminates_with_blank_line() {
        let frame = format_sse_event(
            Some("userLogin"),
            Some("{\"id\":1}"),
            Some("evt-1"),
            Some("5000"),
            Some("keep-alive"),
        );
        assert_eq!(
            frame,
            ": keep-alive\r\nid: evt-1\r\nevent: userLogin\r\nretry: 5000\r\ndata: {\"id\":1}\r\n\r\n"
        );
    }

    #[test]
    fn body_lines_are_split_and_empty_body_is_data_only() {
        assert_eq!(
            format_sse_event(None, Some("one\ntwo"), None, None, None),
            "data: one\r\ndata: two\r\n\r\n"
        );
        assert_eq!(
            format_sse_event(None, Some(""), None, None, None),
            "data:\r\n\r\n"
        );
    }

    #[test]
    fn service_fields_reject_line_breaks() {
        let frame = format_sse_event(Some("bad\nname"), Some("ok"), Some("bad\rid"), None, None);
        assert_eq!(frame, "data: ok\r\n\r\n");
    }
}
