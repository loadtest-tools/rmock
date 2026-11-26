// SPDX-License-Identifier: Apache-2.0

use std::net::IpAddr;

use jiff::Timestamp;
use rm_url::{AbsoluteUrl, Host, Path, PathAndQuery, Query, Scheme, UrlError};
use uuid::Uuid;

use super::{
    Cookies, Entity, Headers, HttpProtocol, MultipartPart, PathParams, QueryParams, RequestMethod,
};

/// An HTTP request as seen by the Rmock engine.
#[derive(Clone, Debug)]
pub struct Request {
    /// Unique request ID.
    pub id: Uuid,
    /// Request scheme.
    pub scheme: Scheme,
    /// Request host.
    pub host: Host,
    /// Request port.
    pub port: u16,
    /// Client IP address, when known.
    pub client_ip: Option<IpAddr>,
    /// Raw path and query.
    pub path_and_query: PathAndQuery,
    /// Absolute URL, when supplied by the transport.
    pub absolute_url: Option<AbsoluteUrl>,
    /// Request method.
    pub method: RequestMethod,
    /// Request headers.
    pub headers: Headers,
    /// Parsed cookies.
    pub cookies: Cookies,
    /// Query parameters.
    pub query_params: QueryParams,
    /// Form parameters.
    pub form_params: super::FormParams,
    /// Extracted path parameters.
    pub path_params: PathParams,
    /// Parsed multipart parts, when available.
    pub multiparts: Vec<MultipartPart>,
    /// Request body.
    pub body: Entity,
    /// HTTP protocol version.
    pub protocol: HttpProtocol,
    /// True when the request uses absolute-form proxy syntax.
    pub browser_proxy_request: bool,
    /// Time at which the request was logged.
    pub logged_date: Timestamp,
}

impl Request {
    /// Creates a minimal request with default host and headers.
    pub fn new(method: RequestMethod, path_and_query: PathAndQuery) -> Self {
        let query_params = QueryParams::from_query(path_and_query.query());
        Self {
            id: Uuid::new_v4(),
            scheme: Scheme::http(),
            host: Host::localhost(),
            port: 80,
            client_ip: None,
            path_and_query,
            absolute_url: None,
            method,
            headers: Headers::new(),
            cookies: Cookies::new(),
            query_params,
            form_params: super::FormParams::new(),
            path_params: PathParams::new(),
            multiparts: Vec::new(),
            body: Entity::empty(),
            protocol: HttpProtocol::Http11,
            browser_proxy_request: false,
            logged_date: Timestamp::now(),
        }
    }

    /// Creates a GET request for a request target.
    pub fn get(path_and_query: impl Into<String>) -> Result<Self, UrlError> {
        Ok(Self::new(
            RequestMethod::get(),
            PathAndQuery::parse(path_and_query)?,
        ))
    }

    /// Returns the request path.
    pub fn path(&self) -> &Path {
        self.path_and_query.path()
    }

    /// Returns the request query.
    pub fn query(&self) -> &Query {
        self.path_and_query.query()
    }

    /// Returns a header value.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get_first(name)
    }

    /// Returns all values for a header.
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers.get_all(name)
    }

    /// Returns the body as text when available.
    pub fn body_as_string(&self) -> Option<&str> {
        self.body.as_text()
    }

    /// Adds or replaces a header.
    #[must_use]
    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.insert(name, value);
        self
    }

    /// Sets the request body.
    #[must_use]
    pub fn with_body(mut self, body: Entity) -> Self {
        self.body = body;
        self
    }

    /// Sets parsed multipart parts.
    #[must_use]
    pub fn with_multiparts(mut self, multiparts: Vec<MultipartPart>) -> Self {
        self.multiparts = multiparts;
        self
    }

    /// Sets the client IP.
    #[must_use]
    pub fn with_client_ip(mut self, client_ip: IpAddr) -> Self {
        self.client_ip = Some(client_ip);
        self
    }

    /// Sets the HTTP protocol.
    #[must_use]
    pub fn with_protocol(mut self, protocol: HttpProtocol) -> Self {
        self.protocol = protocol;
        self
    }
}
