// SPDX-License-Identifier: Apache-2.0

//! Rust admin client and DSL for the Rmock port.
//!
//! The crate contains three layers:
//!
//! * [`model`] holds the Java-compatible JSON models used by the client.
//! * [`AdminClient`] is a typed asynchronous client for `/__admin`.
//! * [`dsl`] builds stub mappings, matchers, responses and verification
//!   expectations with the same JSON layout as the Java implementation.
//!
//! The client only depends on the shared domain crates (`rm-core`,
//! `rm-matching`, `rm-store`), never on the server, admin router or engine.
//!
//! # Quick start
//!
//! ```no_run
//! use rm_client::dsl::*;
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! let client = rm_client::AdminClient::new("http://127.0.0.1:8080");
//! let stub = get(url_path_equal_to("/hello"))
//!     .will_return(ok_json(serde_json::json!({ "message": "Hello" })));
//! client.create_stub(&stub.to_mapping()?).await?;
//! client.verify(exactly(1), &url_path_equal_to("/hello").method("GET").to_pattern()?).await?;
//! # Ok(())
//! # }
//! ```

pub mod client;
pub mod dsl;
pub mod model;
pub mod verify;

pub use client::{AdminClient, AdminClientBuilder, ClientError};
pub use model::{
    CaptureHeadersSpec, Count, Health, ListStubs, LoggedRequest, NearMiss, Page, RecordSpec,
    RecordingStatus, Scenario, SnapshotRecordResult, Version,
};
pub use verify::{
    CountMatchingStrategy, VerificationError, at_least, at_most, exactly, less_than,
    less_than_or_exactly, more_than, more_than_or_exactly,
};

pub use rm_core::{DelayDistribution, Fault, GlobalSettings};
pub use rm_matching::{RequestPattern, StringValuePattern};
pub use rm_store::StubMapping;

/// Human-readable crate name.
pub const CRATE_NAME: &str = "rm-client";

/// Returns the human-readable crate name.
pub const fn crate_name() -> &'static str {
    CRATE_NAME
}
