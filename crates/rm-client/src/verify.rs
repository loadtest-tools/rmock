// SPDX-License-Identifier: Apache-2.0

//! Verification helpers mirroring the Java `CountMatchingStrategy`.

use std::fmt;

use thiserror::Error;

use crate::model::NearMiss;

/// How a request count is compared with an expectation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountMatchingStrategy {
    /// Exactly `n` requests.
    Exactly(u64),
    /// Fewer than `n` requests.
    LessThan(u64),
    /// Fewer than or exactly `n` requests.
    LessThanOrExactly(u64),
    /// More than `n` requests.
    MoreThan(u64),
    /// More than or exactly `n` requests.
    MoreThanOrExactly(u64),
}

impl CountMatchingStrategy {
    /// Returns true when `count` satisfies the strategy.
    pub fn satisfies(self, count: i64) -> bool {
        let count = count.max(0) as u64;
        match self {
            Self::Exactly(expected) => count == expected,
            Self::LessThan(expected) => count < expected,
            Self::LessThanOrExactly(expected) => count <= expected,
            Self::MoreThan(expected) => count > expected,
            Self::MoreThanOrExactly(expected) => count >= expected,
        }
    }

    /// Returns the expected boundary value.
    pub fn expected(self) -> u64 {
        match self {
            Self::Exactly(value)
            | Self::LessThan(value)
            | Self::LessThanOrExactly(value)
            | Self::MoreThan(value)
            | Self::MoreThanOrExactly(value) => value,
        }
    }
}

impl fmt::Display for CountMatchingStrategy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exactly(value) => write!(formatter, "exactly {value}"),
            Self::LessThan(value) => write!(formatter, "less than {value}"),
            Self::LessThanOrExactly(value) => write!(formatter, "less than or exactly {value}"),
            Self::MoreThan(value) => write!(formatter, "more than {value}"),
            Self::MoreThanOrExactly(value) => {
                write!(formatter, "more than or exactly {value}")
            }
        }
    }
}

/// An error raised when a verification expectation is not met.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct VerificationError {
    /// Strategy that was checked.
    pub strategy: CountMatchingStrategy,
    /// Actual count returned by the server.
    pub count: i64,
    /// Near misses used to explain the failure.
    pub near_misses: Vec<NearMiss>,
    /// Fully rendered message.
    message: String,
}

impl VerificationError {
    /// Creates a verification error.
    pub fn new(
        strategy: CountMatchingStrategy,
        count: i64,
        near_misses: Vec<NearMiss>,
        detail: Option<String>,
    ) -> Self {
        let mut message = format!("expected {strategy} matching requests but found {count}");
        if let Some(detail) = detail {
            message.push_str(&format!(" ({detail})"));
        }
        if !near_misses.is_empty() {
            message.push_str("\nnear misses:");
            for near_miss in &near_misses {
                message.push_str("\n  - ");
                message.push_str(&near_miss.summary());
            }
        }
        Self {
            strategy,
            count,
            near_misses,
            message,
        }
    }

    /// Creates an error for a disabled request journal.
    pub fn journal_disabled(strategy: CountMatchingStrategy) -> Self {
        Self {
            strategy,
            count: -1,
            near_misses: Vec::new(),
            message: "the request journal is disabled, so verification is unavailable".to_owned(),
        }
    }

    /// Returns the rendered message.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Matches exactly `count` requests.
pub fn exactly(count: u64) -> CountMatchingStrategy {
    CountMatchingStrategy::Exactly(count)
}

/// Matches fewer than `count` requests.
pub fn less_than(count: u64) -> CountMatchingStrategy {
    CountMatchingStrategy::LessThan(count)
}

/// Matches fewer than or exactly `count` requests.
pub fn less_than_or_exactly(count: u64) -> CountMatchingStrategy {
    CountMatchingStrategy::LessThanOrExactly(count)
}

/// Matches more than `count` requests.
pub fn more_than(count: u64) -> CountMatchingStrategy {
    CountMatchingStrategy::MoreThan(count)
}

/// Matches more than or exactly `count` requests.
pub fn more_than_or_exactly(count: u64) -> CountMatchingStrategy {
    CountMatchingStrategy::MoreThanOrExactly(count)
}

/// Alias for [`less_than_or_exactly`].
pub fn at_most(count: u64) -> CountMatchingStrategy {
    less_than_or_exactly(count)
}

/// Alias for [`more_than_or_exactly`].
pub fn at_least(count: u64) -> CountMatchingStrategy {
    more_than_or_exactly(count)
}

#[cfg(test)]
mod tests {
    use super::{
        CountMatchingStrategy, at_least, at_most, exactly, less_than, more_than,
        more_than_or_exactly,
    };

    #[test]
    fn strategies_bound_correctly() {
        assert!(exactly(2).satisfies(2));
        assert!(!exactly(2).satisfies(3));
        assert!(less_than(2).satisfies(1));
        assert!(!less_than(2).satisfies(2));
        assert!(at_most(2).satisfies(2));
        assert!(more_than(2).satisfies(3));
        assert!(at_least(2).satisfies(2));
        assert!(more_than_or_exactly(0).satisfies(0));
        assert!(CountMatchingStrategy::Exactly(0).satisfies(-1));
    }

    #[test]
    fn display_is_human_readable() {
        assert_eq!(exactly(1).to_string(), "exactly 1");
        assert_eq!(at_most(2).to_string(), "less than or exactly 2");
    }
}
