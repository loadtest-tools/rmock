// SPDX-License-Identifier: Apache-2.0

use std::{
    future::Future,
    net::SocketAddr,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use bytes::Bytes;
use http::{
    HeaderName, HeaderValue, StatusCode, Version,
    header::{CONTENT_LENGTH, CONTENT_TYPE, HOST},
    request::Parts,
    uri::Authority,
};
use http_body::{Body, Frame, SizeHint};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited, combinators::BoxBody};
use hyper::body::Incoming;
use rm_core::{
    Cookies, Entity, Headers as DomainHeaders, HttpProtocol, QueryParams, Request, RequestMethod,
    Response,
    url::{AbsoluteUrl, Host, PathAndQuery, Scheme},
};
use serde_json::json;
use thiserror::Error;
use tokio::time::Sleep;

use crate::error::FaultError;

/// Errors produced while translating between transport and domain types.
#[derive(Debug, Error)]
pub(crate) enum AdapterError {
    /// The request path and query were invalid.
    #[error("invalid request target: {0}")]
    InvalidTarget(String),

    /// The request host was invalid.
    #[error("invalid host: {0}")]
    InvalidHost(String),

    /// The request method was invalid.
    #[error("invalid method: {0}")]
    InvalidMethod(String),

    /// The request body exceeded the configured limit.
    #[error("request body exceeds {0} bytes")]
    BodyTooLarge(usize),

    /// Reading the request body failed.
    #[error("failed to read request body: {0}")]
    BodyRead(String),

    /// A response body type cannot be rendered by this stage.
    #[error("unsupported response body type")]
    UnsupportedBody,

    /// Building the HTTP response failed.
    #[error("failed to build HTTP response: {0}")]
    ResponseBuild(String),
}

impl AdapterError {
    fn status(&self) -> StatusCode {
        match self {
            Self::BodyTooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            Self::UnsupportedBody | Self::ResponseBuild(_) => StatusCode::INTERNAL_SERVER_ERROR,
            Self::InvalidTarget(_)
            | Self::InvalidHost(_)
            | Self::InvalidMethod(_)
            | Self::BodyRead(_) => StatusCode::BAD_REQUEST,
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::BodyTooLarge(_) => "Request body too large",
            Self::UnsupportedBody => "Unsupported response body",
            Self::ResponseBuild(_) => "Response serialization failed",
            Self::InvalidTarget(_) => "Invalid request target",
            Self::InvalidHost(_) => "Invalid host",
            Self::InvalidMethod(_) => "Invalid request method",
            Self::BodyRead(_) => "Invalid request body",
        }
    }
}

