// SPDX-License-Identifier: Apache-2.0

use super::{Entity, Headers};
use crate::stubbing::{ChunkedDribbleDelay, Fault};

/// The messaging channel kind requested by a response definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChannelKind {
    /// Upgrade the HTTP connection to a WebSocket channel.
    WebSocket,
    /// Stream an SSE event channel in the HTTP response body.
    Sse,
}

/// An HTTP response produced by the response engine.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    /// HTTP status code.
    pub status: u16,
    /// Optional HTTP/1.1 reason phrase.
    pub status_message: Option<String>,
    /// Response headers.
    pub headers: Headers,
    /// Response body.
    pub body: Entity,
    /// Delay applied before sending the response.
    pub initial_delay_ms: u64,
    /// Chunked dribble options.
    pub chunked_dribble: Option<ChunkedDribbleDelay>,
    /// Transport fault.
    pub fault: Option<Fault>,
    /// True when the response was proxied from an upstream service.
    pub from_proxy: bool,
    /// False for the not-matched response.
    pub was_configured: bool,
    /// Requested messaging channel, when the response opens one.
    pub channel: Option<ChannelKind>,
}

impl Response {
    /// Creates an empty response with the given status.
    pub fn new(status: u16) -> Self {
        Self {
            status,
            status_message: None,
            headers: Headers::new(),
            body: Entity::empty(),
            initial_delay_ms: 0,
            chunked_dribble: None,
            fault: None,
            from_proxy: false,
            was_configured: true,
            channel: None,
        }
    }

    /// Creates a `200 OK` response.
    pub fn ok() -> Self {
        Self::new(200)
    }

    /// Creates a `404 Not Found` response.
    pub fn not_found() -> Self {
        Self::new(404)
    }

    /// Adds or replaces a header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Sets the response body.
    #[must_use]
    pub fn with_body(mut self, body: Entity) -> Self {
        self.body = body;
        self
    }

    /// Sets the reason phrase.
    #[must_use]
    pub fn with_status_message(mut self, message: impl Into<String>) -> Self {
        self.status_message = Some(message.into());
        self
    }

    /// Sets the initial delay.
    #[must_use]
    pub fn with_delay(mut self, millis: u64) -> Self {
        self.initial_delay_ms = millis;
        self
    }

    /// Sets chunked dribble options.
    #[must_use]
    pub fn with_chunked_dribble(mut self, delay: ChunkedDribbleDelay) -> Self {
        self.chunked_dribble = Some(delay);
        self
    }

    /// Sets a transport fault.
    #[must_use]
    pub fn with_fault(mut self, fault: Fault) -> Self {
        self.fault = Some(fault);
        self
    }

    /// Sets the messaging channel opened by this response.
    #[must_use]
    pub fn with_channel(mut self, channel: ChannelKind) -> Self {
        self.channel = Some(channel);
        self
    }

    /// Marks the response as proxied.
    #[must_use]
    pub fn with_from_proxy(mut self, from_proxy: bool) -> Self {
        self.from_proxy = from_proxy;
        self
    }

    /// Returns true for 2xx responses.
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// Returns the body as text when available.
    pub fn body_as_string(&self) -> Option<&str> {
        self.body.as_text()
    }
}

impl Default for Response {
    fn default() -> Self {
        Self::ok()
    }
}

#[cfg(test)]
mod tests {
    use super::{Entity, Response};

    #[test]
    fn response_builder_helpers_work() {
        let response = Response::ok()
            .with_header("Content-Type", "text/plain")
            .with_body(Entity::text("hello"));

        assert!(response.is_success());
        assert_eq!(
            response.headers.get_first("content-type"),
            Some("text/plain")
        );
        assert_eq!(response.body_as_string(), Some("hello"));
    }
}
