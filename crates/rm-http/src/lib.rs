// SPDX-License-Identifier: Apache-2.0

//! HTTP server runtime and transport adapters.
//!
//! The server wraps `hyper` with explicit request/response adapters so the
//! engine works with Rmock domain types rather than transport types.

mod adapter;
pub mod browser_proxy;
pub mod client;
mod error;
mod handler;
mod options;
mod server;
pub mod tls;

pub use browser_proxy::{
    BrowserProxyOptions, BrowserProxyRuntime, ConnectAuthorityError, parse_connect_authority,
};
pub use client::{
    DEFAULT_MAX_RESPONSE_BODY_SIZE, HttpClientBuildError, HttpClientOptions, UpstreamHttpClient,
};
pub use error::{FaultError, HttpServerError};
pub use handler::{Handler, HandlerOutcome, StreamingResponse, UpgradeRequest};
pub use options::HttpServerOptions;
pub use server::{ServerHandle, start, start_with_shutdown};

/// Re-exported rustls type used by the optional HTTPS listener.
pub use rustls::ServerConfig as TlsServerConfig;