/// Converts a hyper request into a domain request.
pub(crate) async fn request_from_http_parts(
    parts: Parts,
    body: Incoming,
    peer: SocketAddr,
    is_tls: bool,
    max_body_size: usize,
) -> Result<Request, AdapterError> {
    let method = RequestMethod::parse(parts.method.as_str())
        .map_err(|error| AdapterError::InvalidMethod(error.to_string()))?;

    let scheme = if is_tls || parts.uri.scheme_str() == Some("https") {
        Scheme::https()
    } else {
        Scheme::http()
    };
    let default_port = scheme.default_port().unwrap_or(80);

    let authority = parts.uri.authority().map(Authority::to_string).or_else(|| {
        parts
            .headers
            .get(HOST)
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned)
    });

    let (host, port) = match authority {
        Some(authority) => {
            let authority: Authority =
                authority.parse().map_err(|error: http::uri::InvalidUri| {
                    AdapterError::InvalidHost(error.to_string())
                })?;
            let host = Host::parse(authority.host())
                .map_err(|error| AdapterError::InvalidHost(error.to_string()))?;
            let port = authority.port_u16().unwrap_or(default_port);
            (host, port)
        }
        None => (Host::localhost(), default_port),
    };

    let target = parts
        .uri
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str);
    let path_and_query = PathAndQuery::parse(target)
        .map_err(|error| AdapterError::InvalidTarget(error.to_string()))?;

    let mut headers = DomainHeaders::new();
    for (name, value) in &parts.headers {
        headers.append(
            name.as_str(),
            String::from_utf8_lossy(value.as_bytes()).into_owned(),
        );
    }

    let cookie_values: Vec<&str> = headers.get_all("cookie");
    let cookies = Cookies::from_header_values(cookie_values);

    let content_type = headers
        .get_first(CONTENT_TYPE.as_str())
        .unwrap_or_default()
        .to_owned();

    let limited = Limited::new(body, max_body_size);
    let collected = limited.collect().await.map_err(|error| {
        if error.downcast_ref::<LengthLimitError>().is_some() {
            AdapterError::BodyTooLarge(max_body_size)
        } else {
            AdapterError::BodyRead(error.to_string())
        }
    })?;
    let body_bytes = collected.to_bytes();

    let form_params = if content_type.split(';').next().is_some_and(|value| {
        value
            .trim()
            .eq_ignore_ascii_case("application/x-www-form-urlencoded")
    }) {
        rm_core::FormParams::from_form(&String::from_utf8_lossy(&body_bytes))
    } else {
        rm_core::FormParams::new()
    };

    let query_params = QueryParams::from_query(path_and_query.query());

    let protocol = match parts.version {
        Version::HTTP_10 => HttpProtocol::Http10,
        Version::HTTP_11 => HttpProtocol::Http11,
        Version::HTTP_2 => HttpProtocol::Http2,
        other => HttpProtocol::Other(format!("{other:?}")),
    };

    let authority_for_url = parts
        .uri
        .authority()
        .map(Authority::to_string)
        .unwrap_or_else(|| {
            if port == default_port {
                host.normalised().to_owned()
            } else {
                format!("{}:{port}", host.normalised())
            }
        });
    let absolute_url = AbsoluteUrl::parse(format!(
        "{}://{authority_for_url}{path_and_query}",
        scheme.as_str()
    ))
    .ok();

    let mut request = Request::new(method, path_and_query);
    request.scheme = scheme;
    request.host = host;
    request.port = port;
    request.client_ip = Some(peer.ip());
    request.absolute_url = absolute_url;
    request.headers = headers;
    request.cookies = cookies;
    request.query_params = query_params;
    request.form_params = form_params;
    request.body = if body_bytes.is_empty() {
        Entity::empty()
    } else {
        Entity::binary(body_bytes.to_vec())
    };
    request.protocol = protocol;
    request.browser_proxy_request = !is_tls
        && matches!(parts.version, Version::HTTP_10 | Version::HTTP_11)
        && parts.uri.scheme_str() == Some("http")
        && parts.uri.authority().is_some();
    request.logged_date = jiff::Timestamp::now();

    Ok(request)
}

/// Boxed response body type used by the HTTP runtime.
pub(crate) type HttpResponseBody = BoxBody<Bytes, FaultError>;

/// Converts a domain response into a hyper response.
pub(crate) fn response_to_http(
    response: Response,
    is_head: bool,
) -> Result<http::Response<HttpResponseBody>, AdapterError> {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = http::Response::builder().status(status);

    for header in response.headers.iter() {
        if header.name().eq_ignore_ascii_case("content-length")
            || header.name().eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }

        let Ok(name) = HeaderName::from_bytes(header.name().as_bytes()) else {
            tracing::warn!(
                header = header.name(),
                "skipping invalid response header name"
            );
            continue;
        };
        for value in header.values() {
            match HeaderValue::from_str(value) {
                Ok(value) => {
                    builder = builder.header(name.clone(), value);
                }
                Err(error) => {
                    tracing::warn!(
                        header = header.name(),
                        %error,
                        "skipping invalid response header value"
                    );
                }
            }
        }
    }

    let status_message = response.status_message.clone();
    let mut bytes = body_bytes(&response.body)?;
    if matches!(response.status, 101 | 204 | 304) {
        bytes.clear();
    }
    let content_length = bytes.len();
    if is_head && !matches!(response.status, 101 | 204 | 304) {
        builder = builder.header(CONTENT_LENGTH, content_length);
    }

    let body = if is_head {
        full_body(Bytes::new())
    } else if let Some(dribble) = response.chunked_dribble {
        DribbleBody::new(
            Bytes::from(bytes),
            dribble.number_of_chunks,
            dribble.total_duration,
        )
        .boxed()
    } else {
        full_body(Bytes::from(bytes))
    };

    let mut http_response = builder
        .body(body)
        .map_err(|error| AdapterError::ResponseBuild(error.to_string()))?;

    if let Some(status_message) = status_message
        && let Ok(reason) = hyper::ext::ReasonPhrase::try_from(status_message.as_bytes())
    {
        http_response.extensions_mut().insert(reason);
    }

    Ok(http_response)
}

fn full_body(bytes: Bytes) -> HttpResponseBody {
    Full::new(bytes).map_err(|never| match never {}).boxed()
}

