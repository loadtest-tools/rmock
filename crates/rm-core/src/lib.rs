// SPDX-License-Identifier: Apache-2.0

//! Core domain primitives for the Rmock Rust port.
//!
//! This crate intentionally contains no HTTP server or client implementation.
//! Transport adapters live in `rm-http`, orchestration in `rm-engine` and the
//! public server assembly in `rm-server`.

pub mod config;
pub mod error;
pub mod http;
pub mod logging;
pub mod metadata;
pub mod net;
pub mod observability;
pub mod ports;
pub mod settings;
pub mod stubbing;
pub mod timing;

/// Re-exported URL primitives.
pub mod url {
    pub use rm_url::{
        AbsoluteUrl, Host, Path, PathAndQuery, PathTemplate, Port, Query, Scheme, UrlError,
    };
}

pub use config::{
    AdminAuth, ConfigError, KeyStoreType, RmockConfig, RmockConfigBuilder, SecretString,
};
pub use error::{
    Error, ErrorDetail, ErrorSource, Errors, InternalError, UpstreamError, UpstreamErrorKind,
};
pub use http::{
    BodyFormat, ChannelKind, Compression, Cookies, Entity, FormParams, Header, Headers,
    HttpProtocol, MethodError, MultiValueMap, MultipartPart, PathParams, QueryParams, Request,
    RequestMethod, Response,
};
pub use metadata::{Metadata, Parameters};
pub use net::{
    NetworkAddressError, NetworkAddressRules, ProxySettings, ProxySettingsError, ip_string,
    is_unspecified,
};
pub use observability::{LogFormat, TracingOptions, init_tracing, init_tracing_with};
pub use settings::{GlobalSettings, GlobalSettingsStore};
pub use stubbing::{ChunkedDribbleDelay, DelayDistribution, Fault, ResponseDefinition};
pub use timing::Timing;

/// Version of the Rmock Rust port.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Unique request identifier.
pub type RequestId = uuid::Uuid;

/// Unique stub identifier.
pub type StubId = uuid::Uuid;
