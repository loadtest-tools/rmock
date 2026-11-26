// SPDX-License-Identifier: Apache-2.0

use rm_core::{Request, Response};

/// Action returned by an admin request filter.
#[allow(clippy::large_enum_variant)]
pub enum AdminRequestFilterAction {
    /// Continue with the supplied request.
    Continue(Request),
    /// Stop and send the supplied response.
    Stop(Response),
}

/// A request filter applied before admin authentication and routing.
///
/// This mirrors Rmock's `AdminRequestFilter` pipeline. Extension-provided
/// filters are connected in a later stage.
pub trait AdminRequestFilter: Send + Sync {
    /// Applies the filter to a request. Return [`AdminRequestFilterAction::Continue`]
    /// with an owned request to replace the current one.
    fn filter(&self, request: &Request) -> AdminRequestFilterAction;
}