/// Converts a streaming domain response into a hyper response.
pub(crate) fn streaming_response_to_http(
    response: crate::handler::StreamingResponse,
) -> Result<http::Response<HttpResponseBody>, AdapterError> {
    let status = StatusCode::from_u16(response.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut builder = http::Response::builder().status(status);

    for header in response.headers.iter() {
        if header.name().eq_ignore_ascii_case("content-length")
            || header.name().eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        let Ok(name) = HeaderName::from_bytes(header.name().as_bytes()) else {
            continue;
        };
        for value in header.values() {
            if let Ok(value) = HeaderValue::from_str(value) {
                builder = builder.header(name.clone(), value);
            }
        }
    }

    let status_message = response.status_message.clone();
    let mut http_response = builder
        .body(response.body)
        .map_err(|error| AdapterError::ResponseBuild(error.to_string()))?;
    if let Some(status_message) = status_message
        && let Ok(reason) = hyper::ext::ReasonPhrase::try_from(status_message.as_bytes())
    {
        http_response.extensions_mut().insert(reason);
    }
    Ok(http_response)
}

/// Builds an empty response body.
pub(crate) fn empty_body() -> HttpResponseBody {
    full_body(Bytes::new())
}

/// Builds a plain-text response used for transport-level CONNECT failures.
pub(crate) fn plain_text_response(
    status: StatusCode,
    body: impl Into<Bytes>,
) -> http::Response<HttpResponseBody> {
    http::Response::builder()
        .status(status)
        .header(CONTENT_TYPE, "text/plain")
        .body(full_body(body.into()))
        .unwrap_or_else(|_| {
            let mut response = http::Response::new(empty_body());
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
        })
}

fn body_bytes(entity: &Entity) -> Result<Vec<u8>, AdapterError> {
    match entity {
        Entity::Empty => Ok(Vec::new()),
        Entity::Text { data, .. } => Ok(data.as_bytes().to_vec()),
        Entity::Json(value) => serde_json::to_vec(value)
            .map_err(|error| AdapterError::ResponseBuild(error.to_string())),
        Entity::Binary(bytes) => Ok(bytes.clone()),
        Entity::File(_) | Entity::BlobRef(_) => Err(AdapterError::UnsupportedBody),
    }
}

/// Builds a transport response for an adapter failure.
pub(crate) fn error_response(error: &AdapterError) -> http::Response<HttpResponseBody> {
    let body = json!({
        "errors": [{
            "code": 10,
            "title": error.title(),
            "detail": error.to_string()
        }]
    });
    let bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());

    http::Response::builder()
        .status(error.status())
        .header(CONTENT_TYPE, "application/json")
        .body(full_body(Bytes::from(bytes)))
        .unwrap_or_else(|_| {
            let mut response = http::Response::new(full_body(Bytes::from_static(
                b"{\"errors\":[{\"code\":10,\"title\":\"Internal server error\"}]}",
            )));
            *response.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
            response
        })
}

struct DribbleBody {
    chunks: Vec<Bytes>,
    index: usize,
    interval: Duration,
    sleep: Option<Pin<Box<Sleep>>>,
}

impl DribbleBody {
    fn new(bytes: Bytes, number_of_chunks: u32, total_duration: u32) -> Self {
        let number_of_chunks = number_of_chunks as usize;
        if number_of_chunks == 0 || bytes.is_empty() {
            return Self {
                chunks: Vec::new(),
                index: 0,
                interval: Duration::ZERO,
                sleep: None,
            };
        }

        let chunk_size = bytes.len().div_ceil(number_of_chunks).max(1);
        let chunks = bytes
            .chunks(chunk_size)
            .map(Bytes::copy_from_slice)
            .collect();
        let interval =
            Duration::from_millis((u64::from(total_duration) / number_of_chunks as u64).max(1));

        Self {
            chunks,
            index: 0,
            interval,
            sleep: None,
        }
    }
}

impl Body for DribbleBody {
    type Data = Bytes;
    type Error = FaultError;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let this = self.get_mut();
        if this.index >= this.chunks.len() {
            return Poll::Ready(None);
        }

        if let Some(sleep) = this.sleep.as_mut()
            && sleep.as_mut().poll(context).is_pending()
        {
            return Poll::Pending;
        }
        this.sleep = None;

        let chunk = this.chunks[this.index].clone();
        this.index += 1;
        if this.index < this.chunks.len() {
            this.sleep = Some(Box::pin(tokio::time::sleep(this.interval)));
        }

        Poll::Ready(Some(Ok(Frame::data(chunk))))
    }

    fn is_end_stream(&self) -> bool {
        self.index >= self.chunks.len()
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::default()
    }
}
