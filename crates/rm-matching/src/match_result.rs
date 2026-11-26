// SPDX-License-Identifier: Apache-2.0

/// A human-readable difference between expected and actual values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffDescription {
    /// Field or matcher name.
    pub field: String,
    /// Expected value, when available.
    pub expected: Option<String>,
    /// Actual value, when available.
    pub actual: Option<String>,
    /// Additional detail.
    pub detail: Option<String>,
}

impl DiffDescription {
    /// Creates a diff description.
    pub fn new(field: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            expected: None,
            actual: None,
            detail: None,
        }
    }

    /// Sets expected and actual values.
    #[must_use]
    pub fn values(mut self, expected: impl Into<String>, actual: impl Into<String>) -> Self {
        self.expected = Some(expected.into());
        self.actual = Some(actual.into());
        self
    }

    /// Sets a detail message.
    #[must_use]
    pub fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// Result of matching a request against a pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct MatchResult {
    /// Distance from an exact match. 0 is exact, 1 is no match.
    pub distance: f64,
    /// Human-readable differences used by near-miss renderers.
    pub diffs: Vec<DiffDescription>,
}

impl MatchResult {
    /// Creates an exact match result.
    pub fn exact() -> Self {
        Self {
            distance: 0.0,
            diffs: Vec::new(),
        }
    }

    /// Creates a no-match result.
    pub fn no_match() -> Self {
        Self {
            distance: 1.0,
            diffs: Vec::new(),
        }
    }

    /// Creates a partial match result.
    pub fn partial(distance: f64) -> Self {
        Self {
            distance: distance.clamp(0.0, 1.0),
            diffs: Vec::new(),
        }
    }

    /// Adds a diff description.
    #[must_use]
    pub fn with_diff(mut self, diff: DiffDescription) -> Self {
        self.diffs.push(diff);
        self
    }

    /// Returns true when this is an exact match.
    pub fn is_exact(&self) -> bool {
        self.distance == 0.0
    }

    /// Creates a boolean exact/no-match result.
    pub fn of(matches: bool) -> Self {
        if matches {
            Self::exact()
        } else {
            Self::no_match()
        }
    }

    /// Aggregates equal-weight match results.
    pub fn aggregate(results: &[Self]) -> Self {
        if results.is_empty() {
            return Self::exact();
        }

        let distance =
            results.iter().map(|result| result.distance).sum::<f64>() / results.len() as f64;
        let diffs = results
            .iter()
            .flat_map(|result| result.diffs.iter().cloned())
            .collect();
        Self { distance, diffs }
    }
}

/// A weighted match result used by request-pattern aggregation.
#[derive(Clone, Debug, PartialEq)]
pub struct WeightedMatchResult {
    /// Relative weight.
    pub weight: u32,
    /// Match result.
    pub result: MatchResult,
}

impl WeightedMatchResult {
    /// Creates a weighted result.
    pub fn new(weight: u32, result: MatchResult) -> Self {
        Self { weight, result }
    }
}

/// Aggregates weighted match results.
pub fn aggregate_weighted(results: &[WeightedMatchResult]) -> MatchResult {
    let total_weight: u32 = results.iter().map(|result| result.weight).sum();
    if total_weight == 0 {
        return MatchResult::exact();
    }

    let weighted_distance = results
        .iter()
        .map(|result| result.result.distance * f64::from(result.weight))
        .sum::<f64>()
        / f64::from(total_weight);
    let diffs = results
        .iter()
        .flat_map(|result| result.result.diffs.iter().cloned())
        .collect();

    MatchResult {
        distance: weighted_distance.clamp(0.0, 1.0),
        diffs,
    }
}

#[cfg(test)]
mod tests {
    use super::{MatchResult, WeightedMatchResult, aggregate_weighted};

    #[test]
    fn exact_and_no_match_have_expected_distances() {
        assert!(MatchResult::exact().is_exact());
        assert_eq!(MatchResult::no_match().distance, 1.0);
    }

    #[test]
    fn weighted_distance_is_normalised() {
        let result = aggregate_weighted(&[
            WeightedMatchResult::new(3, MatchResult::exact()),
            WeightedMatchResult::new(1, MatchResult::no_match()),
        ]);
        assert!((result.distance - 0.25).abs() < f64::EPSILON);
    }
}
