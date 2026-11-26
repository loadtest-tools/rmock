// SPDX-License-Identifier: Apache-2.0

use async_trait::async_trait;
use futures_core::Stream;
use rm_core::{Headers, Request, Response};

use crate::adapter::HttpResponseBody;

/// An HTTP upgrade request handed to the handler.
pub type UpgradeRequest = hyper::upgrade::OnUpgrade;

/// A streaming HTTP response, used for server-sent events.
pub struct StreamingResponse {
    /// HTTP status code.
    pub status: u16,
    /// Optional HTTP/1.1 reason phrase.
    pub status_message: Option<String>,
    /// Response headers.
    pub headers: Headers,
    pub(crate) body: HttpResponseBody,
}

impl StreamingResponse {
    /// Creates a streaming response from a byte stream.
    pub fn new<S>(status: u16, headers: Headers, stream: S) -> Self
    where
        S: Stream<Item = bytes::Bytes> + Send + Sync + 'static,
    {
        use futures_util::StreamExt as _;
        use http_body::Frame;
        use http_body_util::StreamBody;

        let body = http_body_util::BodyExt::boxed(StreamBody::new(
            stream.map(|data| Ok::<_, crate::error::FaultError>(Frame::data(data))),
        ));
        Self {
            status,
            status_message: None,
            headers,
            body,
        }
    }

    /// Creates a streaming response from a fallible byte stream.
    pub fn from_fallible<S>(status: u16, headers: Headers, stream: S) -> Self
    where
        S: Stream<Item = Result<bytes::Bytes, crate::error::FaultError>> + Send + Sync + 'static,
    {
        use futures_util::StreamExt as _;
        use http_body::Frame;
        use http_body_util::StreamBody;

        Self {
            status,
            status_message: None,
            headers,
            body: http_body_util::BodyExt::boxed(StreamBody::new(
                stream.map(|result| result.map(Frame::data)),
            )),
        }
    }
}

/// The result of handling a request at the transport boundary.
pub enum HandlerOutcome {
    /// A buffered domain response.
    Response(Response),
    /// A streaming response, such as an SSE channel.
    Streaming(StreamingResponse),
}

/// A transport-independent request handler.
#[async_trait]
pub trait Handler: Send + Sync + 'static {
    /// Handles a Rmock domain request and returns a domain response.
    async fn handle(&self, request: Request) -> Response;

    /// Handles a request that may upgrade or stream, given the hyper upgrade
    /// handle when one is available.
    async fn handle_with_upgrade(
        &self,
        request: Request,
        _on_upgrade: Option<UpgradeRequest>,
    ) -> HandlerOutcome {
        HandlerOutcome::Response(self.handle(request).await)
    }
}
