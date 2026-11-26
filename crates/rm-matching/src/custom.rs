// SPDX-License-Identifier: Apache-2.0

//! Native custom request matcher hook.
//!
//! The extension API lives in a separate crate, so this crate only defines a
//! minimal registry interface. The engine adapts extensions to it.

use std::sync::Arc;

use rm_core::Request;
use serde_json::Value;

use crate::match_result::MatchResult;

/// A custom request matcher.
pub trait CustomMatcher: Send + Sync {
    /// Matches a request using matcher parameters from the stub.
    fn matches(&self, request: &Request, parameters: &Value) -> MatchResult;
}

/// A registry of named custom matchers.
pub trait CustomMatcherRegistry: Send + Sync {
    /// Returns a matcher by name.
    fn get(&self, name: &str) -> Option<Arc<dyn CustomMatcher>>;
}
