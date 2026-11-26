// SPDX-License-Identifier: Apache-2.0

use rm_core::{Request, Response};

/// Action returned by a stub request filter.
#[allow(clippy::large_enum_variant)]
pub enum StubRequestFilterAction {
    /// Continue processing with the supplied request.
    Continue(Request),
    /// Stop processing and send the supplied response.
    Stop(Response),
}

/// A request filter applied before stub matching.
///
/// This is the native Rust counterpart of Rmock's `StubRequestFilter`
/// pipeline. Extension-provided filters are wired in a later stage.
pub trait StubRequestFilter: Send + Sync {
    /// Applies the filter to a request. Return [`StubRequestFilterAction::Continue`]
    /// with an owned request to replace the current one.
    fn filter(&self, request: &Request) -> StubRequestFilterAction;
}
